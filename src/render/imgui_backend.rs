//! Dear ImGui + glow OpenGL ES 3 renderer with:
//! - Square-surface rotation support (`io.display_size = [M, M]`)
//! - Custom TTF / Android system font loading (`UiFontConfig`)
//! - Synchronous user RGBA8 texture creation & automatic cleanup (`TextureStore`)

use std::path::PathBuf;

use glow::HasContext;

use super::egl_context::{ANativeWindow, EglContext};
use super::texture::{TextureOps, TextureStore};

/// Candidate Android system fonts searched by [`FontSourceConfig::SystemDefault`].
const ANDROID_SYSTEM_FONTS: &[&str] = &[
    "/system/fonts/Roboto-Regular.ttf",
    "/system/fonts/NotoSans-Regular.ttf",
    "/system/fonts/DroidSans.ttf",
];

/// Where to load the overlay's UI font from.
#[derive(Debug, Clone)]
pub enum FontSourceConfig {
    /// Auto-loads Android's crisp vector system font (`/system/fonts/Roboto-Regular.ttf`,
    /// falling back to `NotoSans-Regular.ttf` / `DroidSans.ttf`, then ImGui's built-in font).
    /// Adds **0 KB** to the binary.
    SystemDefault,
    /// Load a TrueType/OpenType font file from disk (falls back to built-in on error).
    FromFile(PathBuf),
    /// Load a TrueType/OpenType font from raw bytes (falls back to built-in on error).
    FromBytes(Vec<u8>),
    /// Always use Dear ImGui's embedded 13px bitmap font.
    Builtin,
}

/// UI font configuration passed to [`crate::OverlayConfig`] / [`Renderer::new_with_font`].
#[derive(Debug, Clone)]
pub struct UiFontConfig {
    pub source: FontSourceConfig,
    /// Logical base font size before high-DPI scaling (default: `20.0`).
    pub base_size: f32,
}

impl Default for UiFontConfig {
    fn default() -> Self {
        Self {
            source: FontSourceConfig::SystemDefault,
            base_size: 20.0,
        }
    }
}

pub struct Renderer {
    pub imgui: imgui::Context,
    /// Dropped BEFORE `egl` so GL resources are destroyed while EGLContext is still current.
    glow_renderer: Option<imgui_glow_renderer::AutoRenderer>,
    textures: TextureStore,
    egl: EglContext,
    last_time: f64,
    active_font_name: String,
}

impl Renderer {
    /// Create a renderer with the default font configuration ([`UiFontConfig::default`]).
    pub fn new(window: *mut ANativeWindow, surface_size: f32) -> Result<Self, String> {
        Self::new_with_font(window, surface_size, &UiFontConfig::default())
    }

    /// Create a new EGL + GLES3 + ImGui renderer bound to an `M × M` square surface
    /// with custom font settings.
    pub fn new_with_font(
        window: *mut ANativeWindow,
        surface_size: f32,
        font_cfg: &UiFontConfig,
    ) -> Result<Self, String> {
        let egl = EglContext::new(window)?;

        let gl = unsafe { glow::Context::from_loader_function(|name| egl.get_proc_address(name)) };

        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);

        let scale_factor = (surface_size / 1280.0).clamp(1.0, 2.5);
        let base_size = font_cfg.base_size.clamp(10.0, 48.0);
        let target_px = (base_size * scale_factor).round();

        let (loaded_ttf, active_font_name) = configure_fonts(&mut imgui, font_cfg, target_px);

        {
            let io = imgui.io_mut();
            io.display_size = [surface_size, surface_size];
            // On touchscreens, only allow dragging windows from their title bar.
            io.config_windows_move_from_title_bar_only = true;

            // Crisp native rasterization for TTF; global scale only for 13px bitmap fallback.
            io.font_global_scale = if loaded_ttf {
                1.0
            } else {
                (base_size / 13.0) * scale_factor
            };
        }

        apply_dark_violet_theme(imgui.style_mut(), scale_factor);

        let glow_renderer = imgui_glow_renderer::AutoRenderer::initialize(gl, &mut imgui)
            .map_err(|e| format!("AutoRenderer init failed: {}", e))?;

