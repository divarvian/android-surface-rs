# android-surface-rs

[![CI](https://github.com/divarvian/android-surface-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/divarvian/android-surface-rs/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Target](https://img.shields.io/badge/target-aarch64%20%7C%20armv7-green.svg)](#building)

An Android floating Dear ImGui overlay library and standalone binary written in Rust (~798 KB stripped for `arm64`, ~668 KB for `armv7`).

It connects directly to Android's SurfaceFlinger (`libgui.so` / `libutils.so`), renders with EGL 1.4 and OpenGL ES 3 (`glow`), and routes multi-touch input through `/dev/uinput` without an APK or Java SDK.

## Screenshot

<p align="center">
  <img src="docs/screenshots/potrait.png" alt="android-surface overlay in portrait mode" width="280" />
</p>

## Features

- **Square Surface Rotation (`M x M`)**: Creates one SurfaceFlinger and EGL surface sized to `max(width, height)`. Rotating between portrait and landscape updates the viewport and touch coordinates without destroying or recreating the surface or ImGui state. Display orientation is polled every 250 ms using a cached Binder display token.
- **Multi-Touch `/dev/uinput` Pass-Through (MT Protocol Type B)**: Grabs physical touch devices once, hit-tests active ImGui rectangles in the input thread, and forwards non-UI fingers (up to 8 physical slots) to Android's InputReader.
  - Touches on overlay windows do not bleed through to the app underneath.
  - 4-state pointer handling (`Idle -> Hovering -> Pressed -> Released -> Idle`) with fast-tap latching so collapse buttons, tabs, checkboxes, and sliders respond on the first tap.
  - Falls back to passive read-only mode if `/dev/uinput` is unavailable.
- **Non-Blocking Touch Injection (`TouchInjector`)**: Thread-safe `tap`, cubic-eased `swipe`, and low-level `touch_down` / `touch_move` / `touch_up` running on dedicated virtual slots (`8..10`) with automatic coordinate rotation.
- **Android 8 to 17+ Support**: Per-version C++ symbol patching for `SurfaceComposerClient`, `LayerMetadata`, `Transaction`, and `SurfaceControl`, with AArch64 `sret` (`x8`) ABI handling and proper `RefBase::decStrong` cleanup.
- **System, Unicode, and Custom TTF Fonts**: Loads `/system/fonts/Roboto-Regular.ttf` by default (falling back to `RobotoStatic-Regular.ttf`, `NotoSans-Regular.ttf`, `DroidSans.ttf`, then ImGui's built-in font) with 0 KB added to the binary. Supports `FontGlyphPreset` (`Ascii`, `ExtendedUnicode`, `ExtendedUnicodeWithCjk`) with automatic Android system fallback merging, optional `cjk_fallback_ttf`, `FontSourceConfig::FromFile`, and `FontSourceConfig::FromBytes`.
- **Smart Idle FPS**: Drops to a lower FPS cap (default `15` FPS after 2 s without UI touch) and wakes immediately on touch, rotation, setting changes, or `ctx.keep_awake()`.
- **RGBA8 Texture API and Background `HudCanvas`**: Synchronous GPU texture uploads (`ctx.create_rgba_texture`, `ctx.update_rgba_texture`, `ctx.destroy_texture`) with no extra crates, plus clipped background HUD primitives (`fps_badge`, `crosshair`, `corner_box`, `text_outlined`, `line`, `rect`, `circle`, `triangle_filled`, `arc`, `image`, `image_rounded_uv`).
- **Auto Hit-Test Multi-Window and Popups**: `collapsible_window()`, `combo_box()`, `popup()`, and `ctx.register_current_window(ui)` register interactive hit rectangles automatically every frame, including collapsed title bars and open dropdowns.
- **Live Themes and Config Persistence**: Runtime theme switching (`DarkViolet`, `CyberCyan`, `NordDark`, `CrimsonDark`, or custom `ThemePalette`) and atomic `key = value` persistence via `ConfigStore`.
- **Live Privacy Flags**: Updates `FLAG_SECURE` and skip-screenshot flags via `SurfaceComposerClient::Transaction::setFlags` on Android 12+, falling back to an `EGLSurface` swap on older versions.
- **Graceful Shutdown**: Async-signal-safe `SIGINT` / `SIGTERM` handling releases touch grabs, destroys `/dev/uinput`, tears down GL before EGL, and disconnects SurfaceFlinger surfaces cleanly.

## Architecture

```text
SurfaceComposerClient (libgui.so / libutils.so via dlsym, cached display_token)
        | creates single M x M square *mut ANativeWindow
        v
Renderer (EGL 1.4 + OpenGL ES 3 + glow + imgui-glow-renderer)
        | io.display_size = [M, M] -> top-left 1:1 with SurfaceFlinger
        v
OverlayApp Loop (250ms rotation check + FrameLimiter + SIGINT/SIGTERM)
        ^                                      |
        | 4-state pointer machine              | active UiRects + orientation
        |                                      v
InputManager (/dev/input/event* batch poll + per-slot hit-test)
        | non-UI fingers (slots 0..8) + injected gestures (slots 8..10)
        v
/dev/uinput Virtual Touchscreen (MT Protocol Type B, single-syscall write)
```

## Android Version Compatibility

| Android Version | Symbol Patching | Display Query API | Status |
| :---: | :--- | :--- | :---: |
| **8 - 9** | `createSurface` legacy (`Ejj` / `Eii`) | `getBuiltInDisplay` + `getDisplayInfo` | Supported |
| **10 - 11** | `SurfaceControl*` parent + `const getSurface` | `getInternalDisplayToken` + `getDisplayInfo` / `getDisplayState` | Supported |
| **12 - 13** | `IBinder` parent + `Transaction::setTrustedOverlay` | `getInternalDisplayToken` + `getDisplayState` | Supported |
| **14 - 17+** | `android::gui::LayerMetadata` + `apply(bool, bool)` | `getPhysicalDisplayIds` + `getPhysicalDisplayToken` + `getDisplayState` | Supported |

## Library Usage

Add `android-surface` to `Cargo.toml`:

```toml
[dependencies]
android-surface = { git = "https://github.com/divarvian/android-surface-rs.git" }
```

Minimal example (see also [`examples/minimal.rs`](examples/minimal.rs), [`examples/hud.rs`](examples/hud.rs), [`examples/multi_window.rs`](examples/multi_window.rs), and [`examples/touch_inject.rs`](examples/touch_inject.rs)):

```rust
use android_surface::{collapsible_window, OverlayApp, OverlayConfig, WindowLayoutState};

fn main() -> Result<(), String> {
    let mut layout = WindowLayoutState::default();
    let mut counter: u32 = 0;

    OverlayApp::run(OverlayConfig::default(), |ui, ctx| {
        collapsible_window(ui, "Minimal Overlay", &mut layout, ctx, |ctx| {
            ui.text(format!(
                "Display: {}x{} ({} deg)",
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

## Building

### Prerequisites

- Rust toolchain (`rustup target add aarch64-linux-android` and/or `armv7-linux-androideabi`)
- Android NDK with API 29+ toolchain (auto-detected via `ANDROID_NDK_ROOT`, `ANDROID_NDK_HOME`, `ANDROID_NDK_LATEST_HOME`, or `~/Android/Sdk/ndk/*`)

### Build for Android (`arm64` & `armv7`)

```bash
# Stripped 64-bit release binary (default: aarch64-linux-android)
./build.sh --release

# Stripped 32-bit ARM release binary (armv7-linux-androideabi)
./build.sh --arch armv7 --release

# Debug binary (enables log_d! diagnostics in logcat)
./build.sh --debug

# Optional UPX compression (off by default for Android 12+ W^X compatibility)
./build.sh --release --upx
```

### Automated GitHub Releases

Pushing a version tag (`git tag v0.5.0 && git push origin v0.5.0`) runs `.github/workflows/release.yml` to verify host tests, build `android-surface-aarch64` and `android-surface-armv7`, generate `SHA256SUMS.txt`, and create a GitHub Release.

### Run Host Unit Tests

```bash
cargo test --target x86_64-unknown-linux-gnu
```

## Deploying to an Android Device

> Direct SurfaceFlinger access and `/dev/input` / `/dev/uinput` require root (`su`) or privileged shell permissions.

```bash
adb push target/aarch64-linux-android/release/android-surface /data/local/tmp/android-surface
adb shell chmod +x /data/local/tmp/android-surface
adb shell su -c /data/local/tmp/android-surface
```

View logs:

```bash
adb logcat -s AndroidSurface
```

## Contributing

Bug reports (especially Android ROM/version-specific `libgui.so` symbol differences) and pull requests are welcome.

Before opening a PR, run:

```bash
cargo fmt --check
cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
cargo test --target x86_64-unknown-linux-gnu
```

See [CHANGELOG.md](CHANGELOG.md) for release history.

## Credits

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for full license notices.

- [Dear ImGui](https://github.com/ocornut/imgui) by Omar Cornut and contributors (MIT)
- [imgui-rs](https://github.com/imgui-rs/imgui-rs) and `imgui-glow-renderer` by Joonas Javanainen and contributors (MIT / Apache-2.0)
- [glow](https://github.com/grovesNL/glow) (MIT / Apache-2.0)
- [khronos-egl](https://github.com/timothee-haudebourg/khronos-egl) (MIT / Apache-2.0)
- [libloading](https://github.com/nagisa/rust_libloading) (ISC) and [libc](https://github.com/rust-lang/libc) (MIT / Apache-2.0)
- [Android Open Source Project (AOSP)](https://android.googlesource.com/platform/frameworks/native/) (Apache-2.0) and the `ANativeWindowCreator` community for per-version SurfaceFlinger symbol research
- Linux kernel `evdev` and `uinput` input subsystem

## License

Dual-licensed under either:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
