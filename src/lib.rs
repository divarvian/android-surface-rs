//! # android-surface
//!
//! Zero-lag Android floating Dear ImGui overlay engine written in Rust.
//!
//! ## Highlights
//! - **Square Surface Rotation (`M × M`)**: creates a single SurfaceFlinger + EGL
//!   surface sized to `max(width, height)`. Rotating portrait ↔ landscape requires
//!   zero surface teardown and zero frame lag.
//! - **Multi-Touch `/dev/uinput` Pass-Through**: grabs physical touch devices once,
//!   hit-tests active UI rects directly in the input thread, and forwards all
//!   non-UI multi-touch gestures cleanly to Android's InputReader (with automatic
//!   passive fallback if `/dev/uinput` is unavailable).
//! - **Android 8–17+ Support**: resolves version-specific `libgui.so`/`libutils.so`
//!   SurfaceFlinger symbols dynamically with leak-free `display_token` caching.
//!
//! ## Quick Start
//! ```no_run
//! use android_surface::{OverlayApp, OverlayConfig, UiRect};
//!
//! fn main() -> Result<(), String> {
//!     OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
//!         let mut rects = Vec::new();
//!         ui.window("Hello Android").build(|| {
//!             ui.text(format!("Screen: {}x{}", ctx.width, ctx.height));
//!             if ui.button("Exit") {
//!                 ctx.running = false;
//!             }
//!             let p = ui.window_pos();
//!             let s = ui.window_size();
//!             rects.push(UiRect::new(p[0], p[1], s[0], s[1]).expanded(8.0));
//!         });
//!         rects
//!     })
//! }
//! ```

#[macro_use]
pub mod log;
pub mod app;
pub mod frame_limiter;
pub mod input;
pub mod render;
pub mod signal;
pub mod window;

pub use app::{
    clamp_pos_to_screen, collapsible_window, FrameContext, OverlayApp, OverlayConfig,
    WindowLayoutState,
};
pub use frame_limiter::FrameLimiter;
pub use imgui;
pub use input::{InputManager, InputMode, ScreenViewport, UiRect};
pub use render::Renderer;
pub use window::{ANativeWindow, DisplayInfo, SurfaceComposerClient};
