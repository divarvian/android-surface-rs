//! Standalone demo binary for `android-surface`.
//!
//! Demonstrates a collapsible floating Dear ImGui overlay with:
//! - Zero-lag square surface rotation
//! - Live FPS slider, `FLAG_SECURE`, and Streamer Mode privacy toggles
//! - Live touch input diagnostics

use android_surface::{
    collapsible_window, imgui, FrameContext, OverlayApp, OverlayConfig, WindowLayoutState,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    println!("[INFO] android-surface v{} starting...", APP_VERSION);
    println!("[INFO] Drag title bar or collapse the window; press Ctrl+C to stop.");

    let mut layout = WindowLayoutState::default();
    let mut last_rect_count = 1usize;

    let result = OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        let title = format!("Android Surface | v{}", APP_VERSION);
        let rect = collapsible_window(ui, &title, &mut layout, ctx, |ctx| {
            render_demo_body(ui, ctx, last_rect_count);
        });
        let rects = vec![rect];
        last_rect_count = rects.len();
        rects
    });

    if let Err(e) = result {
        eprintln!("[ERROR] {}", e);
        std::process::exit(1);
    }
    println!("[INFO] Goodbye!");
}

fn render_demo_body(ui: &imgui::Ui, ctx: &mut FrameContext, ui_rect_count: usize) {
    ui.text(format!(
        "FPS: {:.1}  |  {}x{} ({}, {}°)",
        ui.io().framerate,
        ctx.width,
        ctx.height,
        if ctx.is_landscape() {
            "Landscape"
        } else {
            "Portrait"
        },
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
            ui.text_colored([0.55, 0.35, 0.95, 1.0], "android-surface-rs");
            ui.text(format!("Version: v{}", APP_VERSION));
            ui.spacing();
            ui.text_wrapped("Zero-lag Android floating Dear ImGui overlay engine in Rust:");
            ui.text_wrapped("• Window: SurfaceFlinger square M×M (0ms rotate)");
            ui.text_wrapped("• Render: EGL 1.4 + OpenGL ES 3 + glow");
            ui.text_wrapped("• Input: /dev/uinput multi-touch pass-through");
            ui.text_wrapped("• UI: Dear ImGui via imgui-rs");
            ui.spacing();
            ui.text_disabled("github.com/divarvian/android-surface-rs");
        }

        // ── Debug Tab ───────────────────────────────────────────────
        if let Some(_tab) = ui.tab_item("Debug") {
            ui.spacing();
            ui.text(format!("Input Mode: {}", ctx.input_mode.as_str()));
            ui.text(format!(
                "Surface: {}x{} (square)",
                ctx.surface_size, ctx.surface_size
            ));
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
            ui.text(format!("UI Hit Rects: {}", ui_rect_count));

            ui.spacing();
            ui.separator();
            if ui.button("Exit Overlay") {
                ctx.running = false;
            }
        }
    }
}
