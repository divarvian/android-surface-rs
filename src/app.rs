//! High-level overlay application runner (`OverlayApp`).
//!
//! Encapsulates:
//! - SurfaceFlinger `M × M` square surface + zero-lag rotation
//! - EGL/GLES3 + Dear ImGui rendering with Android system/custom TTF fonts & live themes
//! - `/dev/uinput` multi-touch pass-through with automatic multi-window & popup hit-testing
//! - Smart Idle FPS power throttling (with `ctx.keep_awake()` override)
//! - Synchronous GPU RGBA8 texture creation (`ctx.create_rgba_texture(...)`)
//! - Fullscreen background HUD helper (`ctx.hud(ui)`)
//! - Live `FLAG_SECURE` / Streamer Mode toggling & `SIGINT`/`SIGTERM` graceful shutdown

use std::ffi::CString;
use std::os::raw::c_char;
use std::time::Duration;

use crate::frame_limiter::{FrameLimiter, IdleFpsController};
use crate::hud::HudCanvas;
use crate::input::{InputManager, InputMode, ScreenViewport, TouchInjector, UiRect};
use crate::render::{Renderer, TextureOps, ThemePreset, UiFontConfig};
use crate::signal;
use crate::window::{NativeWindowHandle, SurfaceComposerClient};

const DEFAULT_HIT_PADDING_PX: f32 = 8.0;
const EDGE_MARGIN_PX: f32 = 8.0;

/// Configuration for launching an [`OverlayApp`].
#[derive(Debug, Clone)]
pub struct OverlayConfig {
    /// Surface name visible in `dumpsys SurfaceFlinger`.
    pub surface_name: String,
    /// Active frame rate cap (clamped to `>= 1`).
    pub target_fps: u32,
    /// Optional power-saving FPS cap applied after `idle_timeout` without UI touch
    /// or `ctx.keep_awake()` calls (default: `Some(15)`). Set `None` to disable.
    pub idle_fps: Option<u32>,
    /// Inactivity duration before dropping to `idle_fps` (default: `2s`).
    pub idle_timeout: Duration,
    /// Hide overlay surface from capture layers (metadata / flag `0x40`).
    pub streamer_mode: bool,
    /// Apply `FLAG_SECURE` (`0x80`: black screen in screen recordings).
    pub hide_from_record: bool,
    /// UI font configuration (defaults to Android system `Roboto-Regular.ttf`).
    pub font: UiFontConfig,
    /// Initial color theme preset (can also be changed live via `ctx.theme`).
    pub theme: ThemePreset,
    /// Mirror overlay onto secondary/virtual displays via `mirrorSurface` (Android 13-17+,
    /// default: `false`).
    pub mirror_displays: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            surface_name: String::from("android-surface"),
            target_fps: 60,
            idle_fps: Some(15),
            idle_timeout: Duration::from_secs(2),
            streamer_mode: true,
            hide_from_record: false,
            font: UiFontConfig::default(),
            theme: ThemePreset::default(),
            mirror_displays: false,
        }
    }
}

/// Per-frame state, auto hit-rect collector, and GPU texture operations passed
/// to the user's UI callback.
pub struct FrameContext<'a> {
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
    /// Human-readable label of the active loaded font (e.g. `"Roboto-Regular.ttf (38px)"`).
    pub active_font: &'a str,
    /// Effective FPS cap currently applied by the frame limiter (`target_fps` or `idle_fps`).
    pub effective_fps: u32,
    /// `true` while power-saving idle throttling is active.
    pub is_idle: bool,
    /// Number of interactive UI hit rectangles published on the previous frame.
    pub last_hit_rect_count: usize,

    // Live mutable controls
    /// Set to `false` to exit the overlay loop cleanly.
    pub running: bool,
    /// Active target frame rate cap.
    pub target_fps: u32,
    /// Optional power-saving idle FPS cap (`None` disables throttling).
    pub idle_fps: Option<u32>,
    /// Live toggle for streamer mode (`0x40` / metadata).
    pub streamer_mode: bool,
    /// Live toggle for `FLAG_SECURE` (`0x80`).
    pub hide_from_record: bool,
    /// Live color theme preset (mutating updates ImGui colors immediately on next frame).
    pub theme: ThemePreset,
    /// Live toggle for secondary/virtual display mirroring (Android 13-17+).
    pub mirror_displays: bool,

    keep_awake_requested: bool,
    hit_rects: &'a mut Vec<UiRect>,
    textures: TextureOps<'a>,
    injector: &'a TouchInjector,
}

