//! Loading OpenUSD (`.usd`, `.usda`, `.usdc`, `.usdz`) stages into [`LoadedModel`].

use std::path::Path;

use glam::{Mat4, Vec3};
use openusd::{gf, sdf, tf, usd};
use openusd_schemas::geom::{
    self, GprimSchema, MeshSchema, PointBasedSchema, Primvar, PrimvarsAPI,
};

use crate::model::{
    Aabb, LoadOptions, LoadedModel, LoadedPrimitive, MaterialData, compute_flat_normals,
    measure_primitives,
};

/// Returns `true` if `path` has a supported OpenUSD file extension.
pub fn is_usd_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("usd")
            || ext.eq_ignore_ascii_case("usda")
            || ext.eq_ignore_ascii_case("usdc")
            || ext.eq_ignore_ascii_case("usdz")
    })
}

/// Loads static `UsdGeom` meshes from an OpenUSD stage into a [`LoadedModel`].
pub fn load_usd_model(path: &Path, options: &LoadOptions) -> Result<LoadedModel, String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 USD path: {}", path.display()))?;

    let registry = openusd_schemas::schema_registry();
    let stage = usd::Stage::builder()
        .schema_registry(registry)
        .open(path_str)
        .map_err(|e| format!("failed to open USD stage {}: {e}", path.display()))?;

    let mut mesh_paths: Vec<sdf::Path> = Vec::new();
    stage
        .traverse(usd::PrimPredicate::DEFAULT, |prim_path| {
            if let Ok(prim) = stage.prim(prim_path.clone())
                && prim.is_a("Mesh").unwrap_or(false)
            {
                mesh_paths.push(prim_path.clone());
            }
        })
        .map_err(|e| format!("failed to traverse USD stage {}: {e}", path.display()))?;

    if mesh_paths.is_empty() {
        return Err(format!("USD stage {} contains no UsdGeom Mesh prims", path.display()));
    }

    let mut xform_cache = geom::XformCache::new(None);
    let mut primitives: Vec<LoadedPrimitive> = Vec::new();
    let mut selected_parts: Vec<usize> = Vec::new();

    for (submesh_index, prim_path) in mesh_paths.iter().enumerate() {
        let prim = stage
            .prim(prim_path.clone())
            .map_err(|e| format!("failed to read prim {prim_path}: {e}"))?;

        let prim_path_str = prim_path.as_str();
        let prim_name = prim_path.name().unwrap_or("");
        let matches_any = |targets: &[String]| {
            targets.iter().any(|target| {
                let target_lower = target.to_ascii_lowercase();
                prim_name.to_ascii_lowercase() == target_lower
                    || prim_path_str.to_ascii_lowercase() == target_lower
                    || prim_path_str
                        .to_ascii_lowercase()
                        .ends_with(&format!("/{target_lower}"))
            })
        };

        if !options.only_targets.is_empty() && !matches_any(&options.only_targets) {
            continue;
        }
        if !options.hide_targets.is_empty() && matches_any(&options.hide_targets) {
            continue;
        }

        let Some(mesh) = geom::Mesh::from_prim(prim.clone())
            .map_err(|e| format!("failed to bind Mesh schema on {prim_path}: {e}"))?
        else {
            continue;
        };

        let world_mat = xform_cache
            .local_to_world_transform(&prim)
            .map_err(|e| format!("failed to compute world transform for {prim_path}: {e}"))?;
        let transform = gf_mat4d_to_glam(world_mat);

        let Some(primitive) = build_mesh_primitive(&prim, &mesh, transform, submesh_index)? else {
            continue;
        };

        if !options.frame_targets.is_empty() && matches_any(&options.frame_targets) {
            selected_parts.push(submesh_index);
        } else if options.frame_targets.is_empty()
            && !options.only_targets.is_empty()
            && !options.keep_full_bounds
        {
            selected_parts.push(submesh_index);
        }

        primitives.push(primitive);
    }

    if primitives.is_empty() {
        return Err(format!(
            "USD stage {} produced no visible mesh primitives",
            path.display()
        ));
    }

    let (bounds, points) = measure_primitives(&primitives, &selected_parts);
    let materials = vec![MaterialData {
        metallic: 0.0,
        roughness: 0.75,
        ..MaterialData::default()
    }];

    Ok(LoadedModel {
        primitives,
        materials,
        textures: Vec::new(),
        bounds,
        points,
        metadata: None,
        joints: Vec::new(),
        selected_parts,
    })
}

