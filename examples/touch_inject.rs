//! Non-blocking `/dev/uinput` touch injection example (`tap`, `swipe`, `touch_down/move/up`).

use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};

fn main() -> Result<(), String> {
    let mut layout = WindowLayoutState::default();
    let mut last_action = String::from("None");

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        collapsible_window(ui, "Touch Injection Demo", &mut layout, ctx, |ctx| {
            let injector = ctx.touch_injector().clone();
            ui.text(format!(
                "Injector Available: {}",
                if injector.is_available() {
                    "YES (/dev/uinput)"
                } else {
                    "NO (passive)"
                }
            ));
            ui.text(format!("Last Action: {}", last_action));
            ui.separator();

            let cx = ctx.width as f32 * 0.5;
            let cy = ctx.height as f32 * 0.75;

            if ui.button("Tap Bottom Center") && injector.tap(cx, cy, 40) {
                last_action = format!("tap({:.0}, {:.0})", cx, cy);
            }
            if ui.button("Swipe Left -> Right") {
                let x1 = ctx.width as f32 * 0.25;
                let x2 = ctx.width as f32 * 0.75;
                if injector.swipe(x1, cy, x2, cy, 220) {
                    last_action = format!("swipe({:.0} -> {:.0}, y={:.0})", x1, x2, cy);
                }
            }
            if ui.button("Release All Injected Fingers") {
                injector.release_all();
                last_action = String::from("release_all()");
            }

            ui.separator();
            if ui.button("Exit") {
                ctx.running = false;
            }
        });
    })
}
