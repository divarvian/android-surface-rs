//! # android-surface
//!
//! Zero-lag Android floating Dear ImGui overlay engine written in Rust.
//!
//! ## Highlights
//! - **Square Surface Rotation (`M × M`)**: creates a single SurfaceFlinger + EGL
//!   surface sized to `max(width, height)`. Rotating portrait ↔ landscape requires
//!   zero surface teardown and zero frame lag.
//! - **Multi-Touch `/dev/uinput` Pass-Through**: grabs physical touch devices once,
//!   auto-collects hit rectangles for all windows, popups, and combo dropdowns,
//!   and forwards all non-UI multi-touch gestures cleanly to Android's InputReader.
//! - **Crisp System / Custom TTF Fonts & Live Themes**: auto-loads Android's system
//!   `Roboto-Regular.ttf` (0 KB bloat) and supports live [`ThemePreset`] switching.
//! - **Smart Idle FPS, Zero-Dep Config Persistence, RGBA8 Textures & [`HudCanvas`]**.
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
//!         collapsible_window(ui, "Hello Android", &mut layout, ctx, |ctx| {
//!             ui.text(format!("Screen: {}x{}", ctx.width, ctx.height));
//!             if ui.button("Exit") {
//!                 ctx.running = false;
//!             }
//!         });
//!     })
//! }
//! ```

#[macro_use]
pub mod log;
pub mod app;
pub mod config;
pub mod frame_limiter;
pub mod hud;
pub mod input;
pub mod render;
pub mod signal;
pub mod window;

pub use app::{
    clamp_pos_to_screen, collapsible_window, combo_box, popup, FrameContext, OverlayApp,
    OverlayConfig, WindowLayoutState,
};
pub use config::ConfigStore;
pub use frame_limiter::{FrameLimiter, IdleFpsController};
pub use hud::HudCanvas;
pub use imgui;
pub use input::{InputManager, InputMode, ScreenViewport, TouchInjector, UiRect};
pub use render::{FontSourceConfig, Renderer, TextureOps, ThemePalette, ThemePreset, UiFontConfig};
pub use window::{ANativeWindow, DisplayInfo, SurfaceComposerClient};
