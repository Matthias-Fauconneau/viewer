//! Interactive viewer widget for embedding in UI applications.

use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};

use glam::Vec2;
use ui::{
    Commands, Context, Event, EventContext, ImageView, Result as UiResult, Widget, int2, size,
};

use crate::{
    camera,
    controls::ViewerState,
    metadata,
    model::{self, LoadOptions},
    renderer::{LineVertex, VulkanRenderer},
};

pub struct ViewerWidget {
    renderer: VulkanRenderer,
    state: ViewerState,
    model_path: PathBuf,
    last_pointer: Option<int2>,
    press_pos: Option<int2>,
    reload_rx: mpsc::Receiver<()>,
    _watcher: Option<notify::RecommendedWatcher>,
}

impl ViewerWidget {
    pub fn new(
        renderer: VulkanRenderer,
        state: ViewerState,
        model_path: PathBuf,
        reload_rx: mpsc::Receiver<()>,
        watcher: Option<notify::RecommendedWatcher>,
    ) -> Self {
        Self {
            renderer,
            state,
            model_path,
            last_pointer: None,
            press_pos: None,
            reload_rx,
            _watcher: watcher,
        }
    }

    pub fn reset_view(&mut self) {
        self.state.reset_zoom();
        if let Some(b) = self.state.bounds {
            camera::frame_model(
                &b,
                &mut self.state.transform,
                &mut self.state.projection,
                &mut self.state.zoom,
                Some(&self.state.options),
            );
        }
    }

    fn center_camera_on_selection(&mut self) {
        let bounds = model::bounds_for_selection(
            &self.renderer.model().primitives,
            &self.state.selected_parts,
        );
        self.state.center_on_bounds(bounds);
    }

    fn build_helper_lines(&self) -> Vec<LineVertex> {
        if !self.state.show_helpers {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let mut push_line = |a: [f32; 3], b: [f32; 3], color: [f32; 4]| {
            lines.push(LineVertex { position: a, color });
            lines.push(LineVertex { position: b, color });
        };

        // Coordinate axes (X=red, Y=green, Z=blue).
        let axis_len = self
            .state
            .bounds
            .map_or(1.0, |b| (b.radius * 0.6).max(0.25));
        push_line([0.0, 0.0, 0.0], [axis_len, 0.0, 0.0], [1.0, 0.2, 0.2, 1.0]);
        push_line([0.0, 0.0, 0.0], [0.0, axis_len, 0.0], [0.2, 1.0, 0.2, 1.0]);
        push_line([0.0, 0.0, 0.0], [0.0, 0.0, axis_len], [0.2, 0.5, 1.0, 1.0]);

        if let Some(meta) = &self.renderer.model().metadata {
            for (a, b) in metadata::box_edges(meta.bounds.min, meta.bounds.max) {
                push_line(a, b, [0.4, 0.8, 1.0, 1.0]);
            }
            for &idx in &self.state.selected_parts {
                if let Some(sm) = meta.submeshes.get(idx) {
                    for (a, b) in metadata::box_edges(sm.bounds.min, sm.bounds.max) {
                        push_line(a, b, [1.0, 0.8, 0.2, 1.0]);
                    }
                }
            }
        }
        lines
    }
}

impl Widget for ViewerWidget {
    fn paint(
        &mut self,
        context: &Context,
        commands: &mut Commands,
        target: Arc<ImageView>,
        size: size,
        _offset: int2,
    ) -> UiResult {
        if size.x == 0 || size.y == 0 {
            return Ok(());
        }
        let aspect = size.x as f32 / size.y as f32;
        let view_mat = self.state.transform.view_matrix();
        let view_proj = self.state.projection.matrix(aspect) * view_mat;
        let msaa = camera::effective_msaa(self.state.mode, self.state.options.msaa);
        let clear_color = camera::clear_color_for_mode(self.state.mode);
        let world_y_scale = self.state.options.scale.unwrap_or(1.0);
        let helper_lines = self.build_helper_lines();

        self.renderer.render_to_view(
            context,
            commands,
            target,
            size.x,
            size.y,
            msaa,
            clear_color,
            self.state.mode,
            view_proj,
            view_mat,
            self.state.transform.translation,
            self.state.transform.rotation,
            self.state.options.light,
            self.state.options.world_light,
            self.state.options.lighting,
            world_y_scale,
            &self.state.selected_parts,
            self.state.wireframe,
            self.state.options.clip_plane,
            &helper_lines,
        )?;
        Ok(())
    }

