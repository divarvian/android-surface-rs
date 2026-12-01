#!/usr/bin/env bash
# android-surface-rs — Android arm64 / armv7 cross-compile build script
# Usage: ./build.sh [--arch arm64|armv7] [--debug|--release] [--upx|--no-upx]
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ARCH="arm64"
MODE="release"
DO_UPX=0

while [ $# -gt 0 ]; do
  case "$1" in
    --arch)
      shift
      ARCH="${1:-}"
      if [ "$ARCH" != "arm64" ] && [ "$ARCH" != "armv7" ]; then
        echo "[ERROR] Unsupported --arch: '$ARCH' (expected: arm64 or armv7)"
        exit 1
      fi ;;
    --arm64)    ARCH="arm64" ;;
    --armv7)    ARCH="armv7" ;;
    --debug)    MODE="debug" ;;
    --release)  MODE="release" ;;
    --upx)      DO_UPX=1 ;;
    --no-upx)   DO_UPX=0 ;;
    -h|--help)
      echo "Usage: $0 [--arch arm64|armv7] [--debug|--release] [--upx|--no-upx]"
      echo "  --arch     Target architecture: arm64 (aarch64, default) or armv7 (32-bit ARM)"
      echo "  --release  Build optimized release binary (default)"
      echo "  --debug    Build debug binary with log_d! diagnostics enabled"
      echo "  --upx      Compress release binary with UPX -9 (opt-in; off by default for Android 12+ safety)"
      echo "  --no-upx   Disable UPX compression (default)"
      exit 0 ;;
    *) echo "[ERROR] Unknown arg: $1"; exit 1 ;;
  esac
  shift
done

# ── NDK Detection ──────────────────────────────────────────────────────
NDK=""
for candidate in \
  "${ANDROID_NDK:-}" \
  "${ANDROID_NDK_ROOT:-}" \
  "${ANDROID_NDK_HOME:-}" \
  "${ANDROID_NDK_LATEST_HOME:-}" \
  "${NDK_HOME:-}" \
  "$HOME/Android/Sdk/ndk/"* \
  /opt/android-ndk* \
  /usr/local/lib/android/sdk/ndk/*; do
  if [ -n "$candidate" ] && [ -f "$candidate/build/cmake/android.toolchain.cmake" ]; then
    NDK="$candidate"
    break
  fi
done

if [ -z "$NDK" ]; then
  echo "[ERROR] Android NDK not found."
  echo "  export ANDROID_NDK_ROOT=/path/to/ndk"
  exit 1
fi
echo "[INFO] Using NDK: $NDK"

# ── Toolchain paths ───────────────────────────────────────────────────
API_LEVEL=29
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64"
if [ ! -d "$TOOLCHAIN" ]; then
  echo "[ERROR] NDK toolchain not found at: $TOOLCHAIN"
  exit 1
fi

AR="$TOOLCHAIN/bin/llvm-ar"

if [ "$ARCH" = "arm64" ]; then
  TARGET="aarch64-linux-android"
  CLANG_TRIPLE="aarch64-linux-android${API_LEVEL}"
  CLANG="$TOOLCHAIN/bin/${CLANG_TRIPLE}-clang"
  CLANGXX="$TOOLCHAIN/bin/${CLANG_TRIPLE}-clang++"
  export CC_aarch64_linux_android="$CLANG"
  export CXX_aarch64_linux_android="$CLANGXX"
  export AR_aarch64_linux_android="$AR"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG"
  export CXXFLAGS_aarch64_linux_android="--target=${CLANG_TRIPLE}"
else
  TARGET="armv7-linux-androideabi"
  CLANG_TRIPLE="armv7a-linux-androideabi${API_LEVEL}"
  CLANG="$TOOLCHAIN/bin/${CLANG_TRIPLE}-clang"
  CLANGXX="$TOOLCHAIN/bin/${CLANG_TRIPLE}-clang++"
  export CC_armv7_linux_androideabi="$CLANG"
  export CXX_armv7_linux_androideabi="$CLANGXX"
  export AR_armv7_linux_androideabi="$AR"
  export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$CLANG"
  export CXXFLAGS_armv7_linux_androideabi="--target=${CLANG_TRIPLE}"
fi

if [ ! -f "$CLANG" ]; then
  echo "[ERROR] Clang not found: $CLANG"
  exit 1
fi

# ── Rust target ────────────────────────────────────────────────────────
if ! rustup target list --installed | grep -q "$TARGET"; then
  echo "[INFO] Installing Rust target: $TARGET"
  rustup target add "$TARGET"
fi

echo "[INFO] Arch = $ARCH ($TARGET)"
echo "[INFO] CC   = $CLANG"
echo "[INFO] CXX  = $CLANGXX"
echo "[INFO] AR   = $AR"
echo "[INFO] Mode = $MODE (UPX=$DO_UPX)"

# ── Build ──────────────────────────────────────────────────────────────
CARGO_ARGS=(build --target "$TARGET")
if [ "$MODE" = "release" ]; then
  CARGO_ARGS+=(--release)
fi

echo "[INFO] Building with cargo..."
cd "$SCRIPT_DIR"
cargo "${CARGO_ARGS[@]}" || { echo "[ERROR] Build failed."; exit 1; }

BIN_PATH="$SCRIPT_DIR/target/$TARGET/$MODE/android-surface"
echo "[SUCCESS] Build completed: $BIN_PATH"
ls -lh "$BIN_PATH"
file "$BIN_PATH"

# ── Optional UPX compression ───────────────────────────────────────────
if [ "$DO_UPX" -eq 1 ] && [ "$MODE" = "release" ]; then
  UPX_BIN=""
  if command -v upx >/dev/null 2>&1; then UPX_BIN="upx"
  elif [ -x "$SCRIPT_DIR/upx/upx" ]; then UPX_BIN="$SCRIPT_DIR/upx/upx"
  fi
  if [ -n "$UPX_BIN" ]; then
    echo "[INFO] Compressing with UPX..."
    "$UPX_BIN" -9 "$BIN_PATH" && echo "[SUCCESS] UPX done." || echo "[WARN] UPX failed."
  else
    echo "[INFO] UPX not found, skipping."
  fi
fi

echo ""
echo "── Deploy ─────────────────────────────────────────────────────"
echo "  adb push $BIN_PATH /data/local/tmp/android-surface"
echo "  adb shell chmod +x /data/local/tmp/android-surface"
echo "  adb shell su -c /data/local/tmp/android-surface"
