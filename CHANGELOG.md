# Changelog

All notable changes to `android-surface-rs` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.0] - 2026-12-07

### Added
- Full Android 17 (SDK 37 / codename) `SurfaceFlinger` compatibility: `createSurface` with `const gui::LayerMetadata&`, namespace-isolated `LayerMetadata` ctor/dtor/`setInt32`, `setTrustedOverlay` v2, and multi-display mirroring support.
- Expanded `OpaqueStorage` buffer capacity to 2048 bytes for newer Android native objects.

### Changed
- `build.sh` automatically reuses workspace-level `.cargo-target` when present alongside sibling crates (standalone clones continue using local `target/`).

## [0.6.1] - 2026-12-01

### Fixed
- Upload user RGBA8 textures with `GL_SRGB8_ALPHA8` internal format in `TextureStore` so `imgui_glow_renderer::AutoRenderer`'s sRGB output shader preserves accurate colors instead of double-gamma washing images toward white.

## [0.6.0] - 2026-12-01

### Added
- Additional `HudCanvas` drawing primitives: `image_rounded_uv()` for rounded UV-cropped sprite atlas icons, `arc()` for open circular arc strokes, and `triangle_filled()` for filled triangle markers.
- Configurable Unicode font glyph presets (`FontGlyphPreset::Ascii`, `ExtendedUnicode`, `ExtendedUnicodeWithCjk`) and optional `cjk_fallback_ttf` in `UiFontConfig`, with TrueType header validation, automatic Android system fallback merging (Symbols, Thai, Kana/CJK), and safe atlas-build fallback.
- Public `android_surface::VERSION` constant exposing the crate version string to downstream apps.

### Changed
- Added `/system/fonts/RobotoStatic-Regular.ttf` and `/system/fonts/NotoSansSymbols-Regular.ttf` to system font search lists for broader Android 14/15+ and custom ROM coverage, and immediately drop caller-supplied TTF byte buffers after GPU atlas upload.

## [0.5.0] - 2026-12-01

### Added
- Non-blocking touch injection (`TouchInjector`) over `/dev/uinput`: `tap`, cubic-eased `swipe`, and low-level `touch_down` / `touch_move` / `touch_up` / `release_all` on dedicated virtual slots (`8..10`).
- Inverse coordinate rotation (`screen_to_virtual`) matching `raw_to_screen` across all 4 Android orientations (`0`, `90`, `180`, `270`).
- Live `SurfaceComposerClient::Transaction::setFlags` for toggling `FLAG_SECURE` (`0x80`) and skip-screenshot (`0x40`) on Android 12+, with `EGLSurface` swap fallback on older versions.
- 32-bit Android (`armv7-linux-androideabi`) support via `./build.sh --arch armv7`, `.cargo/config.toml`, and CI matrix builds.
- Automated GitHub Releases workflow (`.github/workflows/release.yml`) for `v*` tags with `android-surface-aarch64`, `android-surface-armv7`, and `SHA256SUMS.txt`.
- New example: [`examples/touch_inject.rs`](examples/touch_inject.rs).

## [0.4.0] - 2026-12-01

### Added
- Auto hit-test registration for multi-window and popups (`collapsible_window()`, `combo_box()`, `popup()`, and `ctx.register_current_window(ui)`).
- Live theme presets (`ThemePreset`: `DarkViolet`, `CyberCyan`, `NordDark`, `CrimsonDark`) and custom `ThemePalette`.
- Atomic `key = value` configuration persistence (`ConfigStore`) with auto-save to `/data/local/tmp/android-surface.conf` and `Reset Defaults`.
- Open-source attribution in `README.md`, [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md), and the About tab.
- New example: [`examples/multi_window.rs`](examples/multi_window.rs).

### Changed
- **Breaking**: `OverlayApp::run` callback now returns `()` instead of `Vec<UiRect>`, since hit rectangles are collected automatically through `FrameContext`.

## [0.3.0] - 2026-12-01

### Added
- System and custom TTF font loading (`UiFontConfig` / `FontSourceConfig`), defaulting to `/system/fonts/Roboto-Regular.ttf` with fallback to `NotoSans-Regular.ttf`, `DroidSans.ttf`, and ImGui's built-in font.
- Smart Idle FPS (`IdleFpsController`), defaulting to `15` FPS after 2 s without UI touch, with immediate wake on input, rotation, setting changes, or `ctx.keep_awake()`.
- Synchronous RGBA8 GPU texture API (`TextureStore` / `TextureOps`) with automatic cleanup on shutdown.
- Fullscreen background `HudCanvas` clipped to `[0..width, 0..height]` (`fps_badge`, `crosshair`, `corner_box`, `text_outlined`, `line`, `rect`, `circle`, `image`).
- New example: [`examples/hud.rs`](examples/hud.rs).

## [0.2.0] - 2026-12-01

### Added
- Initial release of `android-surface` as a library (`src/lib.rs`) and standalone binary (`src/main.rs`) under `MIT OR Apache-2.0`, with GitHub Actions CI.
- Square `M x M` SurfaceFlinger overlay (`libgui.so` / `libutils.so`) for Android 8-17+ with cached `display_token` polling (250 ms).
- Multi-touch `/dev/uinput` pass-through (MT Protocol Type B), per-slot UI hit-testing, 4-state pointer machine (`Idle -> Hovering -> Pressed -> Released -> Idle`), fast-tap latching, and passive fallback.
- Signal handling (`SIGINT` / `SIGTERM`), ordered GL -> EGL -> SurfaceFlinger teardown, and exact raw `Surface` pointer tracking in `destroy_surface`.
- Example: [`examples/minimal.rs`](examples/minimal.rs).
