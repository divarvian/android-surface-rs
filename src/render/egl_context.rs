//! EGL 1.4 + OpenGL ES 3 context lifecycle wrapper.

use khronos_egl as egl;
use std::ffi::c_void;

use crate::window::surface_composer::set_native_window_buffers_geometry;
pub use crate::window::{ANativeWindow, NativeWindowHandle};

const EGL_OPENGL_ES3_BIT: i32 = 0x00000040;

pub struct EglContext {
    instance: egl::DynamicInstance<egl::EGL1_4>,
    display: egl::Display,
    surface: egl::Surface,
    context: egl::Context,
    config: egl::Config,
    is_shutdown: bool,
}

impl EglContext {
    pub fn new(window: NativeWindowHandle) -> Result<Self, String> {
        crate::log_d!("[EGL] new() window={:p}", window.as_ptr());

        let lib = unsafe { libloading::Library::new("libEGL.so") }
            .map_err(|e| format!("Failed to load libEGL.so: {}", e))?;

        let instance = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required_from(lib) }
            .map_err(|e| format!("Failed to load EGL 1.4 symbols: {}", e))?;

        let display = unsafe { instance.get_display(egl::DEFAULT_DISPLAY) }
            .ok_or_else(|| "eglGetDisplay(EGL_DEFAULT_DISPLAY) returned null".to_string())?;

        instance
            .initialize(display)
            .map_err(|e| format!("eglInitialize failed: {:?}", e))?;

        let cleanup_display = |inst: &egl::DynamicInstance<egl::EGL1_4>| {
            let _ = inst.terminate(display);
        };

        let attrib_list = [
            egl::BLUE_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::RED_SIZE,
            8,
            egl::ALPHA_SIZE,
            8,
            egl::DEPTH_SIZE,
            16,
            egl::RENDERABLE_TYPE,
            EGL_OPENGL_ES3_BIT,
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::NONE,
        ];

        let config = match instance.choose_first_config(display, &attrib_list) {
            Ok(Some(cfg)) => cfg,
            Ok(None) => {
                cleanup_display(&instance);
                return Err("No matching EGL config found".to_string());
            }
            Err(e) => {
                cleanup_display(&instance);
                return Err(format!("eglChooseConfig failed: {:?}", e));
            }
        };

        let format = match instance.get_config_attrib(display, config, egl::NATIVE_VISUAL_ID) {
            Ok(fmt) => fmt,
            Err(e) => {
                cleanup_display(&instance);
                return Err(format!("eglGetConfigAttrib failed: {:?}", e));
            }
        };

        unsafe {
            set_native_window_buffers_geometry(window, 0, 0, format);
        }

        let context_attrib_list = [egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE];
        let context = match instance.create_context(display, config, None, &context_attrib_list) {
            Ok(ctx) => ctx,
            Err(e) => {
                cleanup_display(&instance);
                return Err(format!("eglCreateContext failed: {:?}", e));
            }
        };

        let surface = match unsafe {
            instance.create_window_surface(display, config, window.as_ptr() as *mut c_void, None)
        } {
            Ok(surf) => surf,
            Err(e) => {
                let _ = instance.destroy_context(display, context);
                cleanup_display(&instance);
                return Err(format!("eglCreateWindowSurface failed: {:?}", e));
            }
        };

        if let Err(e) = instance.make_current(display, Some(surface), Some(surface), Some(context))
        {
            let _ = instance.destroy_surface(display, surface);
            let _ = instance.destroy_context(display, context);
            cleanup_display(&instance);
            return Err(format!("eglMakeCurrent failed: {:?}", e));
        }

        crate::log_d!("[EGL] context & surface ready (format={})", format);

        Ok(Self {
            instance,
            display,
            surface,
            context,
            config,
            is_shutdown: false,
        })
    }

    /// Swap the underlying `EGLSurface` to a new [`NativeWindowHandle`] while preserving
    /// the OpenGL ES 3 `EGLContext` (shaders, textures, font atlas stay intact).
    pub fn update_surface(&mut self, window: NativeWindowHandle) -> Result<(), String> {
        if self.is_shutdown {
            return Err("EglContext already shut down".into());
        }

        self.instance
            .make_current(self.display, None, None, None)
            .map_err(|e| format!("eglMakeCurrent(none) failed: {:?}", e))?;

        if self.surface.as_ptr() != egl::NO_SURFACE {
            let old_surface = self.surface;
            // Clear handle immediately so a subsequent error never double-destroys on Drop.
            self.surface = unsafe { egl::Surface::from_ptr(egl::NO_SURFACE) };
            self.instance
                .destroy_surface(self.display, old_surface)
                .map_err(|e| format!("eglDestroySurface failed: {:?}", e))?;
        }

        let format = self
            .instance
            .get_config_attrib(self.display, self.config, egl::NATIVE_VISUAL_ID)
            .map_err(|e| format!("eglGetConfigAttrib failed: {:?}", e))?;

        unsafe {
            set_native_window_buffers_geometry(window, 0, 0, format);
        }

        let new_surface = unsafe {
            self.instance.create_window_surface(
                self.display,
                self.config,
                window.as_ptr() as *mut c_void,
                None,
            )
        }
        .map_err(|e| format!("eglCreateWindowSurface failed: {:?}", e))?;

        self.surface = new_surface;

        self.instance
            .make_current(
                self.display,
                Some(self.surface),
                Some(self.surface),
                Some(self.context),
            )
            .map_err(|e| format!("eglMakeCurrent failed: {:?}", e))?;

        Ok(())
    }

    pub fn make_current(&self) -> Result<(), String> {
        if self.is_shutdown {
            return Err("EglContext already shut down".into());
        }
        if self.surface.as_ptr() == egl::NO_SURFACE {
            return Err("EglContext has no active surface".into());
        }
        self.instance
            .make_current(
                self.display,
                Some(self.surface),
                Some(self.surface),
                Some(self.context),
            )
            .map_err(|e| format!("eglMakeCurrent failed: {:?}", e))
    }

    pub fn swap_buffers(&self) -> Result<(), String> {
        if self.is_shutdown {
            return Err("EglContext already shut down".into());
        }
        if self.surface.as_ptr() == egl::NO_SURFACE {
            return Err("EglContext has no active surface".into());
        }
        self.instance
            .swap_buffers(self.display, self.surface)
            .map_err(|e| format!("eglSwapBuffers failed: {:?}", e))
    }

    pub fn get_proc_address(&self, name: &str) -> *const c_void {
        self.instance
            .get_proc_address(name)
            .map_or(std::ptr::null(), |p| p as *const c_void)
    }

    /// Idempotent EGL teardown. Call AFTER destroying any OpenGL objects!
    pub fn shutdown(&mut self) {
        if self.is_shutdown {
            return;
        }
        self.is_shutdown = true;
        let _ = self.instance.make_current(self.display, None, None, None);
        let _ = self.instance.destroy_context(self.display, self.context);
        if self.surface.as_ptr() != egl::NO_SURFACE {
            let surf = self.surface;
            self.surface = unsafe { egl::Surface::from_ptr(egl::NO_SURFACE) };
            let _ = self.instance.destroy_surface(self.display, surf);
        }
        let _ = self.instance.terminate(self.display);
    }
}

impl Drop for EglContext {
    fn drop(&mut self) {
        self.shutdown();
    }
}
