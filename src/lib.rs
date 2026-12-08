//! # android-surface
//!
//! Android floating Dear ImGui overlay engine written in Rust.
//!
//! ## Overview
//! - **Square Surface Rotation (`M x M`)**: creates a single SurfaceFlinger + EGL
//!   surface sized to `max(width, height)`. Rotating between portrait and landscape
//!   updates coordinates without tearing down the surface or ImGui state.
//! - **Multi-Touch `/dev/uinput` Pass-Through**: grabs physical touch devices once,
//!   auto-collects hit rectangles for windows, popups, and combo dropdowns, and
//!   forwards non-UI multi-touch gestures to Android's InputReader.
//! - **System / Custom TTF Fonts & Live Themes**: loads Android's system
//!   `Roboto-Regular.ttf` by default and supports live [`ThemePreset`] switching.
//! - **Smart Idle FPS, Config Persistence, RGBA8 Textures & [`HudCanvas`]**.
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

/// Crate version string from `Cargo.toml` (e.g. `"0.7.0"`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
pub use render::{
    FontGlyphPreset, FontSourceConfig, Renderer, TextureOps, ThemePalette, ThemePreset,
    UiFontConfig,
};
pub use window::{ANativeWindow, DisplayInfo, NativeWindowHandle, SurfaceComposerClient};
