//! Standalone demo binary for `android-surface` v0.4.0.
//!
//! Demonstrates:
//! - Zero-dependency `ConfigStore` auto-loading & auto-saving (`/data/local/tmp/android-surface.conf`)
//! - Live Theme Preset switching via `combo_box()` (auto popup hit-test)
//! - Crisp Android system TTF font (`/system/fonts/Roboto-Regular.ttf`)
//! - Zero-lag square surface rotation + Smart Idle FPS + Fullscreen `HudCanvas`
//! - Synchronous GPU RGBA8 texture creation + open-source credits

use android_surface::{
    collapsible_window, combo_box, imgui, ConfigStore, FrameContext, OverlayApp, OverlayConfig,
    ThemePreset, WindowLayoutState,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_CONFIG_PATH: &str = "/data/local/tmp/android-surface.conf";

struct DemoState {
    power_saving: bool,
    show_fps_hud: bool,
    show_crosshair: bool,
    badge_tex: Option<imgui::TextureId>,
    dirty: bool,
    reset_requested: bool,
}

impl DemoState {
    fn from_config(cfg: &ConfigStore) -> Self {
        Self {
            power_saving: cfg.get_bool("power_saving", true),
            show_fps_hud: cfg.get_bool("show_fps_hud", false),
            show_crosshair: cfg.get_bool("show_crosshair", false),
            badge_tex: None,
            dirty: false,
            reset_requested: false,
        }
    }

    fn save_to_disk(
        &self,
        path: &str,
        layout: &WindowLayoutState,
        target_fps: u32,
        hide_from_record: bool,
        streamer_mode: bool,
        theme: ThemePreset,
    ) {
        let mut cfg = ConfigStore::new();
        cfg.set_u32("target_fps", target_fps);
        cfg.set_bool("power_saving", self.power_saving);
        cfg.set_bool("show_fps_hud", self.show_fps_hud);
        cfg.set_bool("show_crosshair", self.show_crosshair);
        cfg.set_bool("hide_from_record", hide_from_record);
        cfg.set_bool("streamer_mode", streamer_mode);
        cfg.set_str("theme", theme.config_key());
        if layout.size[0] >= 200.0 && layout.size[1] >= 120.0 {
            cfg.set_f32("win_x", layout.pos[0]);
            cfg.set_f32("win_y", layout.pos[1]);
            cfg.set_f32("win_w", layout.size[0]);
            cfg.set_f32("win_h", layout.size[1]);
        }
        if let Err(e) = cfg.save(path) {
            android_surface::log_w!("Failed to save config {}: {}", path, e);
        }
    }
}

fn main() {
    println!("[INFO] android-surface v{} starting...", APP_VERSION);
    println!("[INFO] Config: {}", DEFAULT_CONFIG_PATH);
    println!("[INFO] Drag title bar or collapse the window; press Ctrl+C to stop.");

    let loaded = ConfigStore::load_or_default(DEFAULT_CONFIG_PATH);
    let mut demo = DemoState::from_config(&loaded);

    let saved_theme = loaded
        .get_str("theme")
        .and_then(ThemePreset::from_config_key)
        .unwrap_or_default();

    let overlay_cfg = OverlayConfig {
        target_fps: loaded.get_u32("target_fps", 60).clamp(15, 120),
        idle_fps: if demo.power_saving { Some(15) } else { None },
        hide_from_record: loaded.get_bool("hide_from_record", false),
        streamer_mode: loaded.get_bool("streamer_mode", true),
        theme: saved_theme,
        ..OverlayConfig::default()
    };

    let mut layout = WindowLayoutState::with_initial(
        [loaded.get_f32("win_x", 0.0), loaded.get_f32("win_y", 0.0)],
        [loaded.get_f32("win_w", 0.0), loaded.get_f32("win_h", 0.0)],
    );

    let mut last_saved_fps = overlay_cfg.target_fps;
    let mut last_saved_hide = overlay_cfg.hide_from_record;
    let mut last_saved_streamer = overlay_cfg.streamer_mode;
    let mut last_saved_theme = overlay_cfg.theme;

    let result = OverlayApp::run(overlay_cfg, |ui, ctx| {
        if demo.badge_tex.is_none() {
            let pixels = generate_badge_rgba(64, 64);
            if let Ok(id) = ctx.create_rgba_texture(64, 64, &pixels) {
                demo.badge_tex = Some(id);
            }
        }

        if demo.reset_requested {
            demo.reset_requested = false;
            demo.power_saving = true;
            demo.show_fps_hud = false;
            demo.show_crosshair = false;
            ctx.target_fps = 60;
            ctx.hide_from_record = false;
            ctx.streamer_mode = true;
            ctx.theme = ThemePreset::DarkViolet;
            layout.reset();
            demo.dirty = true;
        }

        ctx.idle_fps = if demo.power_saving { Some(15) } else { None };

        if demo.show_fps_hud || demo.show_crosshair {
            let hud = ctx.hud(ui);
            if demo.show_fps_hud {
                hud.fps_badge(ui, [24.0, 56.0], ui.io().framerate, ctx.is_idle);
            }
            if demo.show_crosshair {
                let accent = ctx.theme.palette().accent;
                hud.crosshair(hud.center(), 14.0, 5.0, accent, 2.5);
            }
        }

        let title = format!("Android Surface | v{}", APP_VERSION);
        collapsible_window(ui, &title, &mut layout, ctx, |ctx| {
            render_demo_body(ui, ctx, &mut demo);
        });

        // Auto-save whenever any setting changes
        if demo.dirty
            || ctx.target_fps != last_saved_fps
            || ctx.hide_from_record != last_saved_hide
            || ctx.streamer_mode != last_saved_streamer
            || ctx.theme != last_saved_theme
        {
            demo.dirty = false;
            last_saved_fps = ctx.target_fps;
            last_saved_hide = ctx.hide_from_record;
            last_saved_streamer = ctx.streamer_mode;
            last_saved_theme = ctx.theme;
            demo.save_to_disk(
                DEFAULT_CONFIG_PATH,
                &layout,
                last_saved_fps,
                last_saved_hide,
                last_saved_streamer,
                last_saved_theme,
            );
        }
    });

    // Save final window geometry on clean exit
    demo.save_to_disk(
        DEFAULT_CONFIG_PATH,
        &layout,
        last_saved_fps,
        last_saved_hide,
        last_saved_streamer,
        last_saved_theme,
    );

    if let Err(e) = result {
        eprintln!("[ERROR] {}", e);
        std::process::exit(1);
    }
    println!("[INFO] Goodbye!");
}

fn render_demo_body(ui: &imgui::Ui, ctx: &mut FrameContext<'_>, demo: &mut DemoState) {
    ui.text(format!(
        "FPS: {:.1} ({})  |  {}x{} ({}°)",
        ui.io().framerate,
        if ctx.is_idle { "IDLE" } else { "ACTIVE" },
        ctx.width,
        ctx.height,
        ctx.orientation * 90
    ));
    ui.separator();

    if let Some(_tab_bar) = ui.tab_bar("MainTabs") {
        // ── Settings Tab ────────────────────────────────────────────
        if let Some(_tab) = ui.tab_item("Settings") {
            ui.spacing();
            ui.text("Appearance");
            let current_theme = ctx.theme;
            combo_box(ui, ctx, "Theme", current_theme.display_name(), |ctx| {
                for &preset in ThemePreset::ALL {
                    let selected = preset == ctx.theme;
                    if ui
                        .selectable_config(preset.display_name())
                        .selected(selected)
                        .build()
                    {
                        ctx.theme = preset;
                    }
                }
            });

            ui.spacing();
            ui.separator();
            ui.text("Performance");
            let mut fps = ctx.target_fps as i32;
            if ui.slider_config("Target FPS", 15, 120).build(&mut fps) {
                ctx.target_fps = fps.max(1) as u32;
            }
            if ui.checkbox(
                "Smart Idle FPS (15 FPS when untouched)",
                &mut demo.power_saving,
            ) {
                demo.dirty = true;
            }

            ui.spacing();
            ui.separator();
            ui.text("HUD Layer");
            if ui.checkbox("Show FPS Badge HUD", &mut demo.show_fps_hud) {
                demo.dirty = true;
            }
            if ui.checkbox("Show Center Crosshair", &mut demo.show_crosshair) {
                demo.dirty = true;
            }

            ui.spacing();
            ui.separator();
            ui.text("Display & Privacy");
            ui.checkbox("Hide from Recording", &mut ctx.hide_from_record);
            if ui.is_item_hovered() {
                ui.tooltip_text("FLAG_SECURE — black screen in recordings");
            }
            ui.checkbox("Streamer Mode", &mut ctx.streamer_mode);
            if ui.is_item_hovered() {
                ui.tooltip_text("Hide overlay surface from capture layers");
            }

            ui.spacing();
            ui.separator();
            if ui.button("Reset Defaults") {
                demo.reset_requested = true;
            }
        }

        // ── About & Credits Tab ─────────────────────────────────────
        if let Some(_tab) = ui.tab_item("About") {
            ui.spacing();
            if let Some(tex_id) = demo.badge_tex {
                imgui::Image::new(tex_id, [56.0, 56.0]).build(ui);
                ui.same_line();
            }
            ui.group(|| {
                let accent = ctx.theme.palette().accent;
                ui.text_colored(accent, "android-surface-rs");
                ui.text(format!("Version: v{}", APP_VERSION));
                ui.text_disabled("github.com/divarvian/android-surface-rs");
            });

            ui.spacing();
            ui.separator();
            ui.text("Open-Source Credits");
            ui.text_wrapped("• Dear ImGui (Omar Cornut) — MIT");
            ui.text_wrapped("• imgui-rs & imgui-glow-renderer — MIT / Apache-2.0");
            ui.text_wrapped("• glow & khronos-egl — MIT / Apache-2.0");
            ui.text_wrapped("• libloading & libc — ISC / MIT / Apache-2.0");
            ui.text_wrapped("• Android SurfaceFlinger & Linux uinput/evdev");
        }

        // ── Debug Tab ───────────────────────────────────────────────
        if let Some(_tab) = ui.tab_item("Debug") {
            ui.spacing();
            ui.text(format!("Font: {}", ctx.active_font));
            ui.text(format!("Theme: {}", ctx.theme.display_name()));
            ui.text(format!(
                "Power: cap={} FPS ({})",
                ctx.effective_fps,
                if ctx.is_idle { "idle" } else { "active" }
            ));
            ui.text(format!("Input Mode: {}", ctx.input_mode.as_str()));
            ui.text(format!(
                "Surface: {}x{} (square)",
                ctx.surface_size, ctx.surface_size
            ));
            ui.text(format!("User Textures: {}", ctx.texture_count()));
            ui.text(format!("UI Hit Rects: {}", ctx.last_hit_rect_count));
            let mouse_pos = ui.io().mouse_pos;
            if mouse_pos[0] > -1e10 {
                ui.text(format!(
                    "Pointer: ({:.0}, {:.0})",
                    mouse_pos[0], mouse_pos[1]
                ));
            } else {
                ui.text("Pointer: (parked)");
            }
            ui.text(format!(
                "Pointer Down: {}",
                ui.io()[imgui::MouseButton::Left]
            ));

            ui.spacing();
            ui.separator();
            if ui.button("Exit Overlay") {
                ctx.running = false;
            }
        }
    }
}

/// Generate a crisp 64×64 rounded violet/cyan RGBA8 badge procedurally (zero assets).
fn generate_badge_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let max_r = (w.min(h) as f32) * 0.46;

    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * w + x) * 4) as usize;

            if dist <= max_r {
                let t = (x as f32 / w as f32 + y as f32 / h as f32) * 0.5;
                let edge_alpha = ((max_r - dist).clamp(0.0, 1.5) / 1.5 * 255.0) as u8;
                let r = (140.0 * (1.0 - t) + 50.0 * t) as u8;
                let g = (90.0 * (1.0 - t) + 210.0 * t) as u8;
                let b = (242.0 * (1.0 - t) + 255.0 * t) as u8;
                let ring = (dist - max_r * 0.55).abs() < 2.2;
                if ring {
                    buf[idx] = 250;
                    buf[idx + 1] = 250;
                    buf[idx + 2] = 255;
                    buf[idx + 3] = edge_alpha;
                } else {
                    buf[idx] = r;
                    buf[idx + 1] = g;
                    buf[idx + 2] = b;
                    buf[idx + 3] = edge_alpha;
                }
            }
        }
    }
    buf
}
