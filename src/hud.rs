//! Fullscreen background HUD canvas helper (`HudCanvas`).
//!
//! Wraps ImGui's background draw list with automatic clipping to the visible
//! screen bounds `[0..width, 0..height]` (for our `M x M` square surface)
//! and provides HUD drawing primitives (outlined text, lines, boxes, corner
//! boxes, circles, crosshairs, and FPS status badges).

use imgui::DrawListMut;

/// Scoped fullscreen HUD drawing helper over ImGui's background draw list.
///
/// Automatically pushes a clip rect `[0..width, 0..height]` and pops it on drop.
pub struct HudCanvas<'ui> {
    draw: DrawListMut<'ui>,
    raw_list: *mut imgui::sys::ImDrawList,
    width: f32,
    height: f32,
}

impl<'ui> HudCanvas<'ui> {
    /// Begin drawing onto the fullscreen background layer, clipped to `[0..width, 0..height]`.
    pub fn new(ui: &'ui imgui::Ui, width: i32, height: i32) -> Self {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let draw = ui.get_background_draw_list();
        let raw_list = unsafe { imgui::sys::igGetBackgroundDrawList() };
        if !raw_list.is_null() {
            unsafe {
                imgui::sys::ImDrawList_PushClipRect(
                    raw_list,
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                    imgui::sys::ImVec2 { x: w, y: h },
                    false,
                );
            }
        }
        Self {
            draw,
            raw_list,
            width: w,
            height: h,
        }
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn center(&self) -> [f32; 2] {
        [self.width * 0.5, self.height * 0.5]
    }

    /// Draw a straight line segment.
    pub fn line(&self, p1: [f32; 2], p2: [f32; 2], color: [f32; 4], thickness: f32) {
        self.draw
            .add_line(p1, p2, color)
            .thickness(thickness)
            .build();
    }

    /// Draw a hollow rectangle with optional corner rounding.
    pub fn rect(
        &self,
        min: [f32; 2],
        max: [f32; 2],
        color: [f32; 4],
        thickness: f32,
        rounding: f32,
    ) {
        self.draw
            .add_rect(min, max, color)
            .thickness(thickness)
            .rounding(rounding)
            .build();
    }

    /// Draw a filled rectangle with optional corner rounding.
    pub fn rect_filled(&self, min: [f32; 2], max: [f32; 2], color: [f32; 4], rounding: f32) {
        self.draw
            .add_rect(min, max, color)
            .filled(true)
            .rounding(rounding)
            .build();
    }

    /// Draw a 4-corner bracket box (8 segments) around `[min..max]`.
    pub fn corner_box(
        &self,
        min: [f32; 2],
        max: [f32; 2],
        color: [f32; 4],
        thickness: f32,
        corner_ratio: f32,
    ) {
        for (a, b) in corner_box_segments(min, max, corner_ratio) {
            self.line(a, b, color, thickness);
        }
    }

    /// Draw a hollow circle.
    pub fn circle(&self, center: [f32; 2], radius: f32, color: [f32; 4], thickness: f32) {
        self.draw
            .add_circle(center, radius, color)
            .thickness(thickness)
            .build();
    }

    /// Draw a filled circle.
    pub fn circle_filled(&self, center: [f32; 2], radius: f32, color: [f32; 4]) {
        self.draw
            .add_circle(center, radius, color)
            .filled(true)
            .build();
    }

    /// Draw a filled triangle.
    pub fn triangle_filled(&self, p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], color: [f32; 4]) {
        self.draw
            .add_triangle(p1, p2, p3, color)
            .filled(true)
            .build();
    }