impl<'a> FrameContext<'a> {
    pub fn is_landscape(&self) -> bool {
        self.width > self.height
    }

    /// Access the non-blocking `/dev/uinput` [`TouchInjector`] handle (cloneable across threads).
    pub fn touch_injector(&self) -> &TouchInjector {
        self.injector
    }

    /// Prevent Smart Idle FPS throttling for real-time HUDs / animations.
    pub fn keep_awake(&mut self) {
        self.keep_awake_requested = true;
    }

    /// Register a screen-space rectangle as interactive UI so touches inside it
    /// are routed to ImGui instead of passing through to `/dev/uinput`.
    pub fn register_hit_rect(&mut self, rect: UiRect) {
        self.hit_rects.push(rect);
    }

    /// Register the currently active ImGui window, popup, combo dropdown, or modal
    /// as an interactive UI hit-test region (with comfortable touch padding).
    pub fn register_current_window(&mut self, ui: &imgui::Ui) {
        let pos = ui.window_pos();
        let size = ui.window_size();
        if size[0] > 0.0 && size[1] > 0.0 {
            self.hit_rects.push(
                UiRect::new(pos[0], pos[1], size[0], size[1]).expanded(DEFAULT_HIT_PADDING_PX),
            );
        }
    }

    /// Open a fullscreen background [`HudCanvas`] automatically clipped to `[0..width, 0..height]`.
    pub fn hud<'ui>(&self, ui: &'ui imgui::Ui) -> HudCanvas<'ui> {
        HudCanvas::new(ui, self.width, self.height)
    }

    /// Upload a new raw RGBA8 texture to OpenGL ES 3 synchronously and return its [`imgui::TextureId`].
    pub fn create_rgba_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        self.textures.create_rgba(width, height, rgba)
    }

    /// Update an existing RGBA8 GPU texture in place.
    pub fn update_rgba_texture(
        &mut self,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        self.textures.update_rgba(id, width, height, rgba)
    }

    /// Destroy a GPU texture created via [`Self::create_rgba_texture`].
    pub fn destroy_texture(&mut self, id: imgui::TextureId) -> bool {
        self.textures.destroy(id)
    }

    /// Number of currently allocated user GPU textures.
    pub fn texture_count(&self) -> usize {
        self.textures.count()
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
    force_apply_once: bool,
}

impl WindowLayoutState {
    /// Create a layout state pre-seeded with a saved `(pos, size)` (clamped automatically
    /// to screen bounds on the first rendered frame).
    pub fn with_initial(pos: [f32; 2], size: [f32; 2]) -> Self {
        Self {
            pos,
            size,
            is_collapsed: false,
            initialized: size[0] >= 200.0 && size[1] >= 120.0,
            force_apply_once: size[0] >= 200.0 && size[1] >= 120.0,
        }
    }

    /// Reset position/size back to responsive defaults on the next frame.
    pub fn reset(&mut self) {
        self.initialized = false;
        self.force_apply_once = true;
    }
}

