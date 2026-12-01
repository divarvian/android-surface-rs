//! High-level overlay application runner (`OverlayApp`).
//!
//! Encapsulates SurfaceFlinger square-surface lifecycle, zero-lag rotation,
//! EGL/GLES3 + Dear ImGui rendering, `/dev/uinput` multi-touch pass-through,
//! live privacy flag toggling, and `SIGINT`/`SIGTERM` graceful shutdown.

use std::ffi::CString;

use crate::frame_limiter::FrameLimiter;
use crate::input::{InputManager, InputMode, ScreenViewport, UiRect};
use crate::render::Renderer;
use crate::signal;
use crate::window::{ANativeWindow, SurfaceComposerClient};

/// Configuration for launching an [`OverlayApp`].
#[derive(Debug, Clone)]
pub struct OverlayConfig {
    /// Surface name visible in `dumpsys SurfaceFlinger`.
    pub surface_name: String,
    /// Initial frame rate cap (clamped to `>= 1`).
    pub target_fps: u32,
    /// Hide overlay surface from capture layers (metadata / flag `0x40`).
    pub streamer_mode: bool,
    /// Apply `FLAG_SECURE` (`0x80` — black screen in screen recordings).
    pub hide_from_record: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            surface_name: String::from("android-surface"),
            target_fps: 60,
            streamer_mode: true,
            hide_from_record: false,
        }
    }
}

/// Per-frame state passed to the user's UI callback.
///
/// Mutating `running`, `target_fps`, `streamer_mode`, or `hide_from_record` takes
/// effect automatically on the current/next frame.
#[derive(Debug, Clone)]
pub struct FrameContext {
    /// Active visible screen width in pixels (updates on rotation).
    pub width: i32,
    /// Active visible screen height in pixels (updates on rotation).
    pub height: i32,
    /// Android `ui::Rotation` (`0` = 0°, `1` = 90°, `2` = 180°, `3` = 270°).
    pub orientation: u32,
    /// Underlying square surface side length `M = max(width, height)`.
    pub surface_size: i32,
    /// `true` on the first frame immediately after orientation or dimensions changed.
    pub rotated_this_frame: bool,
    /// Active touch transport mode (`UinputPassthrough`, `PassiveFallback`, or `Dummy`).
    pub input_mode: InputMode,

    // Live mutable controls
    /// Set to `false` to exit the overlay loop cleanly.
    pub running: bool,
    /// Target frame rate cap.
    pub target_fps: u32,
    /// Live toggle for streamer mode (`0x40` / metadata).
    pub streamer_mode: bool,
    /// Live toggle for `FLAG_SECURE` (`0x80`).
    pub hide_from_record: bool,
}

impl FrameContext {
    pub fn is_landscape(&self) -> bool {
        self.width > self.height
    }
}

/// Clamp a window `(pos, size)` inside `[margin .. screen - margin]`.
pub fn clamp_pos_to_screen(
    pos: [f32; 2],
    size: [f32; 2],
    screen_w: f32,
    screen_h: f32,
    margin: f32,
) -> [f32; 2] {
    let max_x = (screen_w - size[0] - margin).max(margin);
    let max_y = (screen_h - size[1] - margin).max(margin);
    [pos[0].clamp(margin, max_x), pos[1].clamp(margin, max_y)]
}

/// Persistent geometry state for a collapsible floating overlay window.
#[derive(Debug, Clone, Default)]
pub struct WindowLayoutState {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub is_collapsed: bool,
    initialized: bool,
}

