//! Minimal example showing how to embed `android-surface` as a Rust library.

use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};

fn main() -> Result<(), String> {
    let mut layout = WindowLayoutState::default();
    let mut counter: u32 = 0;

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        let rect = collapsible_window(ui, "Minimal Overlay", &mut layout, ctx, |ctx| {
            ui.text(format!(
                "Display: {}x{} ({}°)",
                ctx.width,
                ctx.height,
                ctx.orientation * 90
            ));
            if ui.button(format!("Clicks: {}", counter)) {
                counter += 1;
            }
            ui.same_line();
            if ui.button("Exit") {
                ctx.running = false;
            }
        });
        vec![rect]
    })
}
