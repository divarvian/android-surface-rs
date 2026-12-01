# Third-Party Notices

`android-surface-rs` uses or references the following open-source projects.

## Direct Dependencies

### Dear ImGui
- **Authors:** Omar Cornut and contributors
- **Repository:** https://github.com/ocornut/imgui
- **License:** MIT License
- **Usage:** Immediate-mode GUI library (compiled via `imgui-sys`).

### imgui-rs & imgui-glow-renderer
- **Authors:** Joonas Javanainen and `imgui-rs` contributors
- **Repository:** https://github.com/imgui-rs/imgui-rs
- **License:** MIT OR Apache-2.0
- **Usage:** Rust bindings for Dear ImGui and OpenGL / OpenGL ES 3 renderer backend.

### glow
- **Authors:** `grovesNL` and contributors
- **Repository:** https://github.com/grovesNL/glow
- **License:** MIT OR Apache-2.0 (also Zlib)
- **Usage:** OpenGL ES 3 loader and context wrapper.

### khronos-egl
- **Authors:** Timothée Haudebourg and contributors
- **Repository:** https://github.com/timothee-haudebourg/khronos-egl
- **License:** MIT OR Apache-2.0
- **Usage:** Dynamic EGL 1.4 bindings for `libEGL.so`.

### libloading
- **Authors:** Simonas Kazlauskas and contributors
- **Repository:** https://github.com/nagisa/rust_libloading
- **License:** ISC License
- **Usage:** Dynamic shared library loading (`dlopen` / `dlsym`) for `libgui.so`, `libutils.so`, and `libEGL.so`.

### libc
- **Authors:** The Rust Project Developers
- **Repository:** https://github.com/rust-lang/libc
- **License:** MIT OR Apache-2.0
- **Usage:** FFI bindings for Linux and Android Bionic system calls.

## Platform & Community References

### Android Open Source Project (AOSP): SurfaceFlinger & `libgui`
- **Repository:** https://android.googlesource.com/platform/frameworks/native/
- **License:** Apache License 2.0
- **Usage:** Android compositor (`SurfaceComposerClient`, `SurfaceControl`, `ANativeWindow`, `ui::DisplayState`).

### Linux Kernel Input Subsystem (`evdev` & `uinput`)
- **Repository:** https://www.kernel.org/
- **License:** GPL-2.0 (userspace UAPI headers under Linux-syscall-note)
- **Usage:** Multi-Touch Protocol Type B (`/dev/input/event*`) and virtual touch device (`/dev/uinput`).

### `ANativeWindowCreator` Community
- **Usage:** Reference for per-version Android 8-16+ `libgui.so` / `libutils.so` symbol patching.
