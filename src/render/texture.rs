//! OpenGL ES 3 RGBA8 texture management for Dear ImGui (`glow` + `imgui-glow-renderer`).
//!
//! Accepts raw RGBA8 pixel slices with no extra image-decoding crates and frees
//! all GPU textures automatically on [`crate::Renderer::shutdown`] / `Drop`.

use std::collections::HashMap;

use glow::HasContext;
use imgui_glow_renderer::TextureMap;

/// Manages user-created RGBA8 OpenGL textures registered with `imgui-glow-renderer`.
pub struct TextureStore {
    textures: HashMap<imgui::TextureId, (glow::Texture, u32, u32)>,
}

impl Default for TextureStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureStore {
    pub fn new() -> Self {
        Self {
            textures: HashMap::new(),
        }
    }

    /// Validate that `rgba` contains exactly `width * height * 4` bytes.
    pub fn validate_rgba_buffer(width: u32, height: u32, rgba: &[u8]) -> Result<usize, String> {
        if width == 0 || height == 0 {
            return Err(format!("Invalid texture dimensions: {}x{}", width, height));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "Texture dimensions overflow".to_string())?;
        if rgba.len() != expected {
            return Err(format!(
                "RGBA buffer length mismatch: expected {} bytes ({}x{}x4), got {}",
                expected,
                width,
                height,
                rgba.len()
            ));
        }
        Ok(expected)
    }

    /// Upload a new sRGB RGBA8 texture (`GL_SRGB8_ALPHA8`) to OpenGL ES 3 and register it with ImGui.
    ///
    /// Uses `SRGB8_ALPHA8` so `imgui_glow_renderer::AutoRenderer`'s `OUTPUT_SRGB` shader
    /// preserves true PNG/sRGB colors without double-gamma washout.
    pub fn create_rgba(
        &mut self,
        renderer: &mut imgui_glow_renderer::AutoRenderer,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        Self::validate_rgba_buffer(width, height, rgba)?;

        let gl = renderer.gl_context();
        let gl_tex = unsafe {
            let tex = gl
                .create_texture()
                .map_err(|e| format!("glCreateTexture failed: {}", e))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::SRGB8_ALPHA8 as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                Some(rgba),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            tex
        };

        let id = renderer.texture_map_mut().register(gl_tex).ok_or_else(|| {
            unsafe {
                renderer.gl_context().delete_texture(gl_tex);
            }
            "Failed to register texture with imgui-glow-renderer".to_string()
        })?;

        self.textures.insert(id, (gl_tex, width, height));
        Ok(id)
    }

    /// Update an existing RGBA8 texture in place (uses `tex_sub_image_2d` when dimensions match).
    pub fn update_rgba(
        &mut self,
        renderer: &mut imgui_glow_renderer::AutoRenderer,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        Self::validate_rgba_buffer(width, height, rgba)?;

        let entry = self
            .textures
            .get_mut(&id)
            .ok_or_else(|| format!("Unknown texture id: {:?}", id))?;

        let (gl_tex, cur_w, cur_h) = *entry;
        let gl = renderer.gl_context();

        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(gl_tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            if cur_w == width && cur_h == height {
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(rgba),
                );
            } else {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::SRGB8_ALPHA8 as i32,
                    width as i32,
                    height as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    Some(rgba),
                );
                entry.1 = width;
                entry.2 = height;
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
        }

        Ok(())
    }

    /// Delete a user-created texture from OpenGL ES 3.
    pub fn destroy(
        &mut self,
        renderer: &mut imgui_glow_renderer::AutoRenderer,
        id: imgui::TextureId,
    ) -> bool {
        if let Some((gl_tex, _, _)) = self.textures.remove(&id) {
            unsafe {
                renderer.gl_context().delete_texture(gl_tex);
            }
            true
        } else {
            false
        }
    }

    /// Number of currently allocated user textures.
    pub fn len(&self) -> usize {
        self.textures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    /// Delete every remaining user texture while the GL context is still current.
    pub fn cleanup_all(&mut self, renderer: &mut imgui_glow_renderer::AutoRenderer) {
        let gl = renderer.gl_context();
        for (_, (gl_tex, _, _)) in self.textures.drain() {
            unsafe {
                gl.delete_texture(gl_tex);
            }
        }
    }
}

/// Borrowed handle exposed inside [`crate::FrameContext`] for synchronous GPU texture ops.
pub struct TextureOps<'a> {
    renderer: Option<&'a mut imgui_glow_renderer::AutoRenderer>,
    store: &'a mut TextureStore,
}

impl<'a> TextureOps<'a> {
    pub(crate) fn new(
        renderer: Option<&'a mut imgui_glow_renderer::AutoRenderer>,
        store: &'a mut TextureStore,
    ) -> Self {
        Self { renderer, store }
    }

    /// Create a new RGBA8 GPU texture and return its [`imgui::TextureId`].
    pub fn create_rgba(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        let renderer = self
            .renderer
            .as_deref_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.store.create_rgba(renderer, width, height, rgba)
    }

    /// Update an existing RGBA8 GPU texture in place.
    pub fn update_rgba(
        &mut self,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        let renderer = self
            .renderer
            .as_deref_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.store.update_rgba(renderer, id, width, height, rgba)
    }

    /// Destroy a GPU texture created via [`Self::create_rgba`].
    pub fn destroy(&mut self, id: imgui::TextureId) -> bool {
        match self.renderer.as_deref_mut() {
            Some(renderer) => self.store.destroy(renderer, id),
            None => false,
        }
    }

    /// Number of currently live user textures.
    pub fn count(&self) -> usize {
        self.store.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_rgba_buffer_sizes() {
        let ok = vec![0u8; 16 * 16 * 4];
        assert_eq!(TextureStore::validate_rgba_buffer(16, 16, &ok), Ok(1024));
        assert!(TextureStore::validate_rgba_buffer(0, 16, &[]).is_err());
        assert!(TextureStore::validate_rgba_buffer(16, 16, &[0u8; 10]).is_err());
        assert!(TextureStore::validate_rgba_buffer(u32::MAX, u32::MAX, &[]).is_err());
    }
}