/// Render a collapsible floating ImGui window (without a close `X` button) that:
/// - auto-clamps on screen rotation
/// - automatically registers its live [`UiRect`] into `ctx` (even when collapsed!)
pub fn collapsible_window<F>(
    _ui: &imgui::Ui,
    title: &str,
    layout: &mut WindowLayoutState,
    ctx: &mut FrameContext<'_>,
    body: F,
) -> UiRect
where
    F: FnOnce(&mut FrameContext<'_>),
{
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

    let cond = if ctx.rotated_this_frame || layout.force_apply_once {
        layout.force_apply_once = false;
        layout.size = [
            layout.size[0].clamp(300.0, max_w),
            layout.size[1].clamp(200.0, max_h),
        ];
        layout.pos = clamp_pos_to_screen(layout.pos, layout.size, sw, sh, EDGE_MARGIN_PX);
        imgui::sys::ImGuiCond_Always as imgui::sys::ImGuiCond
    } else {
        imgui::sys::ImGuiCond_Once as imgui::sys::ImGuiCond
    };

    /// RAII guard ensuring `igEnd()` always matches `igBegin()`, even if `body` unwinds.
    struct BeginWindowGuard;
    impl Drop for BeginWindowGuard {
        fn drop(&mut self) {
            unsafe {
                imgui::sys::igEnd();
            }
        }
    }

    // Avoid per-frame heap allocation for normal window titles (< 128 bytes, no interior NUL).
    let mut stack_title = [0u8; 128];
    let heap_title: Option<CString>;
    let title_ptr: *const c_char =
        if title.len() < stack_title.len() && !title.as_bytes().contains(&0) {
            stack_title[..title.len()].copy_from_slice(title.as_bytes());
            stack_title[title.len()] = 0;
            heap_title = None;
            stack_title.as_ptr() as *const c_char
        } else {
            let cs = CString::new(title).unwrap_or_else(|_| CString::new("Overlay").unwrap());
            let ptr = cs.as_ptr();
            heap_title = Some(cs);
            ptr
        };

    let rect = unsafe {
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

        let expanded = imgui::sys::igBegin(title_ptr, std::ptr::null_mut(), 0);
        let _end_guard = BeginWindowGuard;
        drop(heap_title);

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

        UiRect::new(win_pos.x, win_pos.y, win_size.x, win_size.y).expanded(DEFAULT_HIT_PADDING_PX)
    };

    ctx.register_hit_rect(rect);
    rect
}

/// Render an ImGui ComboBox whose dropdown popup automatically registers its
/// screen rectangle with `ctx`, ensuring dropdown items outside the parent window
/// receive touch input cleanly without bleed-through.
pub fn combo_box<F>(
    ui: &imgui::Ui,
    ctx: &mut FrameContext<'_>,
    label: &str,
    preview_value: &str,
    build_items: F,
) where
    F: FnOnce(&mut FrameContext<'_>),
{
    if let Some(_token) = ui.begin_combo(label, preview_value) {
        ctx.register_current_window(ui);
        build_items(ctx);
    }
}

/// Render an ImGui popup whose active screen rectangle automatically registers
/// with `ctx` for clean touch hit-testing.
pub fn popup<F>(ui: &imgui::Ui, ctx: &mut FrameContext<'_>, id: &str, build_body: F)
where
    F: FnOnce(&mut FrameContext<'_>),
{
    ui.popup(id, || {
        ctx.register_current_window(ui);
        build_body(ctx);
    });
}

/// Runner for a floating Android ImGui overlay.
pub struct OverlayApp;

impl OverlayApp {
    /// Initialize SurfaceFlinger, EGL/GLES3/ImGui, and touch input, then run the
    /// render loop until `ctx.running` is set to `false` or `SIGINT`/`SIGTERM` arrives.
    ///
    /// Windows drawn via [`collapsible_window`], [`combo_box`], [`popup`], or
    /// [`FrameContext::register_current_window`] automatically register their touch
    /// hit-test regions for `/dev/uinput` pass-through.
    pub fn run<F>(mut config: OverlayConfig, mut on_frame: F) -> Result<(), String>
    where
        F: FnMut(&imgui::Ui, &mut FrameContext<'_>),
    {
        signal::install_signal_handlers();
        crate::log_i!(
            "android-surface starting (surface={})...",
            config.surface_name
        );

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
        let mut applied_theme = config.theme;
        let mut applied_mirror = config.mirror_displays;

        let mut native_window = composer.create_surface(
            &config.surface_name,
            surface_size,
            surface_size,
            applied_hide,
            applied_secure,
        )?;
        if applied_mirror {
            composer.set_mirror_enabled(true);
        }

        let mut renderer =
            match Renderer::new_with_font(native_window, surface_size as f32, &config.font) {
                Ok(r) => r,
                Err(e) => {
                    composer.destroy_surface(native_window);
                    return Err(e);
                }
            };
        // Release any caller-supplied TTF buffers now that the GPU font atlas is built.
        config.font.cjk_fallback_ttf = None;
        if matches!(config.font.source, crate::FontSourceConfig::FromBytes(_)) {
            config.font.source = crate::FontSourceConfig::Builtin;
        }
        renderer.set_viewport(width, height);
        renderer.apply_theme(applied_theme);
        let active_font = renderer.active_font_name().to_string();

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

        let input_mode = input_mgr.mode();
        let touch_injector = input_mgr.injector();
        let mut running = true;
        let mut target_fps = config.target_fps.max(1);
        let mut idle_fps = config.idle_fps;
        let mut streamer_mode = applied_hide;
        let mut hide_from_record = applied_secure;
        let mut theme = applied_theme;
        let mut mirror_displays = applied_mirror;
        let mut last_hit_rect_count = 0usize;

        let mut idle_ctrl = IdleFpsController::new(config.idle_timeout);
        let mut last_ui_seq = input_mgr.ui_activity_seq();
        let mut frame_limiter = FrameLimiter::new(target_fps);
        let mut hit_rects_buf: Vec<UiRect> = Vec::with_capacity(8);

        while running && !signal::should_shutdown() {
            frame_limiter.begin_frame();
            let mut rotated_this_frame = false;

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
                    rotated_this_frame = true;
                    idle_ctrl.wake();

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
                        } else {
                            break;
                        }
                    }

                    renderer.set_viewport(width, height);
                }
            }

            // Live theme preset switching (zero layout rescaling).
            if theme != applied_theme {
                applied_theme = theme;
                renderer.apply_theme(applied_theme);
                idle_ctrl.wake();
            }

            // Live privacy flag toggles: try zero-flicker Transaction::setFlags first,
            // falling back to recreating the surface + swapping EGLSurface if unsupported.
            if streamer_mode != applied_hide || hide_from_record != applied_secure {
                applied_hide = streamer_mode;
                applied_secure = hide_from_record;
                idle_ctrl.wake();
                if let Err(_err) =
                    composer.set_surface_flags(native_window, applied_hide, applied_secure)
                {
                    crate::log_d!(
                        "Live set_surface_flags unavailable ({}), falling back to EGLSurface swap",
                        _err
                    );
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
            }

            // Live secondary/virtual display mirroring (throttled to 1s internally).
            if mirror_displays != applied_mirror {
                applied_mirror = mirror_displays;
                composer.set_mirror_enabled(applied_mirror);
            }
            if applied_mirror {
                composer.process_mirror_displays(native_window);
            }

            renderer.with_imgui_io(|io| {
                input_mgr.update_imgui(io);
            });

            // Detect UI touch activity to wake immediately from Smart Idle FPS.
            let cur_ui_seq = input_mgr.ui_activity_seq();
            if cur_ui_seq != last_ui_seq || input_mgr.is_ui_touch_active() {
                last_ui_seq = cur_ui_seq;
                idle_ctrl.wake();
            }

            let effective_fps = idle_ctrl.effective_fps(target_fps, idle_fps, false);
            let is_idle = idle_ctrl.is_idle();

            hit_rects_buf.clear();
            let keep_awake = renderer.render_frame(|ui, tex_ops| {
                let mut ctx = FrameContext {
                    width,
                    height,
                    orientation,
                    surface_size,
                    rotated_this_frame,
                    input_mode,
                    active_font: &active_font,
                    effective_fps,
                    is_idle,
                    last_hit_rect_count,
                    running,
                    target_fps,
                    idle_fps,
                    streamer_mode,
                    hide_from_record,
                    theme,
                    mirror_displays,
                    keep_awake_requested: false,
                    hit_rects: &mut hit_rects_buf,
                    textures: tex_ops,
                    injector: &touch_injector,
                };

                on_frame(ui, &mut ctx);

                running = ctx.running;
                target_fps = ctx.target_fps.max(1);
                idle_fps = ctx.idle_fps;
                streamer_mode = ctx.streamer_mode;
                hide_from_record = ctx.hide_from_record;
                theme = ctx.theme;
                mirror_displays = ctx.mirror_displays;

                ctx.keep_awake_requested
            });

            last_hit_rect_count = hit_rects_buf.len();
            input_mgr.set_overlay_state(
                ScreenViewport {
                    orientation,
                    width,
                    height,
                },
                &hit_rects_buf,
            );

            // Apply final FPS cap (honoring `ctx.keep_awake()` on the very same frame).
            let final_fps = idle_ctrl.effective_fps(target_fps, idle_fps, keep_awake);
            frame_limiter.set_target_fps(final_fps);
            frame_limiter.end_frame();
        }

        // Ordered graceful shutdown: input -> user GL textures + GL/EGL -> SurfaceFlinger.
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
    old_window: NativeWindowHandle,
    surface_name: &str,
    surface_size: i32,
    hide: bool,
    secure: bool,
) -> Option<NativeWindowHandle> {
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
        let clamped = clamp_pos_to_screen([1800.0, 200.0], [400.0, 300.0], 1080.0, 2400.0, 8.0);
        assert_eq!(clamped, [672.0, 200.0]);

        let clamped_neg = clamp_pos_to_screen([-50.0, -20.0], [200.0, 100.0], 1080.0, 2400.0, 8.0);
        assert_eq!(clamped_neg, [8.0, 8.0]);
    }
}