    /// Draw outlined text readable over both light and dark backgrounds.
    pub fn text_outlined(
        &self,
        pos: [f32; 2],
        text: &str,
        color: [f32; 4],
        outline_color: [f32; 4],
    ) {
        let [x, y] = pos;
        for &(dx, dy) in &[(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            self.draw.add_text([x + dx, y + dy], outline_color, text);
        }
        self.draw.add_text([x, y], color, text);
    }

    /// Draw a 4-arm crosshair with center gap and optional outline.
    pub fn crosshair(
        &self,
        center: [f32; 2],
        arm_len: f32,
        gap: f32,
        color: [f32; 4],
        thickness: f32,
    ) {
        let [cx, cy] = center;
        let outline = [0.0, 0.0, 0.0, 0.75];
        let arms = [
            ([cx - gap - arm_len, cy], [cx - gap, cy]),
            ([cx + gap, cy], [cx + gap + arm_len, cy]),
            ([cx, cy - gap - arm_len], [cx, cy - gap]),
            ([cx, cy + gap], [cx, cy + gap + arm_len]),
        ];
        for &(a, b) in &arms {
            self.line(a, b, outline, thickness + 2.0);
            self.line(a, b, color, thickness);
        }
    }

    /// Draw a compact translucent pill badge showing live FPS and power state.
    pub fn fps_badge(&self, ui: &imgui::Ui, pos: [f32; 2], fps: f32, is_idle: bool) {
        let label = if is_idle {
            format!("  {:.0} FPS (IDLE)", fps)
        } else {
            format!("  {:.0} FPS", fps)
        };
        let text_size = ui.calc_text_size(&label);
        let pad_x = 14.0;
        let pad_y = 8.0;
        let min = pos;
        let max = [
            pos[0] + text_size[0] + pad_x * 2.0,
            pos[1] + text_size[1] + pad_y * 2.0,
        ];

        self.rect_filled(min, max, [0.06, 0.06, 0.09, 0.80], 12.0);
        self.rect(min, max, [0.55, 0.35, 0.95, 0.75], 1.5, 12.0);

        let dot_color = if is_idle {
            [0.95, 0.75, 0.25, 1.0] // amber = power-saving idle
        } else {
            [0.30, 0.92, 0.55, 1.0] // green = active full FPS
        };
        let dot_center = [pos[0] + pad_x + 3.0, (min[1] + max[1]) * 0.5];
        self.circle_filled(dot_center, 4.5, dot_color);

        self.text_outlined(
            [pos[0] + pad_x + 6.0, pos[1] + pad_y],
            &label,
            [0.96, 0.96, 0.98, 1.0],
            [0.0, 0.0, 0.0, 0.85],
        );
    }

    /// Draw a registered RGBA8 texture directly on the fullscreen background layer.
    pub fn image(&self, tex_id: imgui::TextureId, min: [f32; 2], max: [f32; 2]) {
        self.draw.add_image(tex_id, min, max).build();
    }

    /// Draw a rounded textured rectangle with custom UV coordinates and RGBA tint.
    ///
    /// Useful for circular sprite-atlas icons (`rounding = radius`).
    #[allow(clippy::too_many_arguments)]
    pub fn image_rounded_uv(
        &self,
        tex_id: imgui::TextureId,
        min: [f32; 2],
        max: [f32; 2],
        uv_min: [f32; 2],
        uv_max: [f32; 2],
        tint: [f32; 4],
        rounding: f32,
    ) {
        self.draw
            .add_image_rounded(tex_id, min, max, rounding)
            .uv_min(uv_min)
            .uv_max(uv_max)
            .col(tint)
            .build();
    }

    /// Draw an open circular arc stroke from `a_min` to `a_max` radians.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(
        &self,
        center: [f32; 2],
        radius: f32,
        a_min: f32,
        a_max: f32,
        color: [f32; 4],
        thickness: f32,
        num_segments: i32,
    ) {
        if self.raw_list.is_null() || radius <= 0.0 || thickness <= 0.0 {
            return;
        }
        let col_u32 = rgba_f32_to_u32(color);
        let segs = num_segments.max(3);
        unsafe {
            imgui::sys::ImDrawList_PathArcTo(
                self.raw_list,
                imgui::sys::ImVec2 {
                    x: center[0],
                    y: center[1],
                },
                radius,
                a_min,
                a_max,
                segs,
            );
            imgui::sys::ImDrawList_PathStroke(self.raw_list, col_u32, 0, thickness);
        }
    }
}

#[inline]
fn rgba_f32_to_u32(c: [f32; 4]) -> u32 {
    let r = (c[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let g = (c[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let b = (c[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a = (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    r | (g << 8) | (b << 16) | (a << 24)
}

impl Drop for HudCanvas<'_> {
    fn drop(&mut self) {
        if !self.raw_list.is_null() {
            unsafe {
                imgui::sys::ImDrawList_PopClipRect(self.raw_list);
            }
        }
    }
}

/// Compute the 8 line segments forming a 4-corner bracket box.
pub fn corner_box_segments(
    min: [f32; 2],
    max: [f32; 2],
    corner_ratio: f32,
) -> [([f32; 2], [f32; 2]); 8] {
    let ratio = corner_ratio.clamp(0.05, 0.5);
    let w = (max[0] - min[0]).max(0.0);
    let h = (max[1] - min[1]).max(0.0);
    let cw = w * ratio;
    let ch = h * ratio;

    [
        // Top-left
        ([min[0], min[1]], [min[0] + cw, min[1]]),
        ([min[0], min[1]], [min[0], min[1] + ch]),
        // Top-right
        ([max[0] - cw, min[1]], [max[0], min[1]]),
        ([max[0], min[1]], [max[0], min[1] + ch]),
        // Bottom-left
        ([min[0], max[1]], [min[0] + cw, max[1]]),
        ([min[0], max[1] - ch], [min[0], max[1]]),
        // Bottom-right
        ([max[0] - cw, max[1]], [max[0], max[1]]),
        ([max[0], max[1] - ch], [max[0], max[1]]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_box_segments_produces_symmetric_corners() {
        let segs = corner_box_segments([100.0, 200.0], [300.0, 600.0], 0.25);
        // Width = 200 -> cw = 50; Height = 400 -> ch = 100
        assert_eq!(segs[0], ([100.0, 200.0], [150.0, 200.0]));
        assert_eq!(segs[1], ([100.0, 200.0], [100.0, 300.0]));
        assert_eq!(segs[6], ([250.0, 600.0], [300.0, 600.0]));
        assert_eq!(segs[7], ([300.0, 500.0], [300.0, 600.0]));
    }

    #[test]
    fn rgba_f32_to_u32_packs_and_clamps_channels() {
        assert_eq!(rgba_f32_to_u32([0.0, 0.0, 0.0, 0.0]), 0x0000_0000);
        assert_eq!(rgba_f32_to_u32([1.0, 1.0, 1.0, 1.0]), 0xFFFF_FFFF);
        assert_eq!(rgba_f32_to_u32([1.0, 0.0, 0.0, 1.0]), 0xFF00_00FF);
        assert_eq!(rgba_f32_to_u32([0.0, 1.0, 0.0, 0.5]), 0x8000_FF00);
        assert_eq!(rgba_f32_to_u32([-0.5, 2.0, 0.0, 1.5]), 0xFF00_FF00);
    }
}