fn gf_mat4d_to_glam(mat: gf::Mat4d) -> Mat4 {
    // OpenUSD stores row-major row-vector matrices (translation at indices 12..15),
    // which matches glam's column-major column-vector memory layout identically.
    let m = mat.0;
    Mat4::from_cols_array(&[
        m[0] as f32,
        m[1] as f32,
        m[2] as f32,
        m[3] as f32,
        m[4] as f32,
        m[5] as f32,
        m[6] as f32,
        m[7] as f32,
        m[8] as f32,
        m[9] as f32,
        m[10] as f32,
        m[11] as f32,
        m[12] as f32,
        m[13] as f32,
        m[14] as f32,
        m[15] as f32,
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterpMode {
    Constant,
    Uniform,
    Vertex,
    FaceVarying,
}

fn parse_interp_token(token: &tf::Token) -> InterpMode {
    match token.as_str() {
        "uniform" => InterpMode::Uniform,
        "vertex" | "varying" => InterpMode::Vertex,
        "faceVarying" => InterpMode::FaceVarying,
        _ => InterpMode::Constant,
    }
}

fn sample_interpolated<T: Copy>(
    values: &[T],
    mode: InterpMode,
    face_index: usize,
    vertex_index: usize,
    face_vertex_index: usize,
) -> Option<T> {
    if values.is_empty() {
        return None;
    }
    let idx = match mode {
        InterpMode::Constant => 0,
        InterpMode::Uniform => face_index,
        InterpMode::Vertex => vertex_index,
        InterpMode::FaceVarying => face_vertex_index,
    };
    values.get(idx).copied()
}

fn read_primvar_vec<T: Clone>(
    primvars: &PrimvarsAPI,
    name: &str,
) -> Option<(Vec<T>, InterpMode)>
where
    Vec<T>: openusd::vt::FromValue,
    <Vec<T> as TryFrom<openusd::vt::Value>>::Error: Into<openusd::Error>,
{
    let primvar: Primvar = primvars.primvar(name).ok()?;
    let values: Vec<T> = primvar.flattened(None).ok()??;
    if values.is_empty() {
        return None;
    }
    let token = primvar.interpolation_token().ok()?;
    Some((values, parse_interp_token(&token)))
}

fn read_normals(
    mesh: &geom::Mesh,
    primvars: &PrimvarsAPI,
) -> Option<(Vec<gf::Vec3f>, InterpMode)> {
    let attr = mesh.normals_attr();
    if let Ok(Some(values)) = attr.get::<Vec<gf::Vec3f>>()
        && !values.is_empty()
    {
        let interp = attr
            .metadata::<tf::Token>("interpolation")
            .ok()
            .flatten()
            .map(|token| parse_interp_token(&token))
            .unwrap_or(InterpMode::FaceVarying);
        return Some((values, interp));
    }
    read_primvar_vec::<gf::Vec3f>(primvars, "normals")
}

fn build_mesh_primitive(
    prim: &usd::Prim,
    mesh: &geom::Mesh,
    transform: Mat4,
    submesh_index: usize,
) -> Result<Option<LoadedPrimitive>, String> {
    let points = mesh
        .points_attr()
        .get::<Vec<gf::Vec3f>>()
        .map_err(|e| format!("failed to read points on {}: {e}", prim.path()))?
        .unwrap_or_default();
    let face_vertex_counts = mesh
        .face_vertex_counts_attr()
        .get::<Vec<i32>>()
        .map_err(|e| format!("failed to read faceVertexCounts on {}: {e}", prim.path()))?
        .unwrap_or_default();
    let face_vertex_indices = mesh
        .face_vertex_indices_attr()
        .get::<Vec<i32>>()
        .map_err(|e| format!("failed to read faceVertexIndices on {}: {e}", prim.path()))?
        .unwrap_or_default();

    if points.is_empty() || face_vertex_counts.is_empty() || face_vertex_indices.is_empty() {
        return Ok(None);
    }

    let left_handed = mesh
        .orientation_attr()
        .get::<tf::Token>()
        .ok()
        .flatten()
        .is_some_and(|t| t.as_str() == "leftHanded");

    let primvars = PrimvarsAPI::from_prim_unchecked(prim.clone());
    let normals_data = read_normals(mesh, &primvars);
    let uvs_data = read_primvar_vec::<gf::Vec2f>(&primvars, "st")
        .or_else(|| read_primvar_vec::<gf::Vec2f>(&primvars, "UVMap"));
    let color_data = read_primvar_vec::<gf::Vec3f>(&primvars, "displayColor");
    let opacity_data = read_primvar_vec::<f32>(&primvars, "displayOpacity");

    let mut out_positions: Vec<[f32; 3]> = Vec::new();
    let mut out_normals: Vec<[f32; 3]> = Vec::new();
    let mut out_uvs: Vec<[f32; 2]> = Vec::new();
    let mut out_colors: Vec<[f32; 4]> = Vec::new();
    let mut out_indices: Vec<u32> = Vec::new();

    let mut min_pt = Vec3::INFINITY;
    let mut max_pt = Vec3::NEG_INFINITY;

    let mut cursor = 0usize;
    for (face_index, &count_i32) in face_vertex_counts.iter().enumerate() {
        if count_i32 < 3 {
            cursor = cursor.saturating_add(count_i32.max(0) as usize);
            continue;
        }
        let count = count_i32 as usize;
        if cursor + count > face_vertex_indices.len() {
            break;
        }

        // Fan-triangulate the polygon face (0, i, i+1).
        for i in 1..(count - 1) {
            let tri_offsets = if left_handed {
                [0usize, i + 1, i]
            } else {
                [0usize, i, i + 1]
            };

            for local in tri_offsets {
                let face_vertex_index = cursor + local;
                let Ok(vert_index) = usize::try_from(face_vertex_indices[face_vertex_index]) else {
                    continue;
                };
                let Some(&pt) = points.get(vert_index) else {
                    continue;
                };

                let pos = [pt.x, pt.y, pt.z];
                let pos_vec = Vec3::from(pos);
                min_pt = min_pt.min(pos_vec);
                max_pt = max_pt.max(pos_vec);

                let out_idx = out_positions.len() as u32;
                out_positions.push(pos);
                out_indices.push(out_idx);

                if let Some((vals, mode)) = &normals_data {
                    let n = sample_interpolated(vals, *mode, face_index, vert_index, face_vertex_index)
                        .map(|v| Vec3::new(v.x, v.y, v.z).normalize_or_zero().to_array())
                        .unwrap_or([0.0, 1.0, 0.0]);
                    out_normals.push(n);
                }

                if let Some((vals, mode)) = &uvs_data {
                    let uv = sample_interpolated(vals, *mode, face_index, vert_index, face_vertex_index)
                        .map(|v| [v.x, 1.0 - v.y])
                        .unwrap_or([0.0, 0.0]);
                    out_uvs.push(uv);
                }

                if color_data.is_some() || opacity_data.is_some() {
                    let rgb = color_data
                        .as_ref()
                        .and_then(|(vals, mode)| {
                            sample_interpolated(vals, *mode, face_index, vert_index, face_vertex_index)
                        })
                        .map(|v| [v.x, v.y, v.z])
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let alpha = opacity_data
                        .as_ref()
                        .and_then(|(vals, mode)| {
                            sample_interpolated(vals, *mode, face_index, vert_index, face_vertex_index)
                        })
                        .unwrap_or(1.0);
                    out_colors.push([rgb[0], rgb[1], rgb[2], alpha]);
                }
            }
        }

        cursor += count;
    }

    if out_indices.len() < 3 || !min_pt.is_finite() {
        return Ok(None);
    }

    if out_normals.len() != out_positions.len() {
        out_normals = compute_flat_normals(&out_positions, &out_indices);
    }
    if out_uvs.len() != out_positions.len() {
        out_uvs = vec![[0.0, 0.0]; out_positions.len()];
    }
    if out_colors.len() != out_positions.len() {
        out_colors = vec![[1.0, 1.0, 1.0, 1.0]; out_positions.len()];
    }

    let out_tangents = vec![[1.0, 0.0, 0.0, 1.0]; out_positions.len()];

    Ok(Some(LoadedPrimitive {
        positions: out_positions,
        normals: out_normals,
        uvs: out_uvs,
        colors: out_colors,
        tangents: out_tangents,
        indices: out_indices,
        transform,
        local_aabb: Aabb::from_min_max(min_pt, max_pt),
        material_index: 0,
        submesh_index,
    }))
}
