//! Dear ImGui + glow OpenGL ES 3 renderer with square-surface rotation support.
//!
//! Why `io.display_size = [surface_size, surface_size]`?
//! On Android SurfaceFlinger, the visible screen occupies the top-left
//! `[0..w, 0..h]` of our `M x M` square surface (`M = max(w, h)`).
//! Meanwhile, OpenGL's `(0, 0)` origin is at the bottom-left and
//! `imgui-glow-renderer` always calls `glViewport(0, 0, display_size.x, display_size.y)`.
//! Keeping `io.display_size = [M, M]` ensures ImGui's top-down ortho matrix maps
//! `(0, 0)` to the exact top-left of SurfaceFlinger in BOTH portrait and landscape,
//! with zero surface teardown on screen rotation!

use super::egl_context::{ANativeWindow, EglContext};
use glow::HasContext;

pub struct Renderer {
    pub imgui: imgui::Context,
    /// Dropped BEFORE `egl` so GL resources are destroyed while EGLContext is still current.
    glow_renderer: Option<imgui_glow_renderer::AutoRenderer>,
    egl: EglContext,
    last_time: f64,
}

impl Renderer {
    /// Create a new EGL + GLES3 + ImGui renderer bound to an `M x M` square surface.
    pub fn new(window: *mut ANativeWindow, surface_size: f32) -> Result<Self, String> {
        let egl = EglContext::new(window)?;

        let gl = unsafe {
            glow::Context::from_loader_function(|name| egl.get_proc_address(name))
        };

        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);

        let io = imgui.io_mut();
        io.display_size = [surface_size, surface_size];
        // On touchscreens, only allow moving windows from their title bar so body touches
        // never accidentally hijack taps/sliders/scrolls.
        io.config_windows_move_from_title_bar_only = true;

        // Responsive UI scale based on max screen dimension (surface_size = max(w, h))
        let scale_factor = (surface_size / 1280.0).clamp(1.0, 2.5);

        // Match 20px visual font size from ImGui's 13px default bitmap font
        io.font_global_scale = (20.0 / 13.0) * scale_factor;

        apply_dark_violet_theme(imgui.style_mut(), scale_factor);

        let glow_renderer = imgui_glow_renderer::AutoRenderer::initialize(gl, &mut imgui)
            .map_err(|e| format!("AutoRenderer init failed: {}", e))?;

        unsafe {
            glow_renderer.gl_context().clear_color(0.0, 0.0, 0.0, 0.0);
        }

        let last_time = get_time_sec();

        Ok(Self {
            imgui,
            glow_renderer: Some(glow_renderer),
            egl,
            last_time,
        })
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

    /// Render a single frame and return whatever value `ui_fn` produces (e.g. active UI rects).
    pub fn render_frame<R>(&mut self, ui_fn: impl FnOnce(&imgui::Ui) -> R) -> R {
        self.begin_imgui_frame();

        let result = {
            let ui = self.imgui.frame();
            ui_fn(ui)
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
    /// without destroying EGLContext, shaders, font textures, or ImGui state.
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

    /// Explicit, properly-ordered shutdown: GL resources first, then EGL context.
    pub fn shutdown(&mut self) {
        if self.glow_renderer.is_some() {
            let _ = self.egl.make_current();
            // Drop AutoRenderer while the EGL context is still valid and current.
            self.glow_renderer.take();
        }
        self.egl.shutdown();
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.shutdown();
    }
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
