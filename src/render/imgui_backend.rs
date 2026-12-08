//! Dear ImGui + glow OpenGL ES 3 renderer with:
//! - Square-surface rotation support (`io.display_size = [M, M]`)
//! - Custom TTF / Android system font loading (`UiFontConfig`)
//! - Synchronous user RGBA8 texture creation & automatic cleanup (`TextureStore`)

use std::path::PathBuf;
use std::rc::Rc;

use glow::HasContext;
use imgui::internal::RawCast;

use super::egl_context::{EglContext, NativeWindowHandle};
use super::texture::{TextureOps, TextureStore};
use super::theme::{apply_colors, apply_layout, ThemePalette, ThemePreset};

/// Candidate Android system fonts searched by [`FontSourceConfig::SystemDefault`].
const ANDROID_SYSTEM_FONTS: &[&str] = &[
    "/system/fonts/Roboto-Regular.ttf",
    "/system/fonts/RobotoStatic-Regular.ttf",
    "/system/fonts/NotoSans-Regular.ttf",
    "/system/fonts/DroidSans.ttf",
];

const ANDROID_SYMBOL_FONTS: &[&str] = &[
    "/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf",
    "/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf",
    "/system/fonts/NotoSansSymbols-Regular.ttf",
];

const ANDROID_THAI_FONTS: &[&str] = &[
    "/system/fonts/NotoSansThai-Regular.ttf",
    "/system/fonts/NotoSansThaiUI-Regular.ttf",
];

const ANDROID_CJK_FONTS: &[&str] = &[
    "/system/fonts/DroidSansFallback.ttf",
    "/system/fonts/NotoSansSC-Regular.ttf",
    "/system/fonts/NotoSansJP-Regular.ttf",
    "/system/fonts/NotoSansKR-Regular.ttf",
];

/// Primary glyph range for [`FontGlyphPreset::ExtendedUnicode`] / [`FontGlyphPreset::ExtendedUnicodeWithCjk`]:
/// Basic Latin + Latin Extended + Greek + Cyrillic + Vietnamese + General Punctuation.
const EXTENDED_LATIN_RANGES: &[u32] = &[
    0x0020, 0x024F, // Basic Latin + Latin-1 + Latin Extended-A/B
    0x0370, 0x052F, // Greek + Cyrillic + Cyrillic Supplement
    0x1E00, 0x206F, // Latin Extended Additional (Vietnamese) + General Punctuation
    0,
];

/// Symbol glyph range merged from Android NotoSansSymbols system fonts.
const SYMBOL_GLYPH_RANGES: &[u32] = &[
    0x2000, 0x27BF, // Punctuation, Arrows, Math, Box Drawing, Geometric Shapes, Dingbats
    0x3000, 0x30FF, // CJK Punctuation, Hiragana, Katakana
    0,
];

/// Which Unicode glyph ranges and Android system fallback fonts to bake into the ImGui atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontGlyphPreset {
    /// Basic Latin / ASCII (`0x0020..=0x00FF`). Lowest VRAM and fastest startup.
    #[default]
    Ascii,
    /// Latin Extended, Greek, Cyrillic, Vietnamese, Thai, and Symbols (merges Android system fonts).
    ExtendedUnicode,
    /// [`Self::ExtendedUnicode`] plus common CJK (Chinese/Japanese) glyphs from Android system fonts.
    ExtendedUnicodeWithCjk,
}

/// Where to load the overlay's UI font from.
#[derive(Debug, Clone)]
pub enum FontSourceConfig {
    /// Loads Android's system vector font (`/system/fonts/Roboto-Regular.ttf`,
    /// falling back to `NotoSans-Regular.ttf`, `DroidSans.ttf`, then ImGui's built-in font).
    /// Adds 0 KB to the binary.
    SystemDefault,
    /// Load a TrueType/OpenType font file from disk (falls back to built-in on error).
    FromFile(PathBuf),
    /// Load a TrueType/OpenType font from raw bytes (falls back to built-in on error).
    FromBytes(Vec<u8>),
    /// Always use Dear ImGui's embedded 13px bitmap font.
    Builtin,
}

