//! Multi-window + ComboBox auto hit-test + live ThemePreset switching example.

use android_surface::{
    collapsible_window, combo_box, OverlayApp, OverlayConfig, ThemePreset, WindowLayoutState,
};

fn main() -> Result<(), String> {
    let mut main_layout = WindowLayoutState::with_initial([40.0, 120.0], [420.0, 320.0]);
    let mut stats_layout = WindowLayoutState::with_initial([40.0, 480.0], [360.0, 220.0]);
    let mut show_stats = true;

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        collapsible_window(ui, "Control Panel", &mut main_layout, ctx, |ctx| {
            let current = ctx.theme;
            combo_box(ui, ctx, "Theme", current.display_name(), |ctx| {
                for &preset in ThemePreset::ALL {
                    if ui
                        .selectable_config(preset.display_name())
                        .selected(preset == ctx.theme)
                        .build()
                    {
                        ctx.theme = preset;
                    }
                }
            });
            ui.checkbox("Show Telemetry Window", &mut show_stats);
            if ui.button("Exit") {
                ctx.running = false;
            }
        });

        if show_stats {
            collapsible_window(ui, "Telemetry", &mut stats_layout, ctx, |ctx| {
                ui.text(format!("FPS: {:.1}", ui.io().framerate));
                ui.text(format!("Hit Rects: {}", ctx.last_hit_rect_count));
                ui.text(format!("Screen: {}x{}", ctx.width, ctx.height));
            });
        }
    })
}