/// Render a collapsible floating ImGui window (without a close `X` button) that
/// auto-clamps on screen rotation and ALWAYS returns its exact live [`UiRect`]
/// — even while collapsed — so touch hit-testing stays accurate.
pub fn collapsible_window<F>(
    _ui: &imgui::Ui,
    title: &str,
    layout: &mut WindowLayoutState,
    ctx: &mut FrameContext,
    body: F,
) -> UiRect
where
    F: FnOnce(&mut FrameContext),
{
    const HIT_PADDING_PX: f32 = 8.0;
    const EDGE_MARGIN_PX: f32 = 8.0;

    let sw = ctx.width.max(1) as f32;
    let sh = ctx.height.max(1) as f32;

    let (default_w, default_h) = if ctx.is_landscape() {
        ((sw * 0.42).max(340.0), (sh * 0.62).max(260.0))
    } else {
        ((sw * 0.78).max(320.0), (sh * 0.42).max(280.0))
    };

    let max_w = (sw * 0.92).max(300.0);
    let max_h = (sh * 0.85).max(220.0);

    if !layout.initialized {
        layout.size = [default_w.min(max_w), default_h.min(max_h)];
        layout.pos = [
            ((sw - layout.size[0]) * 0.5).max(EDGE_MARGIN_PX),
            ((sh - layout.size[1]) * 0.25).max(EDGE_MARGIN_PX),
        ];
        layout.initialized = true;
    }

    let cond = if ctx.rotated_this_frame {
        layout.size = [
            layout.size[0].clamp(300.0, max_w),
            layout.size[1].clamp(200.0, max_h),
        ];
        layout.pos = clamp_pos_to_screen(layout.pos, layout.size, sw, sh, EDGE_MARGIN_PX);
        imgui::sys::ImGuiCond_Always as imgui::sys::ImGuiCond
    } else {
        imgui::sys::ImGuiCond_Once as imgui::sys::ImGuiCond
    };

    let c_title = CString::new(title).unwrap_or_else(|_| CString::new("Overlay").unwrap());

    unsafe {
        imgui::sys::igSetNextWindowPos(
            imgui::sys::ImVec2 {
                x: layout.pos[0],
                y: layout.pos[1],
            },
            cond,
            imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
        );
        imgui::sys::igSetNextWindowSize(
            imgui::sys::ImVec2 {
                x: layout.size[0],
                y: layout.size[1],
            },
            cond,
        );
        imgui::sys::igSetNextWindowSizeConstraints(
            imgui::sys::ImVec2 { x: 300.0, y: 200.0 },
            imgui::sys::ImVec2 { x: max_w, y: max_h },
            None,
            std::ptr::null_mut(),
        );

        let expanded = imgui::sys::igBegin(c_title.as_ptr(), std::ptr::null_mut(), 0);

        let mut win_pos = imgui::sys::ImVec2 { x: 0.0, y: 0.0 };
        let mut win_size = imgui::sys::ImVec2 { x: 0.0, y: 0.0 };
        imgui::sys::igGetWindowPos(&mut win_pos);
        imgui::sys::igGetWindowSize(&mut win_size);

        layout.pos = [win_pos.x, win_pos.y];
        layout.is_collapsed = !expanded;
        if expanded {
            layout.size = [win_size.x, win_size.y];
            body(ctx);
        }

        imgui::sys::igEnd();

        UiRect::new(win_pos.x, win_pos.y, win_size.x, win_size.y).expanded(HIT_PADDING_PX)
    }
}

/// Runner for a floating Android ImGui overlay.
pub struct OverlayApp;