/// UI font configuration passed to [`crate::OverlayConfig`] / [`Renderer::new_with_font`].
#[derive(Debug, Clone)]
pub struct UiFontConfig {
    pub source: FontSourceConfig,
    /// Logical base font size before high-DPI scaling (default: `20.0`).
    pub base_size: f32,
    /// Glyph coverage & Android system fallback font merging preset (default: [`FontGlyphPreset::Ascii`]).
    pub glyph_preset: FontGlyphPreset,
    /// Optional caller-supplied TrueType (`.ttf`) fallback font bytes for Kana/CJK glyphs
    /// when [`FontGlyphPreset::ExtendedUnicodeWithCjk`] is selected.
    ///
    /// Useful on modern Android ROMs that only ship CFF2 `.ttc` system CJK fonts
    /// unsupported by Dear ImGui's `stb_truetype` rasterizer. When `None`, the renderer
    /// searches standard TrueType CJK system fonts in `/system/fonts/`.
    pub cjk_fallback_ttf: Option<Vec<u8>>,
}

impl Default for UiFontConfig {
    fn default() -> Self {
        Self {
            source: FontSourceConfig::SystemDefault,
            base_size: 20.0,
            glyph_preset: FontGlyphPreset::Ascii,
            cjk_fallback_ttf: None,
        }
    }
}

/// Owns the `glow::Context`, an `imgui::Textures` map supporting removal of destroyed
/// user textures, and the `imgui_glow_renderer::Renderer`.
struct GlowBackend {
    gl: Rc<glow::Context>,
    texture_map: imgui::Textures<glow::Texture>,
    renderer: imgui_glow_renderer::Renderer,
}

impl GlowBackend {
    fn initialize(
        gl: glow::Context,
        imgui_context: &mut imgui::Context,
    ) -> Result<Self, imgui_glow_renderer::InitError> {
        let mut texture_map = imgui::Textures::new();
        let renderer =
            imgui_glow_renderer::Renderer::initialize(&gl, imgui_context, &mut texture_map, true)?;
        Ok(Self {
            gl: Rc::new(gl),
            texture_map,
            renderer,
        })
    }

    #[inline]
    fn gl_context(&self) -> &glow::Context {
        &self.gl
    }

    #[inline]
    fn render(
        &mut self,
        draw_data: &imgui::DrawData,
    ) -> Result<(), imgui_glow_renderer::RenderError> {
        self.renderer.render(&self.gl, &self.texture_map, draw_data)
    }
}

impl Drop for GlowBackend {
    fn drop(&mut self) {
        self.renderer.destroy(&self.gl);
    }
}

/// Compute the OpenGL ES bottom-left scissor rectangle `(x, y, w, h)` corresponding
/// to the visible top-left ImGui viewport `[0..viewport_w, 0..viewport_h]` inside
/// an `M × M` square surface.
pub(crate) fn compute_clear_scissor(
    surface_size: i32,
    viewport_w: i32,
    viewport_h: i32,
) -> (i32, i32, i32, i32) {
    let s = surface_size.max(1);
    let w = viewport_w.clamp(1, s);
    let h = viewport_h.clamp(1, s);
    (0, s - h, w, h)
}

pub struct Renderer {
    pub imgui: imgui::Context,
    /// Dropped BEFORE `egl` so GL resources are destroyed while EGLContext is still current.
    glow_backend: Option<GlowBackend>,
    textures: TextureStore,
    egl: EglContext,
    surface_size: i32,
    viewport_w: i32,
    viewport_h: i32,
    last_time: f64,
    active_font_name: String,
}

impl Renderer {
    /// Create a renderer with the default font configuration ([`UiFontConfig::default`]).
    pub fn new(window: NativeWindowHandle, surface_size: f32) -> Result<Self, String> {
        Self::new_with_font(window, surface_size, &UiFontConfig::default())
    }

    /// Create a new EGL + GLES3 + ImGui renderer bound to an `M × M` square surface
    /// with custom font settings.
    pub fn new_with_font(
        window: NativeWindowHandle,
        surface_size: f32,
        font_cfg: &UiFontConfig,
    ) -> Result<Self, String> {
        let egl = EglContext::new(window)?;

        let gl = unsafe { glow::Context::from_loader_function(|name| egl.get_proc_address(name)) };

        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);