        unsafe {
            glow_renderer.gl_context().clear_color(0.0, 0.0, 0.0, 0.0);
        }

        crate::log_i!(
            "Renderer ready (surface={}x{}, scale={:.2}, font={})",
            surface_size as i32,
            surface_size as i32,
            scale_factor,
            active_font_name
        );

        Ok(Self {
            imgui,
            glow_renderer: Some(glow_renderer),
            textures: TextureStore::new(),
            egl,
            last_time: get_time_sec(),
            active_font_name,
        })
    }

    /// Name/description of the active loaded font (shown in Debug diagnostics).
    pub fn active_font_name(&self) -> &str {
        &self.active_font_name
    }

    /// Create a new RGBA8 GPU texture directly on the renderer.
    pub fn create_rgba_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        let renderer = self
            .glow_renderer
            .as_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.textures.create_rgba(renderer, width, height, rgba)
    }

    /// Update an existing RGBA8 GPU texture in place.
    pub fn update_rgba_texture(
        &mut self,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        let renderer = self
            .glow_renderer
            .as_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.textures.update_rgba(renderer, id, width, height, rgba)
    }

    /// Destroy a user-created GPU texture.
    pub fn destroy_texture(&mut self, id: imgui::TextureId) -> bool {
        match self.glow_renderer.as_mut() {
            Some(renderer) => self.textures.destroy(renderer, id),
            None => false,
        }
    }

    fn begin_imgui_frame(&mut self) {
        let current_time = get_time_sec();
        let delta = current_time - self.last_time;
        self.last_time = current_time;

        let io = self.imgui.io_mut();
        // Dear ImGui asserts DeltaTime > 0.0; clamp both zero and huge sleep spikes.
        io.delta_time = if delta > 0.0 && delta.is_finite() {
            (delta as f32).min(0.25)
        } else {
            1.0 / 60.0
        };
    }

    /// Access ImGui IO for input forwarding (call before `render_frame`).
    pub fn with_imgui_io(&mut self, f: impl FnOnce(&mut imgui::Io)) {
        f(self.imgui.io_mut());
    }

    /// Render a single frame. Exposes [`TextureOps`] alongside `&imgui::Ui` using
    /// disjoint field borrows so callers can create/update GPU textures synchronously.
    pub fn render_frame<R>(&mut self, ui_fn: impl FnOnce(&imgui::Ui, TextureOps<'_>) -> R) -> R {
        self.begin_imgui_frame();

        let result = {
            // Disjoint field borrows: `self.imgui` vs `self.glow_renderer` + `self.textures`.
            let ui = self.imgui.frame();
            let tex_ops = TextureOps::new(self.glow_renderer.as_mut(), &mut self.textures);
            ui_fn(ui, tex_ops)
        };

        let draw_data = self.imgui.render();

        if let Some(ref mut glow_renderer) = self.glow_renderer {
            unsafe {
                glow_renderer.gl_context().clear(glow::COLOR_BUFFER_BIT);
            }
            if let Err(e) = glow_renderer.render(draw_data) {
                crate::log_e!("ImGui draw render failed: {}", e);
            }
            if let Err(e) = self.egl.swap_buffers() {
                crate::log_w!("eglSwapBuffers warning: {}", e);
            }
        }

        result
    }

    /// Swap to a new `ANativeWindow` (e.g. when toggling `FLAG_SECURE` / Streamer Mode)
    /// without destroying EGLContext, shaders, font textures, user textures, or ImGui state.
    pub fn update_surface(
        &mut self,
        window: *mut ANativeWindow,
        surface_size: f32,
    ) -> Result<(), String> {
        self.egl.update_surface(window)?;
        self.imgui.io_mut().display_size = [surface_size, surface_size];
        if let Some(ref glow_renderer) = self.glow_renderer {
            unsafe {
                glow_renderer.gl_context().clear_color(0.0, 0.0, 0.0, 0.0);
            }
        }
        Ok(())
    }

    /// Explicit, properly-ordered shutdown: user GL textures -> AutoRenderer -> EGLContext.
    pub fn shutdown(&mut self) {
        if let Some(mut glow_renderer) = self.glow_renderer.take() {
            let _ = self.egl.make_current();
            self.textures.cleanup_all(&mut glow_renderer);
            drop(glow_renderer);
        }
        self.egl.shutdown();
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Resolve and add the configured font to `imgui.fonts()`.
/// Returns `(loaded_ttf, human_readable_font_label)`.
fn configure_fonts(
    imgui: &mut imgui::Context,
    font_cfg: &UiFontConfig,
    target_px: f32,
) -> (bool, String) {
    let ttf_bytes: Option<(Vec<u8>, String)> = match &font_cfg.source {
        FontSourceConfig::Builtin => None,
        FontSourceConfig::FromBytes(bytes) => {
            if bytes.is_empty() {
                None
            } else {
                Some((bytes.clone(), format!("Custom TTF ({:.0}px)", target_px)))
            }
        }
        FontSourceConfig::FromFile(path) => match std::fs::read(path) {
            Ok(bytes) if !bytes.is_empty() => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "custom.ttf".into());
                Some((bytes, format!("{} ({:.0}px)", name, target_px)))
            }
            Ok(_) => {
                crate::log_w!("Font file {:?} is empty, falling back to built-in", path);
                None
            }
            Err(e) => {
                crate::log_w!("Failed to read font {:?} ({}), falling back to built-in", path, e);
                None
            }
        },
        FontSourceConfig::SystemDefault => load_first_available_system_font(ANDROID_SYSTEM_FONTS)
            .map(|(bytes, file_name)| (bytes, format!("{} ({:.0}px)", file_name, target_px))),
    };

    if let Some((bytes, label)) = ttf_bytes {
        imgui.fonts().add_font(&[imgui::FontSource::TtfData {
            data: &bytes,
            size_pixels: target_px,
            config: Some(imgui::FontConfig {
                size_pixels: target_px,
                oversample_h: 2,
                oversample_v: 1,
                pixel_snap_h: true,
                ..Default::default()
            }),
        }]);
        (true, label)
    } else {
        imgui
            .fonts()
            .add_font(&[imgui::FontSource::DefaultFontData { config: None }]);
        (false, format!("ImGui Builtin ({:.0}px scaled)", target_px))
    }
}

