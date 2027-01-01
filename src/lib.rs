//! Library API for loading glTF/GLB models and rendering them offscreen with Vulkan.
//!
//! External crates can load a model once into a [`HeadlessRenderer`] and render
//! it multiple times with different views, lighting angles, and render modes:
//!
//! ```no_run
//! use viewer::{HeadlessRenderer, LoadOptions, RenderMode, RenderOptions, ViewAngle};
//!
//! let mut renderer = HeadlessRenderer::load("model.glb", &LoadOptions::default())?;
//! let front = renderer.render(&RenderOptions {
//!     view: ViewAngle::default(),
//!     mode: RenderMode::Lit,
//!     ..Default::default()
//! })?;
//! let iso_normals = renderer.render(&RenderOptions {
//!     view: ViewAngle::ISOMETRIC,
//!     mode: RenderMode::Normals,
//!     ..Default::default()
//! })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod camera;
pub mod cli;
pub mod controls;
pub mod lighting;
pub mod metadata;
pub mod model;
pub mod render;
pub mod renderer;
pub mod texture_ext;
#[cfg(not(target_os = "android"))]
pub mod usd;
pub mod uv_grid;
pub mod widget;

pub use cli::{
    JointPose, LightAngle, Msaa, RenderMode, RenderPass, RenderSize, ViewAngle,
};
pub use controls::ViewerState;
pub use model::{LoadOptions, LoadedModel, ModelBounds, load_model};
pub use render::{
    CaptureFormat, CapturedImage, HeadlessRenderer, RenderOptions, RenderOutput, SaveJob,
    compose_contact_sheet, content_bounds, fill_transparent_pixels, run_headless, save_pass_output,
    trim_image,
};
pub use renderer::{LineVertex, MeshVertex, VulkanRenderer, create_headless_context};
pub use widget::ViewerWidget;
