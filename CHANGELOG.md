# Changelog

All notable changes to `android-surface-rs` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.5.0] - 2026-12-01

### Added
- **Non-blocking Touch Injection (`TouchInjector`)**: thread-safe, orientation-aware `/dev/uinput` gesture injection (`tap`, cubic-eased `swipe`, and low-level `touch_down` / `touch_move` / `touch_up` / `release_all`) running on dedicated virtual slots (`8..10`) so real physical fingers (`0..8`) never collide.
- **Inverse Coordinate Rotation (`screen_to_virtual`)**: exact inverse of `raw_to_screen` across all 4 Android orientations (`0°`, `90°`, `180°`, `270°`), verified with round-trip unit tests.
- **Live `SurfaceComposerClient::Transaction::setFlags`**: instant zero-flicker toggling of `FLAG_SECURE` (`0x80`) and skip-screenshot (`0x40`) on Android 12+, with automatic `EGLSurface` swap fallback on older versions.
- **32-bit Android (`armv7-linux-androideabi`) support**: added `--arch arm64|armv7` in `build.sh`, linker flags in `.cargo/config.toml`, and matrix builds in CI.
- **Automated GitHub Releases (`.github/workflows/release.yml`)**: pushing `v*` tags runs host unit tests, cross-compiles `android-surface-aarch64` & `android-surface-armv7`, generates `SHA256SUMS.txt`, and publishes a GitHub Release.
- New example: [`examples/touch_inject.rs`](examples/touch_inject.rs).

---

## [0.4.0] - 2026-12-01

### Added
- **Auto Hit-Test Multi-Window & Popups**: `collapsible_window()`, `combo_box()`, `popup()`, and `ctx.register_current_window(ui)` automatically collect interactive touch hit-test rectangles every frame (including collapsed title bars and open dropdown menus).
- **Live Theme Presets**: `ThemePreset` (`DarkViolet`, `CyberCyan`, `NordDark`, `CrimsonDark`) and custom `ThemePalette` switchable live at runtime without double-scaling layout sizes.
- **Zero-Dependency Config Persistence (`ConfigStore`)**: atomic `key = value` persistence (`/data/local/tmp/android-surface.conf`) with auto-save and `Reset Defaults`.
- **Open-Source Attribution**: added [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md), README credits, and About tab acknowledgments.
- New example: [`examples/multi_window.rs`](examples/multi_window.rs).

### Changed
- **Breaking**: simplified `OverlayApp::run` callback return type from `Vec<UiRect>` to `()` because hit rectangles are now registered automatically via `FrameContext`.

---

## [0.3.0] - 2026-12-01

### Added
- **Android System & Custom TTF Font Engine (`UiFontConfig` / `FontSourceConfig`)**: auto-loads `/system/fonts/Roboto-Regular.ttf` (with `NotoSans` / `DroidSans` → ImGui built-in fallback) at native high-DPI pixel sizes with **0 KB** binary bloat, plus `FromFile` and `FromBytes`.
- **Smart Idle FPS (`IdleFpsController`)**: automatically drops to power-saving FPS (default `Some(15)` after 2 s without UI touch) and wakes instantaneously on touch, rotation, privacy toggles, or `ctx.keep_awake()`.
- **Synchronous RGBA8 Texture API (`TextureStore` / `TextureOps`)**: zero-dependency `ctx.create_rgba_texture`, `ctx.update_rgba_texture`, and `ctx.destroy_texture` with automatic GPU cleanup on shutdown.
- **Fullscreen Background `HudCanvas`**: clipped draw-list helper (`fps_badge`, `crosshair`, `corner_box`, `text_outlined`, `line`, `rect`, `circle`, `image`).
- New example: [`examples/hud.rs`](examples/hud.rs).

---

## [0.2.0] - 2026-12-01

### Added
- Initial open-source release of `android-surface` as a dual library (`src/lib.rs`) and standalone Android binary (`src/main.rs`) with GitHub Actions CI and dual `MIT OR Apache-2.0` licensing.
- **Zero-Lag Square Surface Rotation (`M × M`)** via SurfaceFlinger (`libgui.so` / `libutils.so`) supporting Android 8–17+ with cached `display_token` polling (250 ms, zero Binder RefBase leaks).
- **Multi-Touch `/dev/uinput` Pass-Through (MT Protocol Type B)** with per-slot hit-testing, 4-state ImGui touchscreen pointer machine (`Idle → Hovering → Pressed → Released → Idle`), fast-tap latching, and automatic passive fallback.
- **Graceful Cleanup**: async-signal-safe `SIGINT`/`SIGTERM` handler, properly ordered GL → EGL → SurfaceFlinger teardown, and exact raw `Surface` pointer tracking in `destroy_surface`.
- Example: [`examples/minimal.rs`](examples/minimal.rs).
