//! Pure coordinate transformations and UI rectangle hit-testing for touch input.
//!
//! Kept completely free of OS/FFI dependencies so it can be thoroughly unit-tested
//! on the host machine.

/// Axis-aligned rectangle in screen pixel coordinates (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Return a new rectangle expanded outward by `pad` pixels on every side
    /// (improves finger hit comfort on small edges/resize grips).
    pub fn expanded(&self, pad: f32) -> Self {
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: self.w + pad * 2.0,
            h: self.h + pad * 2.0,
        }
    }

    /// Returns `true` if point `(px, py)` lies inside `[x, x + w] x [y, y + h]`.
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Physical touchscreen axis bounds reported by `EVIOCGABS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchAxisBounds {
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
}

impl TouchAxisBounds {
    pub fn is_valid(&self) -> bool {
        self.max_x > self.min_x && self.max_y > self.min_y
    }
}

/// Active screen orientation and visible pixel dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenViewport {
    /// Android `ui::Rotation`: 0 = 0°, 1 = 90°, 2 = 180°, 3 = 270°.
    pub orientation: u32,
    pub width: i32,
    pub height: i32,
}

/// Convert raw physical touchscreen `(raw_x, raw_y)` coordinates into rotated
/// screen pixel coordinates `(screen_x, screen_y)` for any Android orientation.
pub fn raw_to_screen(
    raw_x: i32,
    raw_y: i32,
    bounds: TouchAxisBounds,
    viewport: ScreenViewport,
) -> Option<(f32, f32)> {
    if !bounds.is_valid() || viewport.width <= 0 || viewport.height <= 0 {
        return None;
    }

    let span_x = (bounds.max_x - bounds.min_x) as f32;
    let span_y = (bounds.max_y - bounds.min_y) as f32;
    let norm_x = ((raw_x - bounds.min_x) as f32 / span_x).clamp(0.0, 1.0);
    let norm_y = ((raw_y - bounds.min_y) as f32 / span_y).clamp(0.0, 1.0);

    let w = viewport.width as f32;
    let h = viewport.height as f32;

    let (sx, sy) = match viewport.orientation {
        0 => (norm_x * w, norm_y * h),
        1 => (norm_y * w, (1.0 - norm_x) * h), // 90° CCW
        2 => ((1.0 - norm_x) * w, (1.0 - norm_y) * h), // 180°
        3 => ((1.0 - norm_y) * w, norm_x * h), // 270° CCW
        _ => (norm_x * w, norm_y * h),
    };

    Some((sx, sy))
}

/// Scale raw physical coordinates from a device's `[min..max]` range into a
/// virtual `/dev/uinput` device's `[0..virt_max]` range.
pub fn scale_raw_to_virtual(
    raw_x: i32,
    raw_y: i32,
    src: TouchAxisBounds,
    virt_max_x: i32,
    virt_max_y: i32,
) -> (i32, i32) {
    if !src.is_valid() || virt_max_x <= 0 || virt_max_y <= 0 {
        return (raw_x, raw_y);
    }

    let vx = if src.min_x == 0 && src.max_x == virt_max_x {
        raw_x.clamp(0, virt_max_x)
    } else {
        let norm_x = ((raw_x - src.min_x) as f64 / (src.max_x - src.min_x) as f64).clamp(0.0, 1.0);
        (norm_x * virt_max_x as f64).round() as i32
    };

    let vy = if src.min_y == 0 && src.max_y == virt_max_y {
        raw_y.clamp(0, virt_max_y)
    } else {
        let norm_y = ((raw_y - src.min_y) as f64 / (src.max_y - src.min_y) as f64).clamp(0.0, 1.0);
        (norm_y * virt_max_y as f64).round() as i32
    };

    (vx, vy)
}

/// Convert rotated screen pixel coordinates `(screen_x, screen_y)` back into
/// virtual `/dev/uinput` raw coordinates `[0..virt_max_x] x [0..virt_max_y]`.
///
/// Exact inverse of [`raw_to_screen`] across all 4 Android orientations (0°, 90°, 180°, 270°).
pub fn screen_to_virtual(
    screen_x: f32,
    screen_y: f32,
    viewport: ScreenViewport,
    virt_max_x: i32,
    virt_max_y: i32,
) -> Option<(i32, i32)> {
    if viewport.width <= 0 || viewport.height <= 0 || virt_max_x <= 0 || virt_max_y <= 0 {
        return None;
    }

    let nx = (screen_x / viewport.width as f32).clamp(0.0, 1.0);
    let ny = (screen_y / viewport.height as f32).clamp(0.0, 1.0);

    let (raw_nx, raw_ny) = match viewport.orientation {
        0 => (nx, ny),
        1 => (1.0 - ny, nx),       // Inverse of 90° CCW
        2 => (1.0 - nx, 1.0 - ny), // Inverse of 180°
        3 => (ny, 1.0 - nx),       // Inverse of 270° CCW
        _ => (nx, ny),
    };

    let vx = (raw_nx * virt_max_x as f32).round() as i32;
    let vy = (raw_ny * virt_max_y as f32).round() as i32;
    Some((vx.clamp(0, virt_max_x), vy.clamp(0, virt_max_y)))
}

/// Returns `true` if `(px, py)` hits any rectangle in `rects`.
pub fn hit_test_rects(px: f32, py: f32, rects: &[UiRect]) -> bool {
    rects.iter().any(|r| r.contains(px, py))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn raw_to_screen_all_four_orientations() {
        let bounds = TouchAxisBounds {
            min_x: 0,
            max_x: 1000,
            min_y: 0,
            max_y: 2000,
        };

        // Point at norm (0.25, 0.75)
        // Orientation 0 (Portrait 1080x2400)
        let (x, y) = raw_to_screen(
            250,
            1500,
            bounds,
            ScreenViewport {
                orientation: 0,
                width: 1080,
                height: 2400,
            },
        )
        .unwrap();
        assert!(approx(x, 270.0) && approx(y, 1800.0));

        // Orientation 1 (90° Landscape 2400x1080): (norm_y * w, (1 - norm_x) * h)
        let (x, y) = raw_to_screen(
            250,
            1500,
            bounds,
            ScreenViewport {
                orientation: 1,
                width: 2400,
                height: 1080,
            },
        )
        .unwrap();
        assert!(approx(x, 1800.0) && approx(y, 810.0));

        // Orientation 2 (180° Portrait 1080x2400): ((1 - norm_x) * w, (1 - norm_y) * h)
        let (x, y) = raw_to_screen(
            250,
            1500,
            bounds,
            ScreenViewport {
                orientation: 2,
                width: 1080,
                height: 2400,
            },
        )
        .unwrap();
        assert!(approx(x, 810.0) && approx(y, 600.0));

        // Orientation 3 (270° Landscape 2400x1080): ((1 - norm_y) * w, norm_x * h)
        let (x, y) = raw_to_screen(
            250,
            1500,
            bounds,
            ScreenViewport {
                orientation: 3,
                width: 2400,
                height: 1080,
            },
        )
        .unwrap();
        assert!(approx(x, 600.0) && approx(y, 270.0));
    }

    #[test]
    fn raw_to_screen_respects_nonzero_minimums_and_clamps() {
        let bounds = TouchAxisBounds {
            min_x: 100,
            max_x: 1100,
            min_y: 200,
            max_y: 2200,
        };
        let vp = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };
        let (x, y) = raw_to_screen(600, 1200, bounds, vp).unwrap();
        assert!(approx(x, 500.0) && approx(y, 1000.0));

        // Out-of-range raw values clamp safely to [0..w, 0..h]
        let (x, y) = raw_to_screen(50, 9999, bounds, vp).unwrap();
        assert!(approx(x, 0.0) && approx(y, 2000.0));
    }

    #[test]
    fn raw_to_screen_returns_none_on_invalid_bounds() {
        let bad = TouchAxisBounds {
            min_x: 0,
            max_x: 0,
            min_y: 0,
            max_y: 1000,
        };
        let vp = ScreenViewport {
            orientation: 0,
            width: 1080,
            height: 2400,
        };
        assert!(raw_to_screen(100, 100, bad, vp).is_none());
    }

    #[test]
    fn scale_raw_to_virtual_maps_secondary_device() {
        let src = TouchAxisBounds {
            min_x: 100,
            max_x: 1100,
            min_y: 0,
            max_y: 2000,
        };
        let (vx, vy) = scale_raw_to_virtual(600, 1000, src, 4096, 4096);
        assert_eq!(vx, 2048);
        assert_eq!(vy, 2048);
    }

    #[test]
    fn hit_test_rects_and_expansion() {
        let r = UiRect::new(100.0, 200.0, 300.0, 150.0);
        assert!(r.contains(100.0, 200.0));
        assert!(r.contains(250.0, 275.0));
        assert!(!r.contains(99.0, 200.0));

        let padded = r.expanded(8.0);
        assert!(padded.contains(95.0, 195.0));
        assert!(hit_test_rects(95.0, 195.0, &[padded]));
        assert!(!hit_test_rects(10.0, 10.0, &[padded]));
    }

    #[test]
    fn screen_to_virtual_is_exact_inverse_of_raw_to_screen_all_orientations() {
        let bounds = TouchAxisBounds {
            min_x: 0,
            max_x: 1080,
            min_y: 0,
            max_y: 2400,
        };
        let cases = [
            (0, 1080, 2400),
            (1, 2400, 1080),
            (2, 1080, 2400),
            (3, 2400, 1080),
        ];
        for (orientation, w, h) in cases {
            let vp = ScreenViewport {
                orientation,
                width: w,
                height: h,
            };
            let (sx, sy) = raw_to_screen(324, 1680, bounds, vp).unwrap();
            let (vx, vy) = screen_to_virtual(sx, sy, vp, 1080, 2400).unwrap();
            assert!(
                (vx - 324).abs() <= 1,
                "orientation {} vx={}",
                orientation,
                vx
            );
            assert!(
                (vy - 1680).abs() <= 1,
                "orientation {} vy={}",
                orientation,
                vy
            );
        }
    }
}