        let scale_factor = (surface_size / 1280.0).clamp(1.0, 2.5);
        let base_size = font_cfg.base_size.clamp(10.0, 48.0);
        let target_px = (base_size * scale_factor).round();

        let (loaded_ttf, active_font_name) = configure_fonts(&mut imgui, font_cfg, target_px);

        {
            let io = imgui.io_mut();
            io.display_size = [surface_size, surface_size];
            // On touchscreens, only allow dragging windows from their title bar.
            io.config_windows_move_from_title_bar_only = true;

            // Crisp native rasterization for TTF; global scale only for 13px bitmap fallback.
            io.font_global_scale = if loaded_ttf {
                1.0
            } else {
                (base_size / 13.0) * scale_factor
            };
        }

        apply_layout(imgui.style_mut(), scale_factor);
        apply_colors(imgui.style_mut(), &ThemePreset::default().palette());

        let glow_backend = GlowBackend::initialize(gl, &mut imgui)
            .map_err(|e| format!("Glow renderer init failed: {}", e))?;

        unsafe {
            glow_backend.gl_context().clear_color(0.0, 0.0, 0.0, 0.0);
        }

        let side = (surface_size.round() as i32).max(1);

        crate::log_i!(
            "Renderer ready (surface={}x{}, scale={:.2}, font={})",
            side,
            side,
            scale_factor,
            active_font_name
        );

