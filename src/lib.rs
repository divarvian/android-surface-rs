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
//! - **Crisp System / Custom TTF Fonts**: auto-loads `/system/fonts/Roboto-Regular.ttf`
//!   (0 KB binary bloat) or user-supplied TTF files/bytes.
//! - **Smart Idle FPS**: automatically drops to power-saving FPS when untouched,
//!   with instant wake on touch, rotation, or [`FrameContext::keep_awake`].
//! - **RGBA8 Texture API & Fullscreen [`HudCanvas`]**: synchronous GPU texture
//!   uploads and clipped background HUD drawing primitives.
//!
//! ## Quick Start
//! ```no_run
//! use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};
//!
//! fn main() -> Result<(), String> {
//!     let mut layout = WindowLayoutState::default();
//!     OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
//!         let hud = ctx.hud(ui);
//!         hud.fps_badge(ui, [20.0, 40.0], ui.io().framerate, ctx.is_idle);
//!
//!         let rect = collapsible_window(ui, "Hello Android", &mut layout, ctx, |ctx| {
//!             ui.text(format!("Screen: {}x{}", ctx.width, ctx.height));
//!             if ui.button("Exit") {
//!                 ctx.running = false;
//!             }
//!         });
//!         vec![rect]
//!     })
//! }
//! ```

#[macro_use]
pub mod log;
pub mod app;
pub mod frame_limiter;
pub mod hud;
pub mod input;
pub mod render;
pub mod signal;
pub mod window;

pub use app::{
    clamp_pos_to_screen, collapsible_window, FrameContext, OverlayApp, OverlayConfig,
    WindowLayoutState,
};
pub use frame_limiter::{FrameLimiter, IdleFpsController};
pub use hud::HudCanvas;
pub use imgui;
pub use input::{InputManager, InputMode, ScreenViewport, UiRect};
pub use render::{FontSourceConfig, Renderer, TextureOps, UiFontConfig};
pub use window::{ANativeWindow, DisplayInfo, SurfaceComposerClient};
