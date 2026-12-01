//! Standalone demo binary for `android-surface` v0.3.0.
//!
//! Demonstrates:
//! - Crisp Android system TTF font (`/system/fonts/Roboto-Regular.ttf`)
//! - Zero-lag square surface rotation + collapsible window
//! - Smart Idle FPS power saving (15 FPS idle → instant wake on touch / HUD)
//! - Fullscreen `HudCanvas` (FPS badge + optional crosshair)
//! - Synchronous GPU RGBA8 texture creation (`ctx.create_rgba_texture`)

use android_surface::{
    collapsible_window, imgui, FrameContext, OverlayApp, OverlayConfig, WindowLayoutState,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

struct DemoState {
    power_saving: bool,
    show_fps_hud: bool,
    show_crosshair: bool,
    badge_tex: Option<imgui::TextureId>,
    last_rect_count: usize,
}

impl Default for DemoState {
    fn default() -> Self {
        Self {
            power_saving: true,
            show_fps_hud: false,
            show_crosshair: false,
            badge_tex: None,
            last_rect_count: 1,
        }
    }
}

fn main() {
    println!("[INFO] android-surface v{} starting...", APP_VERSION);
    println!("[INFO] Drag title bar or collapse the window; press Ctrl+C to stop.");

    let mut layout = WindowLayoutState::default();
    let mut demo = DemoState::default();

    let result = OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        // Lazily create a 64x64 procedural gradient badge texture on frame 1
        if demo.badge_tex.is_none() {
            let pixels = generate_badge_rgba(64, 64);
            if let Ok(id) = ctx.create_rgba_texture(64, 64, &pixels) {
                demo.badge_tex = Some(id);
            }
        }

        // Apply power-saving toggle
        ctx.idle_fps = if demo.power_saving { Some(15) } else { None };

        // Optional fullscreen background HUD layer
        if demo.show_fps_hud || demo.show_crosshair {
            let hud = ctx.hud(ui);
            if demo.show_fps_hud {
                hud.fps_badge(ui, [24.0, 56.0], ui.io().framerate, ctx.is_idle);
            }
            if demo.show_crosshair {
                hud.crosshair(hud.center(), 14.0, 5.0, [0.55, 0.35, 0.95, 0.95], 2.5);
            }
        }

        let title = format!("Android Surface | v{}", APP_VERSION);
        let rect = collapsible_window(ui, &title, &mut layout, ctx, |ctx| {
            render_demo_body(ui, ctx, &mut demo);
        });
        let rects = vec![rect];
        demo.last_rect_count = rects.len();
        rects
    });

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
            ui.text("Performance");
            let mut fps = ctx.target_fps as i32;
            if ui.slider_config("Target FPS", 15, 120).build(&mut fps) {
                ctx.target_fps = fps.max(1) as u32;
            }
            ui.checkbox("Smart Idle FPS (15 FPS when untouched)", &mut demo.power_saving);

            ui.spacing();
            ui.separator();
            ui.text("HUD Layer");
            ui.checkbox("Show FPS Badge HUD", &mut demo.show_fps_hud);
            ui.checkbox("Show Center Crosshair", &mut demo.show_crosshair);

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
        }

        // ── About Tab ───────────────────────────────────────────────
        if let Some(_tab) = ui.tab_item("About") {
            ui.spacing();
            if let Some(tex_id) = demo.badge_tex {
                imgui::Image::new(tex_id, [56.0, 56.0]).build(ui);
                ui.same_line();
            }
            ui.group(|| {
                ui.text_colored([0.55, 0.35, 0.95, 1.0], "android-surface-rs");
                ui.text(format!("Version: v{}", APP_VERSION));
                ui.text_disabled("github.com/divarvian/android-surface-rs");
            });

            ui.spacing();
            ui.separator();
            ui.text_wrapped("Zero-lag Android floating Dear ImGui overlay engine in Rust:");
            ui.text_wrapped("• Window: SurfaceFlinger square M×M (0ms rotate)");
            ui.text_wrapped("• Render: EGL 1.4 + OpenGL ES 3 + glow + RGBA8 textures");
            ui.text_wrapped("• Input: /dev/uinput multi-touch pass-through");
            ui.text_wrapped("• Power: Smart Idle FPS + system TTF font");
        }

        // ── Debug Tab ───────────────────────────────────────────────
        if let Some(_tab) = ui.tab_item("Debug") {
            ui.spacing();
            ui.text(format!("Font: {}", ctx.active_font));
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
            let mouse_pos = ui.io().mouse_pos;
            if mouse_pos[0] > -1e10 {
                ui.text(format!("Pointer: ({:.0}, {:.0})", mouse_pos[0], mouse_pos[1]));
            } else {
                ui.text("Pointer: (parked)");
            }
            ui.text(format!(
                "Pointer Down: {}",
                ui.io()[imgui::MouseButton::Left]
            ));
            ui.text(format!("UI Hit Rects: {}", demo.last_rect_count));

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
                // Violet -> cyan gradient
                let r = (140.0 * (1.0 - t) + 50.0 * t) as u8;
                let g = (90.0 * (1.0 - t) + 210.0 * t) as u8;
                let b = (242.0 * (1.0 - t) + 255.0 * t) as u8;
                // Draw a small crisp white inner ring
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