        Ok(Self {
            imgui,
            glow_backend: Some(glow_backend),
            textures: TextureStore::new(),
            egl,
            surface_size: side,
            viewport_w: side,
            viewport_h: side,
            last_time: get_time_sec(),
            active_font_name,
        })
    }

    /// Update the active visible viewport dimensions (`width × height`) inside the
    /// `M × M` square surface so `glClear` only clears visible pixels via scissor test.
    pub fn set_viewport(&mut self, width: i32, height: i32) {
        self.viewport_w = width.clamp(1, self.surface_size);
        self.viewport_h = height.clamp(1, self.surface_size);
    }

    /// Name/description of the active loaded font (shown in Debug diagnostics).
    pub fn active_font_name(&self) -> &str {
        &self.active_font_name
    }

    /// Switch the ImGui color theme live at runtime (does not alter layout scaling).
    pub fn apply_theme(&mut self, preset: ThemePreset) {
        apply_colors(self.imgui.style_mut(), &preset.palette());
    }

    /// Apply a custom [`ThemePalette`] live at runtime.
    pub fn apply_theme_palette(&mut self, palette: &ThemePalette) {
        apply_colors(self.imgui.style_mut(), palette);
    }

    /// Create a new RGBA8 GPU texture directly on the renderer.
    pub fn create_rgba_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        let backend = self
            .glow_backend
            .as_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.textures
            .create_rgba(&backend.gl, &mut backend.texture_map, width, height, rgba)
    }

    /// Update an existing RGBA8 GPU texture in place.
    pub fn update_rgba_texture(
        &mut self,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        let backend = self
            .glow_backend
            .as_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.textures
            .update_rgba(&backend.gl, id, width, height, rgba)
    }

    /// Destroy a user-created GPU texture.
    pub fn destroy_texture(&mut self, id: imgui::TextureId) -> bool {
        match self.glow_backend.as_mut() {
            Some(backend) => self
                .textures
                .destroy(&backend.gl, &mut backend.texture_map, id),
            None => false,
        }
    }

    fn begin_imgui_frame(&mut self) {
        let current_time = get_time_sec();
        let delta = current_time - self.last_time;
        self.last_time = current_time;

        let io = self.imgui.io_mut();
        // Dear ImGui asserts DeltaTime > 0.0; clamp both zero and huge sleep spikes.
        io.delta_time = if delta > 0.0 && delta.is_finite() {
            (delta as f32).min(0.25)
        } else {
            1.0 / 60.0
        };
    }

    /// Access ImGui IO for input forwarding (call before `render_frame`).
    pub fn with_imgui_io(&mut self, f: impl FnOnce(&mut imgui::Io)) {
        f(self.imgui.io_mut());
    }

    /// Render a single frame. Exposes [`TextureOps`] alongside `&imgui::Ui` using
    /// disjoint field borrows so callers can create/update GPU textures synchronously.
    pub fn render_frame<R>(&mut self, ui_fn: impl FnOnce(&imgui::Ui, TextureOps<'_>) -> R) -> R {
        self.begin_imgui_frame();

        let result = {
            // Disjoint field borrows: `self.imgui` vs `self.glow_backend` + `self.textures`.
            let ui = self.imgui.frame();
            let tex_ops = match self.glow_backend.as_mut() {
                Some(backend) => TextureOps::new(
                    Some(&backend.gl),
                    Some(&mut backend.texture_map),
                    &mut self.textures,
                ),
                None => TextureOps::new(None, None, &mut self.textures),
            };
            ui_fn(ui, tex_ops)
        };

        let draw_data = self.imgui.render();

        if let Some(ref mut glow_backend) = self.glow_backend {
            let (sx, sy, sw, sh) =
                compute_clear_scissor(self.surface_size, self.viewport_w, self.viewport_h);
            unsafe {
                let gl = glow_backend.gl_context();
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(sx, sy, sw, sh);
                gl.clear(glow::COLOR_BUFFER_BIT);
                gl.disable(glow::SCISSOR_TEST);
            }
            if let Err(e) = glow_backend.render(draw_data) {
                crate::log_e!("ImGui draw render failed: {}", e);
            }
            if let Err(e) = self.egl.swap_buffers() {
                crate::log_w!("eglSwapBuffers warning: {}", e);
            }
        }

        result
    }

    /// Swap to a new [`NativeWindowHandle`] (e.g. when toggling `FLAG_SECURE` / Streamer Mode)
    /// without destroying EGLContext, shaders, font textures, user textures, or ImGui state.
    pub fn update_surface(
        &mut self,
        window: NativeWindowHandle,
        surface_size: f32,
    ) -> Result<(), String> {
        self.egl.update_surface(window)?;
        let side = (surface_size.round() as i32).max(1);
        self.surface_size = side;
        self.viewport_w = self.viewport_w.clamp(1, side);
        self.viewport_h = self.viewport_h.clamp(1, side);
        self.imgui.io_mut().display_size = [surface_size, surface_size];
        if let Some(ref glow_backend) = self.glow_backend {
            unsafe {
                glow_backend.gl_context().clear_color(0.0, 0.0, 0.0, 0.0);
            }
        }
        Ok(())
    }

    /// Explicit, properly-ordered shutdown: user GL textures -> GlowBackend -> EGLContext.
    pub fn shutdown(&mut self) {
        if let Some(mut glow_backend) = self.glow_backend.take() {
            let _ = self.egl.make_current();
            self.textures
                .cleanup_all(&glow_backend.gl, &mut glow_backend.texture_map);
            drop(glow_backend);
        }
        self.egl.shutdown();
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Resolve and add the configured font to `imgui.fonts()`.
/// Returns `(loaded_ttf, human_readable_font_label)`.
fn configure_fonts(
    imgui: &mut imgui::Context,
    font_cfg: &UiFontConfig,
    target_px: f32,
) -> (bool, String) {
    let ttf_bytes: Option<(Vec<u8>, String)> = match &font_cfg.source {
        FontSourceConfig::Builtin => None,
        FontSourceConfig::FromBytes(bytes) => {
            if bytes.is_empty() {
                None
            } else {
                Some((bytes.clone(), format!("Custom TTF ({:.0}px)", target_px)))
            }
        }
        FontSourceConfig::FromFile(path) => match std::fs::read(path) {
            Ok(bytes) if !bytes.is_empty() => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "custom.ttf".into());
                Some((bytes, format!("{} ({:.0}px)", name, target_px)))
            }
            Ok(_) => {
                crate::log_w!("Font file {:?} is empty, falling back to built-in", path);
                None
            }
            Err(e) => {
                crate::log_w!(
                    "Failed to read font {:?} ({}), falling back to built-in",
                    path,
                    e
                );
                None
            }
        },
        FontSourceConfig::SystemDefault => load_first_available_system_font(ANDROID_SYSTEM_FONTS)
            .map(|(bytes, file_name)| (bytes, format!("{} ({:.0}px)", file_name, target_px))),
    };

    if let Some((bytes, mut label)) = ttf_bytes.filter(|(b, _)| is_valid_truetype(b)) {
        let primary_ranges = match font_cfg.glyph_preset {
            FontGlyphPreset::Ascii => imgui::FontGlyphRanges::default(),
            FontGlyphPreset::ExtendedUnicode | FontGlyphPreset::ExtendedUnicodeWithCjk => {
                imgui::FontGlyphRanges::from_slice(EXTENDED_LATIN_RANGES)
            }
        };

        // Load optional Android system fallback fonts (0 KB binary cost) before building sources.
        let mut merged_fonts: Vec<(Vec<u8>, imgui::FontGlyphRanges)> = Vec::new();
        let mut merged_tags: Vec<&'static str> = Vec::new();

        if matches!(
            font_cfg.glyph_preset,
            FontGlyphPreset::ExtendedUnicode | FontGlyphPreset::ExtendedUnicodeWithCjk
        ) {
            for &sym_path in ANDROID_SYMBOL_FONTS {
                if let Ok(sym_bytes) = std::fs::read(sym_path) {
                    if is_valid_truetype(&sym_bytes) {
                        merged_fonts.push((
                            sym_bytes,
                            imgui::FontGlyphRanges::from_slice(SYMBOL_GLYPH_RANGES),
                        ));
                        if !merged_tags.contains(&"Sym") {
                            merged_tags.push("Sym");
                        }
                    }
                }
            }
            if let Some((thai_bytes, _)) = load_first_available_system_font(ANDROID_THAI_FONTS) {
                merged_fonts.push((thai_bytes, imgui::FontGlyphRanges::thai()));
                merged_tags.push("Thai");
            }
        }

        let cjk_font: Option<std::borrow::Cow<'_, [u8]>> = if font_cfg.glyph_preset
            == FontGlyphPreset::ExtendedUnicodeWithCjk
        {
            if let Some(custom) = font_cfg
                .cjk_fallback_ttf
                .as_deref()
                .filter(|b| is_valid_truetype(b))
            {
                merged_tags.push("CJK");
                Some(std::borrow::Cow::Borrowed(custom))
            } else if let Some((cjk_bytes, _)) = load_first_available_system_font(ANDROID_CJK_FONTS)
            {
                merged_tags.push("CJK");
                Some(std::borrow::Cow::Owned(cjk_bytes))
            } else {
                None
            }
        } else {
            None
        };

        // Cap fallback raster size & use 1x1 oversampling so atlas always fits in <= 4096px GL texture.
        let fallback_px = target_px.min(28.0);
        let mut sources: Vec<imgui::FontSource<'_>> =
            Vec::with_capacity(1 + merged_fonts.len() + usize::from(cjk_font.is_some()) * 2);
        sources.push(imgui::FontSource::TtfData {
            data: &bytes,
            size_pixels: target_px,
            config: Some(imgui::FontConfig {
                size_pixels: target_px,
                oversample_h: 2,
                oversample_v: 1,
                pixel_snap_h: true,
                glyph_ranges: primary_ranges.clone(),
                ..Default::default()
            }),
        });

        for (fb_bytes, fb_ranges) in &merged_fonts {
            sources.push(imgui::FontSource::TtfData {
                data: fb_bytes,
                size_pixels: fallback_px,
                config: Some(imgui::FontConfig {
                    size_pixels: fallback_px,
                    oversample_h: 1,
                    oversample_v: 1,
                    pixel_snap_h: true,
                    glyph_ranges: fb_ranges.clone(),
                    ..Default::default()
                }),
            });
        }

        if let Some(cjk_data) = cjk_font.as_deref() {
            for cjk_ranges in [
                imgui::FontGlyphRanges::chinese_simplified_common(),
                imgui::FontGlyphRanges::japanese(),
            ] {
                sources.push(imgui::FontSource::TtfData {
                    data: cjk_data,
                    size_pixels: fallback_px,
                    config: Some(imgui::FontConfig {
                        size_pixels: fallback_px,
                        oversample_h: 1,
                        oversample_v: 1,
                        pixel_snap_h: true,
                        glyph_ranges: cjk_ranges,
                        ..Default::default()
                    }),
                });
            }
        }

        imgui.fonts().add_font(&sources);

        // Verify that stb_truetype actually built the atlas; never let ImGui assert on frame 1.
        if build_font_atlas_checked(imgui) {
            if !merged_tags.is_empty() {
                label.push_str(&format!(" +[{}]", merged_tags.join(",")));
            }
            return (true, label);
        }

        // Retry with primary font only (drop merged fallback fonts).
        if !merged_tags.is_empty() {
            crate::log_w!(
                "Font atlas build failed with merged fallbacks {:?}, retrying primary font only",
                merged_tags
            );
            imgui.fonts().clear();
            imgui.fonts().add_font(&[imgui::FontSource::TtfData {
                data: &bytes,
                size_pixels: target_px,
                config: Some(imgui::FontConfig {
                    size_pixels: target_px,
                    oversample_h: 2,
                    oversample_v: 1,
                    pixel_snap_h: true,
                    glyph_ranges: primary_ranges,
                    ..Default::default()
                }),
            }]);
            if build_font_atlas_checked(imgui) {
                return (true, label);
            }
        }

        crate::log_w!("Primary TTF atlas build failed, falling back to ImGui built-in font");
        imgui.fonts().clear();
    }

    imgui
        .fonts()
        .add_font(&[imgui::FontSource::DefaultFontData { config: None }]);
    let _ = build_font_atlas_checked(imgui);
    (false, format!("ImGui Builtin ({:.0}px scaled)", target_px))
}

