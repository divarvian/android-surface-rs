# android-surface-rs

[![CI](https://github.com/divarvian/android-surface-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/divarvian/android-surface-rs/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Target](https://img.shields.io/badge/target-aarch64--linux--android-green.svg)](#building)

A lightweight, zero-lag Android floating **Dear ImGui** overlay engine written in Rust — available both as a reusable Rust library (`android-surface`) and a ready-to-run standalone binary (~735 KB stripped).

It talks directly to Android's **SurfaceFlinger** (`libgui.so` / `libutils.so`), renders with **EGL 1.4 + OpenGL ES 3 + `glow`**, and handles multi-touch via **`/dev/uinput` pass-through** without needing an APK or Android Java SDK.

---

## Screenshots

> Add on-device captures under `docs/screenshots/` to showcase portrait, landscape, collapsed title bar, and theme presets:
>
> <!--
> | Portrait | Landscape | Collapsed & HUD |
> | :---: | :---: | :---: |
> | ![Portrait](docs/screenshots/portrait.png) | ![Landscape](docs/screenshots/landscape.png) | ![Collapsed](docs/screenshots/collapsed.png) |
> -->

---

## Features

- **Zero-Lag Square Surface Rotation (`M × M`)**
  Creates a single SurfaceFlinger + EGL surface sized to `max(width, height)`. Rotating portrait ↔ landscape requires **zero surface destruction, zero EGL teardown, and zero ImGui state reset**, while display orientation is polled leak-free every 250 ms via a cached Binder display token.
- **Multi-Touch `/dev/uinput` Pass-Through (MT Protocol Type B)**
  Grabs physical touch devices once, hit-tests active ImGui window rectangles directly inside the input thread, and forwards all non-UI multi-touch gestures (up to 10 fingers with stable virtual slots) cleanly to Android's InputReader:
  - **Zero bleed-through** when tapping overlay controls
  - **Zero stuck fingers** on lift, rotation, or crash/signal exit
  - **4-state ImGui pointer machine** (`Idle → Hovering → Pressed → Released → Idle`) with fast-tap latching so collapse arrows, tabs, checkboxes, and sliders respond on the very first tap
  - Automatic **passive read-only fallback** if `/dev/uinput` is unavailable
- **Android 8 – 17+ Compatibility**
  Per-version C++ mangled symbol patching for `SurfaceComposerClient`, `LayerMetadata`, `Transaction`, and `SurfaceControl`, with proper AArch64 `sret` (`x8`) ABI handling and leak-free `RefBase::decStrong` teardown.
- **Crisp Android System & Custom TTF Fonts (0 KB Bloat)**
  Automatically loads `/system/fonts/Roboto-Regular.ttf` (with `NotoSans` / `DroidSans` → ImGui built-in fallback) at native high-DPI pixel sizes, plus `FontSourceConfig::FromFile` and `FontSourceConfig::FromBytes` for custom TTF/OTF fonts.
- **Smart Idle FPS Power Saving**
  Automatically throttles rendering (default `Some(15)` FPS after 2 s without UI touch) and wakes instantaneously on touch, rotation, privacy toggles, or `ctx.keep_awake()` for real-time HUD animations.
- **Synchronous RGBA8 Texture API & Fullscreen `HudCanvas`**
  Zero-dependency GPU texture uploads (`ctx.create_rgba_texture`, `ctx.update_rgba_texture`, `ctx.destroy_texture` with automatic cleanup on drop) and a clipped fullscreen background HUD helper (`ctx.hud(ui)`: `fps_badge`, `crosshair`, `corner_box`, `text_outlined`, `line`, `rect`, `circle`, `image`).
- **Auto Hit-Test Multi-Window & Popups**
  `collapsible_window()`, `combo_box()`, `popup()`, and `ctx.register_current_window(ui)` automatically collect hit-test regions every frame (even when collapsed or when dropdown popups extend outside the parent window) — no manual `Vec<UiRect>` boilerplate.
- **Live Theme Presets & Zero-Dep Config Persistence**
  Switch cleanly between `DarkViolet`, `CyberCyan`, `NordDark`, and `CrimsonDark` (or custom `ThemePalette`) at runtime without layout rescaling, and persist settings atomically with `ConfigStore` (`key = value`, zero `serde`/`toml` bloat).
- **Non-Blocking Touch Simulation / Gesture Injection (`TouchInjector`)**
  Thread-safe, orientation-aware touch injection (`tap`, cubic-eased `swipe`, and low-level `touch_down` / `touch_move` / `touch_up`) running on dedicated `/dev/uinput` virtual slots (`8..10`) so injected gestures never collide with real human fingers (`slots 0..8`).
- **Live Privacy Controls (`Transaction::setFlags` + Fallback)**
  Updates `FLAG_SECURE` (*Hide from Recording*) and *Streamer Mode* instantaneously via `SurfaceComposerClient::Transaction::setFlags` on Android 12+ (with automatic `EGLSurface` swap fallback on older versions, preserving shaders, textures, and UI state).
- **Graceful Cleanup**
  Async-signal-safe `SIGINT` / `SIGTERM` handler guarantees touch ungrab, `/dev/uinput` destruction, GL/EGL teardown (GL resources dropped strictly before `eglDestroyContext`), and SurfaceFlinger cleanup.

---

## Architecture

```text
SurfaceComposerClient (libgui.so / libutils.so via dlsym, cached display_token)
        │  creates single M × M square *mut ANativeWindow
        ▼
Renderer (EGL 1.4 + OpenGL ES 3 + glow + imgui-glow-renderer)
        │  io.display_size = [M, M] -> top-left 1:1 with SurfaceFlinger
        ▼
OverlayApp Loop (250ms rotation check + FrameLimiter + SIGINT/SIGTERM)
        ▲                                      │
        │ 4-state pointer machine              │ active UiRects + orientation
        │                                      ▼
InputManager (/dev/input/event* batch poll + per-slot hit-test)
        │  non-UI multi-touch fingers (stable virtual slots)
        ▼
/dev/uinput Virtual Touchscreen (MT Protocol Type B, single-syscall write)
```

---

## Android Version Compatibility

| Android Version | Symbol Patching | Display Query API | Status |
| :---: | :--- | :--- | :---: |
| **8 – 9** | `createSurface` legacy (`Ejj` / `Eii`) | `getBuiltInDisplay` + `getDisplayInfo` | Supported |
| **10 – 11** | `SurfaceControl*` parent + `const getSurface` | `getInternalDisplayToken` + `getDisplayInfo` / `getDisplayState` | Supported |
| **12 – 13** | `IBinder` parent + `Transaction::setTrustedOverlay` | `getInternalDisplayToken` + `getDisplayState` | Supported |
| **14 – 17+** | `android::gui::LayerMetadata` + `apply(bool, bool)` | `getPhysicalDisplayIds` + `getPhysicalDisplayToken` + `getDisplayState` | Supported |

---

## Library Usage

Add `android-surface` to your `Cargo.toml`:

```toml
[dependencies]
android-surface = { git = "https://github.com/divarvian/android-surface-rs.git" }
```

Create a floating overlay in ~20 lines of Rust (see [`examples/minimal.rs`](examples/minimal.rs), [`examples/hud.rs`](examples/hud.rs), [`examples/multi_window.rs`](examples/multi_window.rs), and [`examples/touch_inject.rs`](examples/touch_inject.rs)):

```rust
use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};

fn main() -> Result<(), String> {
    let mut layout = WindowLayoutState::default();
    let mut counter: u32 = 0;

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        collapsible_window(ui, "Minimal Overlay", &mut layout, ctx, |ctx| {
            ui.text(format!(
                "Display: {}x{} ({}°)",
                ctx.width,
                ctx.height,
                ctx.orientation * 90
            ));
            if ui.button(format!("Clicks: {}", counter)) {
                counter += 1;
            }
            ui.same_line();
            if ui.button("Exit") {
                ctx.running = false;
            }
        });
    })
}
```

---

## Building

### Prerequisites
- Rust toolchain with `aarch64-linux-android` target (`rustup target add aarch64-linux-android`)
- Android NDK (API 29+ toolchain, auto-detected via `ANDROID_NDK_ROOT`, `ANDROID_NDK_HOME`, `ANDROID_NDK_LATEST_HOME`, or `~/Android/Sdk/ndk/*`)

### Build for Android (`arm64` & `armv7`)

```bash
# Optimized stripped 64-bit release binary (default: aarch64-linux-android)
./build.sh --release

# 32-bit ARM release binary (armv7-linux-androideabi)
./build.sh --arch armv7 --release

# Debug binary (enables log_d! diagnostics in logcat)
./build.sh --debug

# Optional UPX compression (opt-in; off by default for Android 12+ W^X safety)
./build.sh --release --upx
```

### Automated GitHub Releases

Pushing a semantic version tag (`git tag v0.5.0 && git push origin v0.5.0`) automatically triggers `.github/workflows/release.yml` to run host unit tests, cross-compile both `android-surface-aarch64` and `android-surface-armv7`, generate `SHA256SUMS.txt`, and publish a GitHub Release.

### Run Host Unit Tests

Pure logic (4-orientation touch rotation, non-zero axis bounds, virtual coordinate scaling, UI rect hit-testing, 4-state touch pointer machine, Linux `uinput` ABI sizes/ioctls, Android version parsing, window rotation clamping, `FrameLimiter`) can be tested directly on Linux x86_64:

```bash
cargo test --target x86_64-unknown-linux-gnu
```

---

## Deploying to an Android Device

> **Note:** Direct SurfaceFlinger access and `/dev/input` / `/dev/uinput` require **root (`su`)** or privileged shell access on the target device.

```bash
adb push target/aarch64-linux-android/release/android-surface /data/local/tmp/android-surface
adb shell chmod +x /data/local/tmp/android-surface
adb shell su -c /data/local/tmp/android-surface
```

View logs in real time:

```bash
adb logcat -s AndroidSurface
```

---

## Contributing

Contributions, bug reports (especially Android ROM/version-specific `libgui.so` symbols), and pull requests are welcome!

Before opening a PR, please make sure formatting, lints, and host tests pass:

```bash
cargo fmt --check
cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
cargo test --target x86_64-unknown-linux-gnu
```

See [CHANGELOG.md](CHANGELOG.md) for version history.

---

## Credits & Acknowledgments

`android-surface-rs` builds on the shoulders of outstanding open-source projects and community work (see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for full details):

- **[Dear ImGui](https://github.com/ocornut/imgui)** by Omar Cornut & contributors (*MIT*) — the immediate-mode GUI engine powering all windows, widgets, and draw lists.
- **[imgui-rs](https://github.com/imgui-rs/imgui-rs) & `imgui-glow-renderer`** by Joonas Javanainen & contributors (*MIT / Apache-2.0*) — safe Rust bindings and OpenGL ES 3 renderer backend.
- **[glow](https://github.com/grovesNL/glow)** (*MIT / Apache-2.0*) — lightweight OpenGL ES 3 loader and context wrapper.
- **[khronos-egl](https://github.com/timothee-haudebourg/khronos-egl)** (*MIT / Apache-2.0*) — dynamic EGL 1.4 bindings.
- **[libloading](https://github.com/nagisa/rust_libloading)** (*ISC*) & **[libc](https://github.com/rust-lang/libc)** (*MIT / Apache-2.0*) — dynamic library loading and Linux/Bionic syscall FFI.
- **[Android Open Source Project (AOSP)](https://android.googlesource.com/platform/frameworks/native/)** (*Apache-2.0*) & the **`ANativeWindowCreator` community** — SurfaceFlinger compositor architecture and per-version Android 8–16+ `libgui.so` symbol research.
- **Linux Kernel `evdev` & `uinput`** — Multi-Touch Protocol Type B and virtual touch input subsystem.

---

## License

Dual-licensed under either:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