fn load_first_available_system_font(candidates: &[&str]) -> Option<(Vec<u8>, String)> {
    for &path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string());
                return Some((bytes, name));
            }
        }
    }
    None
}

fn apply_dark_violet_theme(style: &mut imgui::Style, scale_factor: f32) {
    style.scale_all_sizes(scale_factor);

    style.window_rounding = 12.0 * scale_factor;
    style.frame_rounding = 6.0 * scale_factor;
    style.popup_rounding = 6.0 * scale_factor;
    style.scrollbar_rounding = 12.0 * scale_factor;
    style.grab_rounding = 6.0 * scale_factor;
    style.tab_rounding = 6.0 * scale_factor;

    style.frame_padding = [10.0 * scale_factor, 8.0 * scale_factor];
    style.touch_extra_padding = [6.0 * scale_factor, 6.0 * scale_factor];
    style.item_spacing = [10.0 * scale_factor, 10.0 * scale_factor];
    style.window_padding = [16.0 * scale_factor, 16.0 * scale_factor];
    style.indent_spacing = 20.0 * scale_factor;
    style.scrollbar_size = 16.0 * scale_factor;
    style.grab_min_size = 12.0 * scale_factor;
    style.tab_min_width_for_close_button = 0.0;

    let bg_color = [0.08, 0.08, 0.10, 0.95];
    let frame_color = [0.14, 0.14, 0.18, 1.00];
    let frame_hover_color = [0.20, 0.20, 0.26, 1.00];
    let accent_color = [0.55, 0.35, 0.95, 1.00];
    let accent_hover_color = [0.65, 0.45, 1.00, 1.00];
    let accent_active_color = [0.45, 0.25, 0.85, 1.00];

    style[imgui::StyleColor::Text] = [0.95, 0.95, 0.95, 1.00];
    style[imgui::StyleColor::TextDisabled] = [0.50, 0.50, 0.50, 1.00];
    style[imgui::StyleColor::WindowBg] = bg_color;
    style[imgui::StyleColor::ChildBg] = [0.00, 0.00, 0.00, 0.00];
    style[imgui::StyleColor::PopupBg] = [0.12, 0.12, 0.14, 0.95];
    style[imgui::StyleColor::Border] = [0.25, 0.25, 0.30, 0.50];
    style[imgui::StyleColor::BorderShadow] = [0.00, 0.00, 0.00, 0.00];
    style[imgui::StyleColor::FrameBg] = frame_color;
    style[imgui::StyleColor::FrameBgHovered] = frame_hover_color;
    style[imgui::StyleColor::FrameBgActive] = frame_hover_color;
    style[imgui::StyleColor::TitleBg] = bg_color;
    style[imgui::StyleColor::TitleBgActive] = bg_color;
    style[imgui::StyleColor::TitleBgCollapsed] = bg_color;
    style[imgui::StyleColor::MenuBarBg] = [0.10, 0.10, 0.12, 1.00];
    style[imgui::StyleColor::ScrollbarBg] = [0.02, 0.02, 0.02, 0.00];
    style[imgui::StyleColor::ScrollbarGrab] = [0.30, 0.30, 0.35, 1.00];
    style[imgui::StyleColor::ScrollbarGrabHovered] = [0.40, 0.40, 0.45, 1.00];
    style[imgui::StyleColor::ScrollbarGrabActive] = [0.50, 0.50, 0.55, 1.00];
    style[imgui::StyleColor::CheckMark] = accent_color;
    style[imgui::StyleColor::SliderGrab] = accent_color;
    style[imgui::StyleColor::SliderGrabActive] = accent_active_color;
    style[imgui::StyleColor::Button] = frame_color;
    style[imgui::StyleColor::ButtonHovered] = frame_hover_color;
    style[imgui::StyleColor::ButtonActive] = accent_active_color;
    style[imgui::StyleColor::Header] = frame_color;
    style[imgui::StyleColor::HeaderHovered] = frame_hover_color;
    style[imgui::StyleColor::HeaderActive] = accent_active_color;
    style[imgui::StyleColor::Separator] = [0.25, 0.25, 0.30, 0.50];
    style[imgui::StyleColor::SeparatorHovered] = accent_hover_color;
    style[imgui::StyleColor::SeparatorActive] = accent_active_color;
    style[imgui::StyleColor::ResizeGrip] = [0.26, 0.59, 0.98, 0.25];
    style[imgui::StyleColor::ResizeGripHovered] = [0.26, 0.59, 0.98, 0.67];
    style[imgui::StyleColor::ResizeGripActive] = [0.26, 0.59, 0.98, 0.95];

    style[imgui::StyleColor::Tab] = [0.11, 0.11, 0.14, 1.0];
    style[imgui::StyleColor::TabHovered] = frame_hover_color;
    style[imgui::StyleColor::TabActive] = accent_color;
    style[imgui::StyleColor::TabUnfocused] = [0.09, 0.09, 0.12, 1.0];
    style[imgui::StyleColor::TabUnfocusedActive] = [0.25, 0.15, 0.45, 1.0];

    style[imgui::StyleColor::PlotLines] = accent_color;
    style[imgui::StyleColor::PlotLinesHovered] = accent_hover_color;
    style[imgui::StyleColor::PlotHistogram] = accent_color;
    style[imgui::StyleColor::PlotHistogramHovered] = accent_hover_color;
    style[imgui::StyleColor::TextSelectedBg] =
        [accent_color[0], accent_color[1], accent_color[2], 0.35];
    style[imgui::StyleColor::DragDropTarget] = [1.00, 1.00, 0.00, 0.90];
    style[imgui::StyleColor::NavHighlight] = accent_color;
}

fn get_time_sec() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as f64 + (ts.tv_nsec as f64 / 1_000_000_000.0)
}