/// Returns `true` only for standard TrueType SFNT binaries supported by Dear ImGui's
/// `stb_truetype` backend (rejects OpenType CFF `OTTO` and `.ttc` collections like
/// Android's `NotoSansCJK-Regular.ttc` which cause `ImFontAtlas::Build()` to fail).
fn is_valid_truetype(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(&bytes[0..4], [0x00, 0x01, 0x00, 0x00] | b"true")
}

fn build_font_atlas_checked(imgui: &mut imgui::Context) -> bool {
    unsafe { imgui::sys::ImFontAtlas_Build(imgui.fonts().raw_mut()) }
}

fn load_first_available_system_font(candidates: &[&str]) -> Option<(Vec<u8>, String)> {
    for &path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if is_valid_truetype(&bytes) {
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string());
                return Some((bytes, name));
            }
        }
    }
    None
}

fn get_time_sec() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as f64 + (ts.tv_nsec as f64 / 1_000_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_truetype_headers_and_rejects_cff_and_ttc() {
        assert!(is_valid_truetype(&[
            0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0
        ]));
        assert!(is_valid_truetype(b"true00000000"));
        assert!(!is_valid_truetype(b"OTTO00000000"));
        assert!(!is_valid_truetype(b"ttcf00000000"));
        assert!(!is_valid_truetype(&[]));
        assert!(!is_valid_truetype(&[0x00, 0x01, 0x00, 0x00]));
    }

    #[test]
    fn invalid_custom_cjk_fallback_does_not_break_atlas_build() {
        let mut ctx = imgui::Context::create();
        let cfg = UiFontConfig {
            source: FontSourceConfig::FromBytes(b"OTTO_INVALID".to_vec()),
            base_size: 20.0,
            glyph_preset: FontGlyphPreset::ExtendedUnicodeWithCjk,
            cjk_fallback_ttf: Some(b"ttcf_INVALID".to_vec()),
        };
        let (loaded_ttf, label) = configure_fonts(&mut ctx, &cfg, 24.0);
        assert!(!loaded_ttf);
        assert!(label.contains("ImGui Builtin"));
        let built = unsafe { ctx.fonts().raw_mut().TexReady } || build_font_atlas_checked(&mut ctx);
        assert!(built);
    }

    #[test]
    fn compute_clear_scissor_maps_top_left_viewport_into_bottom_left_gl() {
        // Portrait 1080x2400 inside 2400x2400 square surface
        assert_eq!(compute_clear_scissor(2400, 1080, 2400), (0, 0, 1080, 2400));
        // Landscape 2400x1080 inside 2400x2400 square surface -> top 1080px = GL y=1320..2400
        assert_eq!(
            compute_clear_scissor(2400, 2400, 1080),
            (0, 1320, 2400, 1080)
        );
        // Clamps out-of-bounds dimensions safely
        assert_eq!(compute_clear_scissor(1000, 5000, 0), (0, 999, 1000, 1));
    }
}
