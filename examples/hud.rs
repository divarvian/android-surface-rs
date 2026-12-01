//! Fullscreen HUD + custom RGBA8 texture + `keep_awake()` example.

use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};

fn main() -> Result<(), String> {
    let mut layout = WindowLayoutState::default();
    let mut show_box = true;
    let mut show_crosshair = true;
    let mut animate = true;
    let mut phase: f32 = 0.0;

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        if animate {
            // Keep full target_fps while HUD animation is running
            ctx.keep_awake();
            phase = (phase + ui.io().delta_time * 2.0) % std::f32::consts::TAU;
        }

        let hud = ctx.hud(ui);
        hud.fps_badge(ui, [24.0, 56.0], ui.io().framerate, ctx.is_idle);

        if show_crosshair {
            hud.crosshair(hud.center(), 16.0, 5.0, [0.30, 0.95, 0.65, 0.95], 2.0);
        }

        if show_box {
            let [cx, cy] = hud.center();
            let offset_x = phase.sin() * 80.0;
            let min = [cx + offset_x - 60.0, cy - 90.0];
            let max = [cx + offset_x + 60.0, cy + 90.0];
            hud.corner_box(min, max, [0.55, 0.35, 0.95, 0.95], 3.0, 0.25);
            hud.text_outlined(
                [min[0], min[1] - 28.0],
                "HUD Sample",
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, 0.85],
            );
        }

        let rect = collapsible_window(ui, "HUD Demo", &mut layout, ctx, |ctx| {
            ui.checkbox("Corner Box", &mut show_box);
            ui.checkbox("Crosshair", &mut show_crosshair);
            ui.checkbox("Animate (keep_awake)", &mut animate);
            if ui.button("Exit") {
                ctx.running = false;
            }
        });
        vec![rect]
    })
}
