use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let shader_out_dir = Path::new(viewer_shaders::OUT_DIR);
    println!("cargo:rustc-env=SHADER_OUT_DIR={}", shader_out_dir.display());

    // Determine target arch from CARGO_CFG_TARGET_ARCH (correct in this context,
    // unlike build-dependencies which run in host context).
    let emulation = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "elf_x86_64",
        Ok("aarch64") => "aarch64linux",
        Ok("arm") => "armelf_linux_eabi",
        Ok("riscv64") => "elf64lriscv",
        Ok(other) => panic!("Unsupported target architecture for SPIR-V embedding: {other}"),
        Err(e) => panic!("Missing CARGO_CFG_TARGET_ARCH: {e}"),
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let lib_path = out_dir.join("libviewer_shaders_spv.a");
    let mut obj_paths = Vec::new();

    let Ok(entries) = fs::read_dir(shader_out_dir) else { return };
    let mut stems: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        if let Some(stem) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(".spv"))
        {
            stems.push(stem.to_string());
        }
    }
    stems.sort();

    for stem in &stems {
        let spv_path = shader_out_dir.join(format!("{stem}.spv"));
        let obj_path = out_dir.join(format!("{stem}_spv.o"));
        println!("cargo:rerun-if-changed={}", spv_path.display());

        // Only re-embed if the .spv is newer than the .o
        let spv_mtime = fs::metadata(&spv_path).ok().and_then(|m| m.modified().ok());
        let obj_mtime = fs::metadata(&obj_path).ok().and_then(|m| m.modified().ok());
        let needs_rebuild = match (spv_mtime, obj_mtime) {
            (Some(s), Some(o)) => s > o,
            _ => true,
        };
        if needs_rebuild {
            let status = Command::new("ld")
                .current_dir(shader_out_dir)
                .args(["-m", emulation, "-r", "-b", "binary", "-o", obj_path.to_str().unwrap(), &format!("{stem}.spv")])
                .status()
                .expect("Failed to run ld to embed SPIR-V");
            assert!(status.success(), "ld failed for {stem}.spv");
        }
        obj_paths.push(obj_path);
    }

    if !obj_paths.is_empty() {
        let _ = fs::remove_file(&lib_path);
        let status = Command::new("ar")
            .arg("rcs")
            .arg(&lib_path)
            .args(&obj_paths)
            .status()
            .expect("run ar to archive shader objects");
        assert!(status.success(), "ar failed to archive shader objects");
        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=viewer_shaders_spv");
    }
}
