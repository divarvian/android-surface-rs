//! EGL 1.4 + OpenGL ES 3 context lifecycle wrapper.

#![allow(dead_code)]

use khronos_egl as egl;
use std::ffi::c_void;

pub use crate::window::ANativeWindow;

#[cfg(target_os = "android")]
extern "C" {
    fn ANativeWindow_setBuffersGeometry(
        window: *mut ANativeWindow,
        width: i32,
        height: i32,
        format: i32,
    ) -> i32;
}

#[cfg(not(target_os = "android"))]
#[allow(non_snake_case)]
unsafe fn ANativeWindow_setBuffersGeometry(
    _window: *mut ANativeWindow,
    _width: i32,
    _height: i32,
    _format: i32,
) -> i32 {
    0
}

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
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(window: *mut ANativeWindow) -> Result<Self, String> {
        if window.is_null() {
            return Err("ANativeWindow pointer is null".into());
        }
        crate::log_d!("[EGL] new() window={:p}", window);

        let lib = unsafe { libloading::Library::new("libEGL.so") }
            .map_err(|e| format!("Failed to load libEGL.so: {}", e))?;

        let instance = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required_from(lib) }
            .map_err(|e| format!("Failed to load EGL 1.4 symbols: {}", e))?;

        let display = unsafe { instance.get_display(egl::DEFAULT_DISPLAY) }
            .ok_or_else(|| "eglGetDisplay(EGL_DEFAULT_DISPLAY) returned null".to_string())?;

        instance
            .initialize(display)
            .map_err(|e| format!("eglInitialize failed: {:?}", e))?;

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

        let config = instance
            .choose_first_config(display, &attrib_list)
            .map_err(|e| format!("eglChooseConfig failed: {:?}", e))?
            .ok_or_else(|| "No matching EGL config found".to_string())?;

        let format = instance
            .get_config_attrib(display, config, egl::NATIVE_VISUAL_ID)
            .map_err(|e| format!("eglGetConfigAttrib failed: {:?}", e))?;

        unsafe {
            ANativeWindow_setBuffersGeometry(window, 0, 0, format);
        }

        let context_attrib_list = [egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE];
        let context = instance
            .create_context(display, config, None, &context_attrib_list)
            .map_err(|e| format!("eglCreateContext failed: {:?}", e))?;

        let surface =
            unsafe { instance.create_window_surface(display, config, window as *mut c_void, None) }
                .map_err(|e| format!("eglCreateWindowSurface failed: {:?}", e))?;

        instance
            .make_current(display, Some(surface), Some(surface), Some(context))
            .map_err(|e| format!("eglMakeCurrent failed: {:?}", e))?;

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

    /// Swap the underlying `EGLSurface` to a new `ANativeWindow` while preserving
    /// the OpenGL ES 3 `EGLContext` (shaders, textures, font atlas stay intact).
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn update_surface(&mut self, window: *mut ANativeWindow) -> Result<(), String> {
        if window.is_null() {
            return Err("ANativeWindow pointer is null".into());
        }
        if self.is_shutdown {
            return Err("EglContext already shut down".into());
        }

        self.instance
            .make_current(self.display, None, None, None)
            .map_err(|e| format!("eglMakeCurrent(none) failed: {:?}", e))?;

        self.instance
            .destroy_surface(self.display, self.surface)
            .map_err(|e| format!("eglDestroySurface failed: {:?}", e))?;

        let format = self
            .instance
            .get_config_attrib(self.display, self.config, egl::NATIVE_VISUAL_ID)
            .map_err(|e| format!("eglGetConfigAttrib failed: {:?}", e))?;

        unsafe {
            ANativeWindow_setBuffersGeometry(window, 0, 0, format);
        }

        let new_surface = unsafe {
            self.instance.create_window_surface(
                self.display,
                self.config,
                window as *mut c_void,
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
        let _ = self.instance.destroy_surface(self.display, self.surface);
        let _ = self.instance.terminate(self.display);
    }
}

impl Drop for EglContext {
    fn drop(&mut self) {
        self.shutdown();
    }
}
