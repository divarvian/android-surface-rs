//! Built-in dark UI theme presets and live color application for Dear ImGui.
//!
//! Layout sizes are applied once at renderer creation (`apply_layout`) while color
//! palettes (`apply_colors`) can be swapped live at runtime without double-scaling.

/// Built-in color theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    #[default]
    DarkViolet,
    CyberCyan,
    NordDark,
    CrimsonDark,
}

impl ThemePreset {
    pub const ALL: &'static [ThemePreset] = &[
        ThemePreset::DarkViolet,
        ThemePreset::CyberCyan,
        ThemePreset::NordDark,
        ThemePreset::CrimsonDark,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            ThemePreset::DarkViolet => "Dark Violet",
            ThemePreset::CyberCyan => "Cyber Cyan",
            ThemePreset::NordDark => "Nord Dark",
            ThemePreset::CrimsonDark => "Crimson Dark",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            ThemePreset::DarkViolet => "dark_violet",
            ThemePreset::CyberCyan => "cyber_cyan",
            ThemePreset::NordDark => "nord_dark",
            ThemePreset::CrimsonDark => "crimson_dark",
        }
    }

    pub fn from_config_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "dark_violet" | "dark violet" | "violet" => Some(ThemePreset::DarkViolet),
            "cyber_cyan" | "cyber cyan" | "cyan" => Some(ThemePreset::CyberCyan),
            "nord_dark" | "nord dark" | "nord" => Some(ThemePreset::NordDark),
            "crimson_dark" | "crimson dark" | "crimson" => Some(ThemePreset::CrimsonDark),
            _ => None,
        }
    }

    pub fn palette(self) -> ThemePalette {
        match self {
            ThemePreset::DarkViolet => ThemePalette {
                bg: [0.08, 0.08, 0.10, 0.95],
                popup_bg: [0.11, 0.11, 0.14, 0.96],
                frame: [0.14, 0.14, 0.18, 1.00],
                frame_hover: [0.20, 0.20, 0.26, 1.00],
                border: [0.26, 0.25, 0.34, 0.55],
                accent: [0.55, 0.35, 0.95, 1.00],
                accent_hover: [0.65, 0.45, 1.00, 1.00],
                accent_active: [0.45, 0.25, 0.85, 1.00],
                text: [0.95, 0.95, 0.97, 1.00],
                text_disabled: [0.52, 0.52, 0.58, 1.00],
            },
            ThemePreset::CyberCyan => ThemePalette {
                bg: [0.05, 0.08, 0.11, 0.95],
                popup_bg: [0.07, 0.11, 0.15, 0.96],
                frame: [0.10, 0.15, 0.20, 1.00],
                frame_hover: [0.14, 0.21, 0.28, 1.00],
                border: [0.16, 0.40, 0.52, 0.55],
                accent: [0.10, 0.78, 0.92, 1.00],
                accent_hover: [0.24, 0.88, 1.00, 1.00],
                accent_active: [0.06, 0.62, 0.76, 1.00],
                text: [0.93, 0.98, 1.00, 1.00],
                text_disabled: [0.48, 0.58, 0.64, 1.00],
            },
            ThemePreset::NordDark => ThemePalette {
                bg: [0.11, 0.13, 0.17, 0.95],
                popup_bg: [0.14, 0.16, 0.21, 0.96],
                frame: [0.18, 0.21, 0.26, 1.00],
                frame_hover: [0.24, 0.28, 0.35, 1.00],
                border: [0.30, 0.35, 0.43, 0.55],
                accent: [0.53, 0.75, 0.82, 1.00],
                accent_hover: [0.60, 0.82, 0.89, 1.00],
                accent_active: [0.42, 0.63, 0.71, 1.00],
                text: [0.92, 0.94, 0.96, 1.00],
                text_disabled: [0.55, 0.60, 0.68, 1.00],
            },
            ThemePreset::CrimsonDark => ThemePalette {
                bg: [0.10, 0.07, 0.08, 0.95],
                popup_bg: [0.13, 0.09, 0.10, 0.96],
                frame: [0.18, 0.12, 0.14, 1.00],
                frame_hover: [0.25, 0.17, 0.19, 1.00],
                border: [0.42, 0.20, 0.24, 0.55],
                accent: [0.88, 0.24, 0.34, 1.00],
                accent_hover: [0.96, 0.34, 0.44, 1.00],
                accent_active: [0.72, 0.16, 0.25, 1.00],
                text: [0.97, 0.94, 0.95, 1.00],
                text_disabled: [0.58, 0.50, 0.52, 1.00],
            },
        }
    }
}

/// Customizable RGBA palette for ImGui styling.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub bg: [f32; 4],
    pub popup_bg: [f32; 4],
    pub frame: [f32; 4],
    pub frame_hover: [f32; 4],
    pub border: [f32; 4],
    pub accent: [f32; 4],
    pub accent_hover: [f32; 4],
    pub accent_active: [f32; 4],
    pub text: [f32; 4],
    pub text_disabled: [f32; 4],
}

