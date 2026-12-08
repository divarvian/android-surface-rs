//! OpenGL ES 3 RGBA8 texture management for Dear ImGui (`glow` + `imgui-glow-renderer`).
//!
//! Accepts raw RGBA8 pixel slices with no extra image-decoding crates and frees
//! all GPU textures and texture-map entries automatically on
//! [`crate::Renderer::shutdown`] / `Drop`.

use std::collections::HashMap;

use glow::HasContext;
use imgui_glow_renderer::TextureMap;

/// Manages user-created RGBA8 OpenGL textures registered with `imgui::Textures`.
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

    fn register_tracked(
        &mut self,
        texture_map: &mut imgui::Textures<glow::Texture>,
        gl_tex: glow::Texture,
        width: u32,
        height: u32,
    ) -> Result<imgui::TextureId, String> {
        let id = texture_map
            .register(gl_tex)
            .ok_or_else(|| "Failed to register texture with imgui-glow-renderer".to_string())?;
        self.textures.insert(id, (gl_tex, width, height));
        Ok(id)
    }

    fn unregister_tracked(
        &mut self,
        texture_map: &mut imgui::Textures<glow::Texture>,
        id: imgui::TextureId,
    ) -> Option<glow::Texture> {
        let (gl_tex, _, _) = self.textures.remove(&id)?;
        let _ = texture_map.remove(id);
        Some(gl_tex)
    }

    fn drain_tracked(
        &mut self,
        texture_map: &mut imgui::Textures<glow::Texture>,
    ) -> Vec<glow::Texture> {
        self.textures
            .drain()
            .map(|(id, (gl_tex, _, _))| {
                let _ = texture_map.remove(id);
                gl_tex
            })
            .collect()
    }

    /// Upload a new sRGB RGBA8 texture (`GL_SRGB8_ALPHA8`) to OpenGL ES 3 and register it with ImGui.
    ///
    /// Uses `SRGB8_ALPHA8` so the `OUTPUT_SRGB` shader preserves true PNG/sRGB colors without
    /// double-gamma washout.
    pub fn create_rgba(
        &mut self,
        gl: &glow::Context,
        texture_map: &mut imgui::Textures<glow::Texture>,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        Self::validate_rgba_buffer(width, height, rgba)?;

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

        match self.register_tracked(texture_map, gl_tex, width, height) {
            Ok(id) => Ok(id),
            Err(e) => {
                unsafe {
                    gl.delete_texture(gl_tex);
                }
                Err(e)
            }
        }
    }

    /// Update an existing RGBA8 texture in place (uses `tex_sub_image_2d` when dimensions match).
    pub fn update_rgba(
        &mut self,
        gl: &glow::Context,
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

    /// Delete a user-created texture from OpenGL ES 3 and remove its `TextureId`
    /// from `texture_map` so no dangling GL texture entry remains.
    pub fn destroy(
        &mut self,
        gl: &glow::Context,
        texture_map: &mut imgui::Textures<glow::Texture>,
        id: imgui::TextureId,
    ) -> bool {
        if let Some(gl_tex) = self.unregister_tracked(texture_map, id) {
            unsafe {
                gl.delete_texture(gl_tex);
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

    /// Delete every remaining user texture and remove its entry from `texture_map`
    /// while the GL context is still current.
    pub fn cleanup_all(
        &mut self,
        gl: &glow::Context,
        texture_map: &mut imgui::Textures<glow::Texture>,
    ) {
        for gl_tex in self.drain_tracked(texture_map) {
            unsafe {
                gl.delete_texture(gl_tex);
            }
        }
    }
}

/// Borrowed handle exposed inside [`crate::FrameContext`] for synchronous GPU texture ops.
pub struct TextureOps<'a> {
    gl: Option<&'a glow::Context>,
    texture_map: Option<&'a mut imgui::Textures<glow::Texture>>,
    store: &'a mut TextureStore,
}

impl<'a> TextureOps<'a> {
    pub(crate) fn new(
        gl: Option<&'a glow::Context>,
        texture_map: Option<&'a mut imgui::Textures<glow::Texture>>,
        store: &'a mut TextureStore,
    ) -> Self {
        Self {
            gl,
            texture_map,
            store,
        }
    }

    /// Create a new RGBA8 GPU texture and return its [`imgui::TextureId`].
    pub fn create_rgba(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<imgui::TextureId, String> {
        let gl = self.gl.ok_or_else(|| "Renderer is shut down".to_string())?;
        let texture_map = self
            .texture_map
            .as_deref_mut()
            .ok_or_else(|| "Renderer is shut down".to_string())?;
        self.store.create_rgba(gl, texture_map, width, height, rgba)
    }

    /// Update an existing RGBA8 GPU texture in place.
    pub fn update_rgba(
        &mut self,
        id: imgui::TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        let gl = self.gl.ok_or_else(|| "Renderer is shut down".to_string())?;
        self.store.update_rgba(gl, id, width, height, rgba)
    }

    /// Destroy a GPU texture created via [`Self::create_rgba`].
    pub fn destroy(&mut self, id: imgui::TextureId) -> bool {
        match (self.gl, self.texture_map.as_deref_mut()) {
            (Some(gl), Some(texture_map)) => self.store.destroy(gl, texture_map, id),
            _ => false,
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
    use std::num::NonZeroU32;

    #[test]
    fn validates_rgba_buffer_sizes() {
        let ok = vec![0u8; 16 * 16 * 4];
        assert_eq!(TextureStore::validate_rgba_buffer(16, 16, &ok), Ok(1024));
        assert!(TextureStore::validate_rgba_buffer(0, 16, &[]).is_err());
        assert!(TextureStore::validate_rgba_buffer(16, 16, &[0u8; 10]).is_err());
        assert!(TextureStore::validate_rgba_buffer(u32::MAX, u32::MAX, &[]).is_err());
    }

    #[test]
    fn unregister_and_drain_remove_entries_from_texture_map() {
        let mut store = TextureStore::new();
        let mut map: imgui::Textures<glow::Texture> = imgui::Textures::new();

        let tex1 = glow::NativeTexture(NonZeroU32::new(11).unwrap());
        let tex2 = glow::NativeTexture(NonZeroU32::new(22).unwrap());
        let tex3 = glow::NativeTexture(NonZeroU32::new(33).unwrap());

        let id1 = store.register_tracked(&mut map, tex1, 32, 32).unwrap();
        let id2 = store.register_tracked(&mut map, tex2, 64, 64).unwrap();
        let id3 = store.register_tracked(&mut map, tex3, 16, 16).unwrap();

        assert_eq!(store.len(), 3);
        assert_eq!(map.gl_texture(id1), Some(tex1));
        assert_eq!(map.gl_texture(id2), Some(tex2));
        assert_eq!(map.gl_texture(id3), Some(tex3));

        // Removing id2 must evict it from both TextureStore and imgui::Textures
        assert_eq!(store.unregister_tracked(&mut map, id2), Some(tex2));
        assert_eq!(store.len(), 2);
        assert_eq!(map.gl_texture(id2), None);
        assert_eq!(store.unregister_tracked(&mut map, id2), None);

        // Draining must evict all remaining entries from both
        let drained = store.drain_tracked(&mut map);
        assert_eq!(drained.len(), 2);
        assert!(store.is_empty());
        assert_eq!(map.gl_texture(id1), None);
        assert_eq!(map.gl_texture(id3), None);
    }
}