    fn event(
        &mut self,
        context: &Context,
        commands: &mut Commands,
        size: size,
        _event_context: &mut EventContext,
        event: &Event,
    ) -> UiResult<bool> {
        let mut need_paint = false;

        match event {
            Event::Trigger => {
                let mut changed = false;
                while self.reload_rx.try_recv().is_ok() {
                    changed = true;
                }
                if changed {
                    let load_options = LoadOptions::from(&self.state.options);
                    match model::load_model(&self.model_path, &load_options) {
                        Ok(loaded) => {
                            self.state.bounds = loaded.bounds;
                            self.state.selected_parts = loaded.selected_parts.clone();
                            self.renderer.upload_model(context, commands, loaded)?;
                            if let Some(b) = self.state.bounds {
                                camera::frame_model(
                                    &b,
                                    &mut self.state.transform,
                                    &mut self.state.projection,
                                    &mut self.state.zoom,
                                    Some(&self.state.options),
                                );
                            }
                            need_paint = true;
                        }
                        Err(err) => eprintln!("warning: reload failed: {err}"),
                    }
                }
            }
            Event::Key(ch) => {
                if *ch == '⇧' {
                    self.state.shift_held = !self.state.shift_held;
                } else if *ch == 'p' {
                    println!("{}", self.state.format_view_cli_args());
                } else {
                    let had_selection = !self.state.selected_parts.is_empty();
                    if self.state.handle_key(*ch) {
                        if had_selection && self.state.selected_parts.is_empty() {
                            self.center_camera_on_selection();
                        }
                        need_paint = true;
                    }
                }
            }
            Event::Button {
                position,
                button,
                state,
            } => {
                if *button == 0 {
                    if *state != 0 {
                        self.press_pos = Some(*position);
                        self.last_pointer = Some(*position);
                    } else {
                        if let Some(down) = self.press_pos.take() {
                            let dx = (position.x - down.x) as f32;
                            let dy = (position.y - down.y) as f32;
                            if dx * dx + dy * dy <= 9.0 && size.x > 0 && size.y > 0 {
                                // Click without drag: pick part under cursor.
                                let ndc_x = (position.x as f32 / size.x as f32) * 2.0 - 1.0;
                                let ndc_y = 1.0 - (position.y as f32 / size.y as f32) * 2.0;
                                let aspect = size.x as f32 / size.y as f32;
                                let inv_vp = (self.state.projection.matrix(aspect)
                                    * self.state.transform.view_matrix())
                                .inverse();
                                let near = inv_vp.project_point3(glam::Vec3::new(ndc_x, ndc_y, 0.0));
                                let far = inv_vp.project_point3(glam::Vec3::new(ndc_x, ndc_y, 1.0));
                                let dir = (far - near).normalize_or_zero();
                                if let Some(hit_idx) = metadata::pick_submesh(
                                    near,
                                    dir,
                                    &self.renderer.model().primitives,
                                ) {
                                    if self.state.selected_parts.contains(&hit_idx) {
                                        self.state.selected_parts.retain(|&i| i != hit_idx);
                                    } else {
                                        if !self.state.shift_held {
                                            self.state.selected_parts.clear();
                                        }
                                        self.state.selected_parts.push(hit_idx);
                                    }
                                    self.center_camera_on_selection();
                                    if let Some(meta) = &self.renderer.model().metadata
                                        && let Some(sm) = meta.submeshes.get(hit_idx)
                                    {
                                        metadata::print_submesh_line(sm);
                                    }
                                    need_paint = true;
                                }
                            }
                        }
                        self.last_pointer = None;
                    }
                } else if *state != 0 {
                    self.last_pointer = Some(*position);
                } else {
                    self.last_pointer = None;
                }
            }
            Event::Motion { position, buttons } => {
                let prev = self.last_pointer.replace(*position);
                if let Some(prev) = prev {
                    let delta = Vec2::new(
                        (position.x - prev.x) as f32,
                        (position.y - prev.y) as f32,
                    );
                    let left = (buttons & 1) != 0;
                    let right = (buttons & 2) != 0;
                    let middle = (buttons & 4) != 0;
                    let panning = right || middle || (left && self.state.shift_held);
                    if panning {
                        self.state
                            .pan_view(delta, Vec2::new(size.x as f32, size.y as f32));
                        need_paint = true;
                    } else if left {
                        self.state.orbit(delta);
                        need_paint = true;
                    }
                }
            }
            Event::Pinch { scale, .. } => {
                if *scale > 0.01 && scale.is_finite() {
                    let lines = (scale.ln() / 1.01_f32.ln()).clamp(-60.0, 60.0);
                    self.state.zoom_lines(lines);
                    need_paint = true;
                }
            }
            Event::Scroll(delta) => {
                // Wayland pointer::axis is negative when scrolling up.
                let lines = -(*delta as f32);
                if lines != 0.0 {
                    self.state.zoom_lines(lines);
                    need_paint = true;
                }
            }
            Event::Stale => need_paint = true,
            _ => {}
        }

        Ok(need_paint)
    }
}