/// Apply responsive layout geometry & touch padding (call ONCE at initialization).
pub fn apply_layout(style: &mut imgui::Style, scale_factor: f32) {
    style.scale_all_sizes(scale_factor);

    style.window_rounding = 12.0 * scale_factor;
    style.frame_rounding = 6.0 * scale_factor;
    style.popup_rounding = 8.0 * scale_factor;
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
}

/// Apply a color palette to `imgui::Style` (safe to call live at any frame).
pub fn apply_colors(style: &mut imgui::Style, p: &ThemePalette) {
    style[imgui::StyleColor::Text] = p.text;
    style[imgui::StyleColor::TextDisabled] = p.text_disabled;
    style[imgui::StyleColor::WindowBg] = p.bg;
    style[imgui::StyleColor::ChildBg] = [0.00, 0.00, 0.00, 0.00];
    style[imgui::StyleColor::PopupBg] = p.popup_bg;
    style[imgui::StyleColor::Border] = p.border;
    style[imgui::StyleColor::BorderShadow] = [0.00, 0.00, 0.00, 0.00];
    style[imgui::StyleColor::FrameBg] = p.frame;
    style[imgui::StyleColor::FrameBgHovered] = p.frame_hover;
    style[imgui::StyleColor::FrameBgActive] = p.frame_hover;
    style[imgui::StyleColor::TitleBg] = p.bg;
    style[imgui::StyleColor::TitleBgActive] = p.bg;
    style[imgui::StyleColor::TitleBgCollapsed] = p.bg;
    style[imgui::StyleColor::MenuBarBg] = p.popup_bg;
    style[imgui::StyleColor::ScrollbarBg] = [0.02, 0.02, 0.02, 0.00];
    style[imgui::StyleColor::ScrollbarGrab] = [0.30, 0.30, 0.35, 1.00];
    style[imgui::StyleColor::ScrollbarGrabHovered] = [0.40, 0.40, 0.45, 1.00];
    style[imgui::StyleColor::ScrollbarGrabActive] = [0.50, 0.50, 0.55, 1.00];
    style[imgui::StyleColor::CheckMark] = p.accent;
    style[imgui::StyleColor::SliderGrab] = p.accent;
    style[imgui::StyleColor::SliderGrabActive] = p.accent_active;
    style[imgui::StyleColor::Button] = p.frame;
    style[imgui::StyleColor::ButtonHovered] = p.frame_hover;
    style[imgui::StyleColor::ButtonActive] = p.accent_active;
    style[imgui::StyleColor::Header] = p.frame;
    style[imgui::StyleColor::HeaderHovered] = p.frame_hover;
    style[imgui::StyleColor::HeaderActive] = p.accent_active;
    style[imgui::StyleColor::Separator] = p.border;
    style[imgui::StyleColor::SeparatorHovered] = p.accent_hover;
    style[imgui::StyleColor::SeparatorActive] = p.accent_active;
    style[imgui::StyleColor::ResizeGrip] = [p.accent[0], p.accent[1], p.accent[2], 0.25];
    style[imgui::StyleColor::ResizeGripHovered] = [p.accent[0], p.accent[1], p.accent[2], 0.67];
    style[imgui::StyleColor::ResizeGripActive] = [p.accent[0], p.accent[1], p.accent[2], 0.95];

    style[imgui::StyleColor::Tab] = [p.bg[0] + 0.03, p.bg[1] + 0.03, p.bg[2] + 0.04, 1.0];
    style[imgui::StyleColor::TabHovered] = p.frame_hover;
    style[imgui::StyleColor::TabActive] = p.accent;
    style[imgui::StyleColor::TabUnfocused] = p.bg;
    style[imgui::StyleColor::TabUnfocusedActive] =
        [p.accent[0] * 0.5, p.accent[1] * 0.5, p.accent[2] * 0.5, 1.0];

    style[imgui::StyleColor::PlotLines] = p.accent;
    style[imgui::StyleColor::PlotLinesHovered] = p.accent_hover;
    style[imgui::StyleColor::PlotHistogram] = p.accent;
    style[imgui::StyleColor::PlotHistogramHovered] = p.accent_hover;
    style[imgui::StyleColor::TextSelectedBg] = [p.accent[0], p.accent[1], p.accent[2], 0.35];
    style[imgui::StyleColor::DragDropTarget] = [1.00, 1.00, 0.00, 0.90];
    style[imgui::StyleColor::NavHighlight] = p.accent;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preset_config_keys_round_trip() {
        for &preset in ThemePreset::ALL {
            assert_eq!(
                ThemePreset::from_config_key(preset.config_key()),
                Some(preset)
            );
            assert_eq!(
                ThemePreset::from_config_key(preset.display_name()),
                Some(preset)
            );
        }
        assert_eq!(ThemePreset::from_config_key("unknown"), None);
    }
}