impl OverlayApp {
    /// Initialize SurfaceFlinger, EGL/GLES3/ImGui, and touch input, then run the
    /// render loop until `ctx.running` is set to `false` or `SIGINT`/`SIGTERM` arrives.
    ///
    /// `on_frame` must return the list of screen-space [`UiRect`]s representing
    /// interactive overlay windows so the touch thread can intercept only UI touches
    /// and pass all other multi-touch gestures through to `/dev/uinput`.
    pub fn run<F>(config: OverlayConfig, mut on_frame: F) -> Result<(), String>
    where
        F: FnMut(&imgui::Ui, &mut FrameContext) -> Vec<UiRect>,
    {
        signal::install_signal_handlers();
        crate::log_i!("android-surface starting (surface={})...", config.surface_name);

        let mut composer = SurfaceComposerClient::new()?;
        let display_info = composer.get_display_info()?;
        if !display_info.is_valid() {
            return Err(format!(
                "Invalid display dimensions: {}x{}",
                display_info.width, display_info.height
            ));
        }

        let mut width = display_info.width;
        let mut height = display_info.height;
        let mut orientation = display_info.orientation;
        let mut surface_size = display_info.square_size();

        crate::log_i!(
            "Display: {}x{} orientation={} (square surface={}x{})",
            width,
            height,
            orientation,
            surface_size,
            surface_size
        );

        let mut applied_hide = config.streamer_mode;
        let mut applied_secure = config.hide_from_record;

        let mut native_window = composer.create_surface(
            &config.surface_name,
            surface_size,
            surface_size,
            applied_hide,
            applied_secure,
        )?;

        let mut renderer = match Renderer::new(native_window, surface_size as f32) {
            Ok(r) => r,
            Err(e) => {
                composer.destroy_surface(native_window);
                return Err(e);
            }
        };

        let initial_viewport = ScreenViewport {
            orientation,
            width,
            height,
        };
        let mut input_mgr = match InputManager::new(initial_viewport) {
            Ok(mut mgr) => {
                if let Err(e) = mgr.start() {
                    crate::log_w!("Failed to start input thread: {}", e);
                } else {
                    crate::log_i!("Input manager started ({})", mgr.mode().as_str());
                }
                mgr
            }
            Err(e) => {
                crate::log_w!("Touch input unavailable: {}", e);
                InputManager::dummy()
            }
        };

        let mut ctx = FrameContext {
            width,
            height,
            orientation,
            surface_size,
            rotated_this_frame: false,
            input_mode: input_mgr.mode(),
            running: true,
            target_fps: config.target_fps.max(1),
            streamer_mode: applied_hide,
            hide_from_record: applied_secure,
        };

        let mut frame_limiter = FrameLimiter::new(ctx.target_fps);

        while ctx.running && !signal::should_shutdown() {
            frame_limiter.set_target_fps(ctx.target_fps);
            frame_limiter.begin_frame();
            ctx.rotated_this_frame = false;

            // Poll display state (internally throttled to 250ms, leak-free).
            if let Ok(info) = composer.get_display_info() {
                if info.is_valid()
                    && (info.orientation != orientation
                        || info.width != width
                        || info.height != height)
                {
                    crate::log_i!(
                        "Display rotated/changed: {}x{} ({}°) -> {}x{} ({}°)",
                        width,
                        height,
                        orientation * 90,
                        info.width,
                        info.height,
                        info.orientation * 90
                    );

                    width = info.width;
                    height = info.height;
                    orientation = info.orientation;

                    ctx.width = width;
                    ctx.height = height;
                    ctx.orientation = orientation;
                    ctx.rotated_this_frame = true;

                    input_mgr.set_viewport(ScreenViewport {
                        orientation,
                        width,
                        height,
                    });

                    // Only recreate square surface if `max(w, h)` itself changed (e.g. foldable).
                    let needed_square = info.square_size();
                    if needed_square != surface_size {
                        if let Some(new_win) = recreate_surface_preserving_renderer(
                            &mut composer,
                            &mut renderer,
                            native_window,
                            &config.surface_name,
                            needed_square,
                            applied_hide,
                            applied_secure,
                        ) {
                            native_window = new_win;
                            surface_size = needed_square;
                            ctx.surface_size = surface_size;
                        } else {
                            break;
                        }
                    }
                }
            }

            // Live privacy flag toggles (reuse EGLContext & ImGui state).
            if ctx.streamer_mode != applied_hide || ctx.hide_from_record != applied_secure {
                applied_hide = ctx.streamer_mode;
                applied_secure = ctx.hide_from_record;
                if let Some(new_win) = recreate_surface_preserving_renderer(
                    &mut composer,
                    &mut renderer,
                    native_window,
                    &config.surface_name,
                    surface_size,
                    applied_hide,
                    applied_secure,
                ) {
                    native_window = new_win;
                } else {
                    break;
                }
            }

            renderer.with_imgui_io(|io| {
                input_mgr.update_imgui(io);
            });

            let ui_rects = renderer.render_frame(|ui| on_frame(ui, &mut ctx));
            input_mgr.set_overlay_state(
                ScreenViewport {
                    orientation,
                    width,
                    height,
                },
                ui_rects,
            );

            frame_limiter.end_frame();
        }

        // Ordered graceful shutdown: input -> GL/EGL -> SurfaceFlinger.
        crate::log_i!("android-surface shutting down...");
        input_mgr.shutdown();
        renderer.shutdown();
        composer.destroy_surface(native_window);
        Ok(())
    }
}

fn recreate_surface_preserving_renderer(
    composer: &mut SurfaceComposerClient,
    renderer: &mut Renderer,
    old_window: *mut ANativeWindow,
    surface_name: &str,
    surface_size: i32,
    hide: bool,
    secure: bool,
) -> Option<*mut ANativeWindow> {
    let new_window =
        match composer.create_surface(surface_name, surface_size, surface_size, hide, secure) {
            Ok(w) => w,
            Err(e) => {
                crate::log_e!("Failed to recreate surface: {}", e);
                return None;
            }
        };

    if let Err(e) = renderer.update_surface(new_window, surface_size as f32) {
        crate::log_e!("Failed to swap EGLSurface: {}", e);
        composer.destroy_surface(new_window);
        return None;
    }

    composer.destroy_surface(old_window);
    Some(new_window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_offscreen_window_after_rotation() {
        // Window was at x=1800 in landscape (2400x1080), now rotated to portrait (1080x2400)
        let clamped = clamp_pos_to_screen([1800.0, 200.0], [400.0, 300.0], 1080.0, 2400.0, 8.0);
        assert_eq!(clamped, [672.0, 200.0]);

        let clamped_neg = clamp_pos_to_screen([-50.0, -20.0], [200.0, 100.0], 1080.0, 2400.0, 8.0);
        assert_eq!(clamped_neg, [8.0, 8.0]);
    }
}
