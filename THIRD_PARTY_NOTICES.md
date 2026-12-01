# Third-Party Notices & Open-Source Attributions

`android-surface-rs` is made possible by the following open-source projects,
libraries, and community references. We gratefully acknowledge their authors and
contributors.

---

## Direct Dependencies

### Dear ImGui
- **Author:** Omar Cornut and contributors
- **Repository:** https://github.com/ocornut/imgui
- **License:** MIT License
- **Role:** Immediate-mode graphical user interface library (compiled via `imgui-sys`).

### imgui-rs & imgui-glow-renderer
- **Authors:** Joonas Javanainen and `imgui-rs` contributors
- **Repository:** https://github.com/imgui-rs/imgui-rs
- **License:** Dual-licensed under MIT or Apache-2.0
- **Role:** Safe Rust bindings for Dear ImGui and OpenGL / OpenGL ES 3 rendering backend (`AutoRenderer`).

### glow (GL on Whatever)
- **Authors:** `grovesNL` and contributors
- **Repository:** https://github.com/grovesNL/glow
- **License:** Dual-licensed under MIT or Apache-2.0 (also Zlib)
- **Role:** Lightweight OpenGL ES 3 function loader and context wrapper.

### khronos-egl
- **Author:** Timothée Haudebourg and contributors
- **Repository:** https://github.com/timothee-haudebourg/khronos-egl
- **License:** Dual-licensed under MIT or Apache-2.0
- **Role:** Dynamic EGL 1.4 bindings for `libEGL.so`.

### libloading
- **Author:** Simonas Kazlauskas and contributors
- **Repository:** https://github.com/nagisa/rust_libloading
- **License:** ISC License
- **Role:** Dynamic shared library loading (`dlopen` / `dlsym`) for Android's `libgui.so`, `libutils.so`, and `libEGL.so`.

### libc
- **Authors:** The Rust Project Developers
- **Repository:** https://github.com/rust-lang/libc
- **License:** Dual-licensed under MIT or Apache-2.0
- **Role:** Raw FFI bindings to Linux / Android Bionic system calls (`poll`, `ioctl`, `sigaction`, `pipe`, `clock_gettime`).

---

## Platform & Community References

### Android Open Source Project (AOSP) — SurfaceFlinger & `libgui`
- **Repository:** https://android.googlesource.com/platform/frameworks/native/
- **License:** Apache License 2.0
- **Role:** Underlying Android compositor (`SurfaceComposerClient`, `SurfaceControl`, `ANativeWindow`, `ui::DisplayState`).

### Linux Kernel Input Subsystem (`evdev` & `uinput`)
- **Repository:** https://www.kernel.org/
- **License:** GPL-2.0 (Userspace ABI headers under Linux-syscall-note)
- **Role:** Multi-Touch Protocol Type B (`/dev/input/event*`) and virtual touch injection (`/dev/uinput`).

### `ANativeWindowCreator` Community
- **Role:** Inspired the per-version Android 8–16+ `libgui.so` / `libutils.so` symbol-patching approach for creating standalone native overlay surfaces without the Android Java SDK.
