//! SurfaceComposerClient wrapper for creating floating overlay windows on Android
//! by calling into SurfaceFlinger via `dlsym` function pointers.
//!
//! Supports Android 8-17+ with runtime symbol probing and ABI-matched dispatch.
//! Key guarantees:
//! - Android 17+ `createSurface(..., const gui::LayerMetadata&, uint32_t*)` with
//!   automatic fallback to Android 14-16 by-value and Android 8-13 legacy overloads.
//! - Android 15-17+ `Transaction::setTrustedOverlay(..., gui::TrustedOverlay::ENABLED)`
//!   with automatic fallback to Android 12-14 `bool` overload, plus `setLayer(i32::MAX)`
//!   and `show()` so overlays stay visible above fullscreen apps and SystemUI.
//! - Multi-display mirroring (`mirrorSurface` v3 Android 17+, sp Android 15+, v2/v1 Android 13-14)
//!   with leak-free `SurfaceControl` teardown and safe `dumpsys display` parsing.
//! - Stores exact `surface_raw` alongside `control_raw` (no reverse pointer math).
//! - Caches the Binder `display_token` and releases it via `decStrong` on drop,
//!   making 250 ms orientation polling leak-free.
//! - Reuses a single `Transaction` instance and releases `SurfaceComposerClient`
//!   via `decStrong` on drop.
//! - Resolves Android version from `ro.build.version.release`, `ro.build.version.sdk`,
//!   and `ro.build.version.codename` (handles dotted versions and preview codenames like
//!   Android 17 Developer Previews cleanly).

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::process::Command;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use super::display::{CachedDisplayInfo, DisplayInfo};

// Android FFI types

/// Opaque Android native window type.
pub enum ANativeWindow {}

/// Non-null, opaque handle to an Android [`ANativeWindow`].
///
/// Constructing a handle from an arbitrary raw pointer requires `unsafe` via
/// [`NativeWindowHandle::from_raw`], keeping high-level surface, EGL, and
/// renderer APIs sound without raw-pointer dereference lint suppressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeWindowHandle(NonNull<ANativeWindow>);

impl NativeWindowHandle {
    /// Wrap a raw `*mut ANativeWindow` pointer into a [`NativeWindowHandle`].
    ///
    /// Returns `None` if `ptr` is null.
    ///
    /// # Safety
    /// If `ptr` is non-null, it must point to a valid, live Android
    /// `ANativeWindow` that remains valid for as long as any
    /// [`crate::render::egl_context::EglContext`] or [`crate::Renderer`] uses
    /// the returned handle.
    pub unsafe fn from_raw(ptr: *mut ANativeWindow) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    /// Return the underlying raw `*mut ANativeWindow` pointer for FFI calls.
    #[inline]
    pub fn as_ptr(self) -> *mut ANativeWindow {
        self.0.as_ptr()
    }
}

#[cfg(target_os = "android")]
extern "C" {
    fn ANativeWindow_setBuffersGeometry(
        window: *mut ANativeWindow,
        width: i32,
        height: i32,
        format: i32,
    ) -> i32;
    fn __system_property_get(name: *const c_char, value: *mut c_char) -> i32;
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

#[cfg(not(target_os = "android"))]
unsafe fn __system_property_get(_name: *const c_char, _value: *mut c_char) -> i32 {
    0
}

/// Configure buffer geometry/format on an [`ANativeWindow`] via Android's single
/// canonical `ANativeWindow_setBuffersGeometry` FFI symbol.
pub(crate) unsafe fn set_native_window_buffers_geometry(
    window: NativeWindowHandle,
    width: i32,
    height: i32,
    format: i32,
) -> i32 {
    ANativeWindow_setBuffersGeometry(window.as_ptr(), width, height, format)
}

/// Offset from `android::Surface*` to its `ANativeWindow` subobject.
/// On 64-bit Android, `RefBase` is 16 bytes (8B vptr + 8B mRefs), so the
/// `ANativeWindow` (`_wnd` magic) starts at offset 16 (matching `sizeof(max_align_t) / 2`).
#[cfg(target_pointer_width = "64")]
const SURFACE_TO_NATIVE_WINDOW_OFFSET: usize = 16;
#[cfg(target_pointer_width = "32")]
const SURFACE_TO_NATIVE_WINDOW_OFFSET: usize = 8;

/// Default display info polling interval (safe with cached `display_token`).
const DISPLAY_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Polling interval for multi-display mirror discovery (`dumpsys display`).
const MIRROR_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// `ISurfaceComposerClient::eSkipScreenshot` / `layer_state_t::eLayerSkipScreenshot`.
const FLAG_SKIP_SCREENSHOT: u32 = 0x40;
/// `ISurfaceComposerClient::eSecure` / `layer_state_t::eLayerSecure`.
const FLAG_SECURE: u32 = 0x80;

/// `android::gui::TrustedOverlay` enum values (Android 15+).
const TRUSTED_OVERLAY_DISABLED: i32 = 1;
const TRUSTED_OVERLAY_ENABLED: i32 = 2;

/// Highest safe SurfaceFlinger Z-layer for floating overlays.
const OVERLAY_Z_LAYER: i32 = i32::MAX;

// Mangled C++ symbols (libutils.so & libgui.so)

const SYM_REF_BASE_INC_STRONG: &[u8] = b"_ZNK7android7RefBase9incStrongEPKv\0";
const SYM_REF_BASE_DEC_STRONG: &[u8] = b"_ZNK7android7RefBase9decStrongEPKv\0";
const SYM_STRING8_CTOR: &[u8] = b"_ZN7android7String8C2EPKc\0";
const SYM_STRING8_DTOR: &[u8] = b"_ZN7android7String8D2Ev\0";

const SYM_GUI_LAYER_METADATA_CTOR: &[u8] = b"_ZN7android3gui13LayerMetadataC2Ev\0";
const SYM_GUI_LAYER_METADATA_CTOR_C1: &[u8] = b"_ZN7android3gui13LayerMetadataC1Ev\0";
const SYM_GUI_LAYER_METADATA_DTOR_D2: &[u8] = b"_ZN7android3gui13LayerMetadataD2Ev\0";
const SYM_GUI_LAYER_METADATA_DTOR_D1: &[u8] = b"_ZN7android3gui13LayerMetadataD1Ev\0";
const SYM_GUI_LAYER_METADATA_SET_INT32: &[u8] = b"_ZN7android3gui13LayerMetadata8setInt32Eji\0";

const SYM_LEGACY_LAYER_METADATA_CTOR: &[u8] = b"_ZN7android13LayerMetadataC2Ev\0";
const SYM_LEGACY_LAYER_METADATA_CTOR_C1: &[u8] = b"_ZN7android13LayerMetadataC1Ev\0";
const SYM_LEGACY_LAYER_METADATA_DTOR_D2: &[u8] = b"_ZN7android13LayerMetadataD2Ev\0";
const SYM_LEGACY_LAYER_METADATA_DTOR_D1: &[u8] = b"_ZN7android13LayerMetadataD1Ev\0";
const SYM_LEGACY_LAYER_METADATA_SET_INT32: &[u8] = b"_ZN7android13LayerMetadata8setInt32Eji\0";

const SYM_SCC_CTOR: &[u8] = b"_ZN7android21SurfaceComposerClientC2Ev\0";

// SurfaceComposerClient::createSurface overloads across Android 8..17+
const SYM_CREATE_SURFACE_V17: &[u8] = b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjiiRKNS_2spINS_7IBinderEEERKNS_3gui13LayerMetadataEPj\0";
const SYM_CREATE_SURFACE_V14: &[u8] = b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjiiRKNS_2spINS_7IBinderEEENS_3gui13LayerMetadataEPj\0";
const SYM_CREATE_SURFACE_V12: &[u8] = b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijRKNS_2spINS_7IBinderEEENS_13LayerMetadataEPj\0";
const SYM_CREATE_SURFACE_V11: &[u8] = b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlENS_13LayerMetadataEPj\0";
const SYM_CREATE_SURFACE_V10: &[u8] = b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlENS_13LayerMetadataE\0";
const SYM_CREATE_SURFACE_V9: &[u8] =
    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlEii\0";
const SYM_CREATE_SURFACE_V8: &[u8] =
    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlEjj\0";

// SurfaceComposerClient::mirrorSurface overloads across Android 13..17+
const SYM_MIRROR_SURFACE_V3: &[u8] =
    b"_ZN7android21SurfaceComposerClient13mirrorSurfaceEPNS_14SurfaceControlES2_S2_\0";
const SYM_MIRROR_SURFACE_SP: &[u8] =
    b"_ZN7android21SurfaceComposerClient13mirrorSurfaceERKNS_2spINS_14SurfaceControlEEE\0";
const SYM_MIRROR_SURFACE_V2: &[u8] =
    b"_ZN7android21SurfaceComposerClient13mirrorSurfaceEPNS_14SurfaceControlES2_\0";
const SYM_MIRROR_SURFACE_V1: &[u8] =
    b"_ZN7android21SurfaceComposerClient13mirrorSurfaceEPNS_14SurfaceControlE\0";

const SYM_GET_INTERNAL_DISPLAY_TOKEN: &[u8] =
    b"_ZN7android21SurfaceComposerClient23getInternalDisplayTokenEv\0";
const SYM_GET_BUILT_IN_DISPLAY: &[u8] =
    b"_ZN7android21SurfaceComposerClient17getBuiltInDisplayEi\0";
const SYM_GET_DISPLAY_STATE: &[u8] =
    b"_ZN7android21SurfaceComposerClient15getDisplayStateERKNS_2spINS_7IBinderEEEPNS_2ui12DisplayStateE\0";
const SYM_GET_DISPLAY_INFO_LEGACY: &[u8] =
    b"_ZN7android21SurfaceComposerClient14getDisplayInfoERKNS_2spINS_7IBinderEEEPNS_11DisplayInfoE\0";
const SYM_GET_PHYSICAL_DISPLAY_IDS: &[u8] =
    b"_ZN7android21SurfaceComposerClient21getPhysicalDisplayIdsEv\0";
const SYM_GET_PHYSICAL_DISPLAY_TOKEN: &[u8] =
    b"_ZN7android21SurfaceComposerClient23getPhysicalDisplayTokenENS_17PhysicalDisplayIdE\0";

const SYM_OPEN_GLOBAL_TXN: &[u8] = b"_ZN7android21SurfaceComposerClient21openGlobalTransactionEv\0";
const SYM_CLOSE_GLOBAL_TXN: &[u8] =
    b"_ZN7android21SurfaceComposerClient22closeGlobalTransactionEb\0";

const SYM_TXN_CTOR: &[u8] = b"_ZN7android21SurfaceComposerClient11TransactionC2Ev\0";
const SYM_TXN_DTOR_D2: &[u8] = b"_ZN7android21SurfaceComposerClient11TransactionD2Ev\0";
const SYM_TXN_DTOR_D1: &[u8] = b"_ZN7android21SurfaceComposerClient11TransactionD1Ev\0";
const SYM_TXN_SET_LAYER: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction8setLayerERKNS_2spINS_14SurfaceControlEEEi\0";
const SYM_TXN_SET_FLAGS: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction8setFlagsERKNS_2spINS_14SurfaceControlEEEjj\0";
const SYM_TXN_SET_TRUSTED_OVERLAY_V2: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction17setTrustedOverlayERKNS_2spINS_14SurfaceControlEEENS_3gui14TrustedOverlayE\0";
const SYM_TXN_SET_TRUSTED_OVERLAY_V1: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction17setTrustedOverlayERKNS_2spINS_14SurfaceControlEEEb\0";
const SYM_TXN_SET_LAYER_STACK: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction13setLayerStackERKNS_2spINS_14SurfaceControlEEENS_2ui10LayerStackE\0";
const SYM_TXN_SHOW: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction4showERKNS_2spINS_14SurfaceControlEEE\0";
const SYM_TXN_HIDE: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction4hideERKNS_2spINS_14SurfaceControlEEE\0";
const SYM_TXN_REPARENT: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction8reparentERKNS_2spINS_14SurfaceControlEEES6_\0";
const SYM_TXN_SET_MATRIX: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction9setMatrixERKNS_2spINS_14SurfaceControlEEEffff\0";
const SYM_TXN_SET_POSITION: &[u8] =
    b"_ZN7android21SurfaceComposerClient11Transaction11setPositionERKNS_2spINS_14SurfaceControlEEEff\0";
const SYM_TXN_APPLY_2ARG: &[u8] = b"_ZN7android21SurfaceComposerClient11Transaction5applyEbb\0";
const SYM_TXN_APPLY_1ARG: &[u8] = b"_ZN7android21SurfaceComposerClient11Transaction5applyEb\0";

const SYM_SC_VALIDATE: &[u8] = b"_ZNK7android14SurfaceControl8validateEv\0";
const SYM_SC_GET_SURFACE_NON_CONST: &[u8] = b"_ZN7android14SurfaceControl10getSurfaceEv\0";
const SYM_SC_GET_SURFACE_CONST: &[u8] = b"_ZNK7android14SurfaceControl10getSurfaceEv\0";
const SYM_SC_DISCONNECT: &[u8] = b"_ZN7android14SurfaceControl10disconnectEv\0";
const SYM_SC_SET_LAYER: &[u8] = b"_ZN7android14SurfaceControl8setLayerEi\0";

// C++ ABI compatible types

/// Matches the C++ `sp<T>` strong pointer return ABI on AArch64.
///
/// Real C++ `sp<T>` is 8 bytes, but has a non-trivial destructor (`~sp()` calls
/// `decStrong`). On AArch64, the C++ ABI returns non-trivially-destructible types
/// via the hidden `x8` (`sret`) register regardless of size. Making this union
/// 32 bytes (> 16) forces Rust's `extern "C"` ABI to also use `x8` (`sret`).
#[repr(C)]
#[derive(Copy, Clone)]
pub union StrongPointer {
    pub pointer: *mut c_void,
    _padding: [u64; 4], // 32 bytes: forces sret on AArch64
}

impl Default for StrongPointer {
    fn default() -> Self {
        StrongPointer {
            _padding: [0u64; 4],
        }
    }
}

/// C++ `ui::DisplayState` layout on aarch64 with trailing guard padding against
/// future Android / OEM struct extensions.
#[repr(C)]
struct UiDisplayState {
    #[allow(dead_code)]
    layer_stack_id: u32, // ui::LayerStack::id
    orientation: u32,        // ui::Rotation enum (0-3)
    layer_stack_width: i32,  // ui::Size::width
    layer_stack_height: i32, // ui::Size::height
    _reserved: [u8; 64],     // tail guard against future field additions
}

impl Default for UiDisplayState {
    fn default() -> Self {
        Self {
            layer_stack_id: u32::MAX,
            orientation: 0,
            layer_stack_width: -1,
            layer_stack_height: -1,
            _reserved: [0u8; 64],
        }
    }
}

/// Legacy C++ `DisplayInfo` layout (Android 8-10).
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
struct UiDisplayInfoLegacy {
    w: u32,
    h: u32,
    xdpi: f32,
    ydpi: f32,
    fps: f32,
    density: f32,
    orientation: u8,
    secure: u8,
    _pad: [u8; 2],
    app_vsync_offset: i64,
    presentation_deadline: i64,
    viewport_w: u32,
    viewport_h: u32,
}

/// C++ `PhysicalDisplayId`.
#[repr(C)]
#[derive(Copy, Clone, Default, Debug)]
struct PhysicalDisplayId {
    #[allow(dead_code)]
    value: u64,
}

/// Opaque 2048-byte aligned storage for C++ objects (`String8`, `LayerMetadata`,
/// `Transaction`, `SurfaceComposerClient`).
#[repr(C, align(16))]
struct OpaqueStorage {
    data: [u8; 2048],
}

impl OpaqueStorage {
    fn zeroed() -> Self {
        Self { data: [0u8; 2048] }
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.data.as_mut_ptr() as *mut c_void
    }
}

/// Tracks both raw C++ pointers for leak-free, offset-safe surface teardown.
struct SurfaceControlData {
    control_raw: *mut c_void,
    surface_raw: *mut c_void,
}

/// Tracks one secondary-display mirror pair `(mirror_sc, mirror_root_sc)` for leak-free cleanup.
struct MirrorLayerEntry {
    mirror_sc: *mut c_void,
    mirror_root_sc: *mut c_void,
    scaled: bool,
    positioned: bool,
}

/// Parsed display record from `dumpsys display` (`DisplayDeviceInfo` blocks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DumpDisplayInfo {
    pub unique_id: String,
    pub layer_stack: u32,
    pub orientation: i32,
    pub display_type: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MirrorTransform {
    dsdx: f32,
    dtdx: f32,
    dtdy: f32,
    dsdy: f32,
    pos_x: f32,
    pos_y: f32,
}

/// Exact `SurfaceComposerClient::createSurface` ABI resolved at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreateSurfaceAbi {
    /// Android 17+: `createSurface(..., const sp<IBinder>&, const gui::LayerMetadata&, uint32_t*)`
    V17GuiConstRef,
    /// Android 14-16: `createSurface(..., const sp<IBinder>&, gui::LayerMetadata, uint32_t*)`
    V14GuiByValue,
    /// Android 12-13: `createSurface(..., const sp<IBinder>&, android::LayerMetadata, uint32_t*)`
    V12LegacyBinder,
    /// Android 11: `createSurface(..., SurfaceControl*, android::LayerMetadata, uint32_t*)`
    V11LegacyControl,
    /// Android 10: `createSurface(..., SurfaceControl*, android::LayerMetadata)`
    V10LegacyNoHint,
    /// Android 9: `createSurface(..., SurfaceControl*, int32_t, int32_t)`
    V9WindowTypeInt,
    /// Android 8: `createSurface(..., SurfaceControl*, uint32_t, uint32_t)`
    V8WindowTypeUint,
}

impl CreateSurfaceAbi {
    fn as_str(self) -> &'static str {
        match self {
            Self::V17GuiConstRef => "v17-gui-const-ref",
            Self::V14GuiByValue => "v14-16-gui-by-value",
            Self::V12LegacyBinder => "v12-13-legacy-binder",
            Self::V11LegacyControl => "v11-legacy-control",
            Self::V10LegacyNoHint => "v10-legacy-no-hint",
            Self::V9WindowTypeInt => "v9-int",
            Self::V8WindowTypeUint => "v8-uint",
        }
    }

    fn uses_gui_metadata(self) -> bool {
        matches!(self, Self::V17GuiConstRef | Self::V14GuiByValue)
    }

    fn uses_legacy_metadata(self) -> bool {
        matches!(
            self,
            Self::V12LegacyBinder | Self::V11LegacyControl | Self::V10LegacyNoHint
        )
    }

    fn uses_binder_parent(self) -> bool {
        matches!(
            self,
            Self::V17GuiConstRef | Self::V14GuiByValue | Self::V12LegacyBinder
        )
    }

    fn is_v9_style(self) -> bool {
        matches!(self, Self::V9WindowTypeInt | Self::V8WindowTypeUint)
    }
}

// Function pointer types

type FnRefBaseIncStrong = unsafe extern "C" fn(*mut c_void, *const c_void);
type FnRefBaseDecStrong = unsafe extern "C" fn(*mut c_void, *const c_void);
type FnString8Ctor = unsafe extern "C" fn(*mut c_void, *const c_char);
type FnString8Dtor = unsafe extern "C" fn(*mut c_void);
type FnLayerMetadataCtor = unsafe extern "C" fn(*mut c_void);
type FnLayerMetadataDtor = unsafe extern "C" fn(*mut c_void);
type FnLayerMetadataSetInt32 = unsafe extern "C" fn(*mut c_void, u32, i32);
type FnSCCCtor = unsafe extern "C" fn(*mut c_void);
type FnSCCCreateSurface = unsafe extern "C" fn(
    *mut c_void, // this (SurfaceComposerClient)
    *mut c_void, // name (const String8&)
    u32,         // width
    u32,         // height
    i32,         // format
    u32,         // flags (uint32_t on <=13, int32_t on 14+; bit-identical in w5)
    *mut c_void, // parentHandle (const sp<IBinder>& on 12+, SurfaceControl* on <=11)
    *mut c_void, // layerMetadata (ptr in x7 for both non-trivial by-value 14-16 and const& 17+)
    *mut u32,    // outTransformHint
) -> StrongPointer;
type FnSCCCreateSurfaceV9 = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    u32,
    u32,
    i32,
    u32,
    *mut c_void,
    i32,
    i32,
) -> StrongPointer;
type FnSCCMirrorSurfaceV3 =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> StrongPointer;
type FnSCCMirrorSurfaceSp =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer) -> StrongPointer;
type FnSCCMirrorSurfaceV2 =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> StrongPointer;
type FnSCCMirrorSurfaceV1 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> StrongPointer;
type FnGetInternalDisplayToken = unsafe extern "C" fn() -> StrongPointer;
type FnGetBuiltInDisplay = unsafe extern "C" fn(i32) -> StrongPointer;
type FnGetDisplayState = unsafe extern "C" fn(*const StrongPointer, *mut UiDisplayState) -> i32;
type FnGetDisplayInfoLegacy =
    unsafe extern "C" fn(*const StrongPointer, *mut UiDisplayInfoLegacy) -> i32;
type FnGetPhysicalDisplayIds = unsafe extern "C" fn() -> CppVector;
type FnGetPhysicalDisplayToken = unsafe extern "C" fn(PhysicalDisplayId) -> StrongPointer;
type FnOpenGlobalTransaction = unsafe extern "C" fn();
type FnCloseGlobalTransaction = unsafe extern "C" fn(bool);
type FnTransactionCtor = unsafe extern "C" fn(*mut c_void);
type FnTransactionDtor = unsafe extern "C" fn(*mut c_void);
type FnTransactionSetLayer =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, i32) -> *mut c_void;
type FnTransactionSetFlags =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, u32, u32) -> *mut c_void;
type FnTransactionSetTrustedOverlayBool =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, bool) -> *mut c_void;
type FnTransactionSetTrustedOverlayEnum =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, i32) -> *mut c_void;
type FnTransactionSetLayerStack =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, u32) -> *mut c_void;
type FnTransactionShowHide = unsafe extern "C" fn(*mut c_void, *const StrongPointer) -> *mut c_void;
type FnTransactionReparent =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, *const StrongPointer) -> *mut c_void;
type FnTransactionSetMatrix =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, f32, f32, f32, f32) -> *mut c_void;
type FnTransactionSetPosition =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, f32, f32) -> *mut c_void;
type FnTransactionApply2 = unsafe extern "C" fn(*mut c_void, bool, bool) -> i32;
type FnTransactionApply1 = unsafe extern "C" fn(*mut c_void, bool) -> i32;
type FnSurfaceControlValidate = unsafe extern "C" fn(*mut c_void) -> i32;
type FnSurfaceControlGetSurface = unsafe extern "C" fn(*mut c_void) -> StrongPointer;
type FnSurfaceControlDisconnect = unsafe extern "C" fn(*mut c_void);
type FnSurfaceControlSetLayer = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;

/// Minimal C++ `std::vector<PhysicalDisplayId>` layout on Android (libc++).
/// 24 bytes on 64-bit (`x8` sret on AArch64), 12 bytes on 32-bit (`r0` sret on ARMv7).
#[repr(C)]
struct CppVector {
    begin: *mut PhysicalDisplayId,
    end: *mut PhysicalDisplayId,
    #[allow(dead_code)]
    end_cap: *mut PhysicalDisplayId,
}

impl CppVector {
    fn as_slice(&self) -> &[PhysicalDisplayId] {
        if self.begin.is_null() || self.end.is_null() || self.end < self.begin {
            return &[];
        }
        let count = unsafe { self.end.offset_from(self.begin) } as usize;
        if count == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.begin, count) }
    }
}

impl Drop for CppVector {
    fn drop(&mut self) {
        if !self.begin.is_null() {
            // SAFETY: `getPhysicalDisplayIds()` returns a `std::vector<PhysicalDisplayId>`
            // by value whose heap buffer was allocated via libc++ `operator new` (bionic
            // `malloc`). Since `PhysicalDisplayId` is trivially destructible and Rust does
            // not invoke `~vector()`, freeing `begin` via `libc::free` avoids leaking it.
            unsafe {
                libc::free(self.begin.cast::<c_void>());
            }
            self.begin = std::ptr::null_mut();
            self.end = std::ptr::null_mut();
            self.end_cap = std::ptr::null_mut();
        }
    }
}

/// Convert Android API level (`ro.build.version.sdk`) and codename (`ro.build.version.codename`)
/// into a major Android release number.
fn android_version_from_sdk(sdk: u32, codename: &str) -> Option<u32> {
    let base = match sdk {
        0 => return None,
        1..=25 => return Some(7),
        26..=27 => 8,
        28 => 9,
        29 => 10,
        30 => 11,
        31..=32 => 12,
        33 => 13,
        34 => 14,
        35 => 15,
        36 => 16,
        37.. => 17 + (sdk - 37),
    };
    let code = codename.trim();
    if !code.is_empty() && !code.eq_ignore_ascii_case("REL") {
        Some(base + 1)
    } else {
        Some(base)
    }
}

/// Resolve Android major version from `ro.build.version.release`, `ro.build.version.sdk`,
/// and `ro.build.version.codename`.
///
/// Correctly detects Android 17 finalized builds (`release="17"`, `sdk="37"`) as well as
/// Developer Preview / Beta builds that report a codename (e.g. `"CinnamonBun"` with
/// `sdk="36"` and `codename="CinnamonBun"`).
pub(crate) fn resolve_android_version(release: &str, sdk_raw: &str, codename: &str) -> u32 {
    let sdk = sdk_raw.trim().parse::<u32>().unwrap_or(0);
    let sdk_ver = android_version_from_sdk(sdk, codename);

    let trimmed = release.trim();
    let major_str = trimmed.split('.').next().unwrap_or("");
    let digits: String = major_str
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();

    if let Ok(parsed) = digits.parse::<u32>() {
        sdk_ver.map_or(parsed, |sv| parsed.max(sv))
    } else {
        sdk_ver.unwrap_or(17)
    }
}

/// Parse `ro.build.version.release` strings like `"8.1.0"`, `"10"`, `"16"`,
/// `"17"`, or preview codenames like `"CinnamonBun"` into a major Android version.
#[cfg(test)]
pub(crate) fn parse_android_version(raw: &str) -> u32 {
    resolve_android_version(raw, "", "")
}

/// Compute `ISurfaceComposerClient` / `layer_state_t` privacy bitmask flags.
#[inline]
fn surface_privacy_flags(hide: bool, secure: bool, version: u32) -> u32 {
    let mut flags = 0u32;
    if secure {
        flags |= FLAG_SECURE;
    }
    if hide && version >= 12 {
        flags |= FLAG_SKIP_SCREENSHOT;
    }
    flags
}

/// Read an Android system property via `__system_property_get`.
fn get_system_property(name: &str) -> String {
    let Ok(prop) = CString::new(name) else {
        return String::new();
    };
    let mut buf = [0u8; 128];
    let len = unsafe { __system_property_get(prop.as_ptr(), buf.as_mut_ptr() as *mut c_char) };
    if len > 0 {
        let len = (len as usize).min(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    } else {
        String::new()
    }
}

/// Safely parse `DisplayDeviceInfo` blocks from `dumpsys display` output.
pub(crate) fn parse_dumpsys_display(raw: &str) -> Vec<DumpDisplayInfo> {
    fn extract_between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
        let s = haystack.find(start)? + start.len();
        let rest = &haystack[s..];
        let e = rest.find(end)?;
        Some(&rest[..e])
    }

    fn parse_rect(raw_rect: &str) -> Option<(i32, i32, i32, i32)> {
        let open = raw_rect.find('(')? + 1;
        let close = raw_rect[open..].find(')')? + open;
        let inner = &raw_rect[open..close];
        let (lt, rb) = inner.split_once(" - ")?;
        let (l, t) = lt.split_once(',')?;
        let (r, b) = rb.split_once(',')?;
        Some((
            l.trim().parse().ok()?,
            t.trim().parse().ok()?,
            r.trim().parse().ok()?,
            b.trim().parse().ok()?,
        ))
    }

    let mut result = Vec::new();
    let mut search_from = 0usize;

    while let Some(rel) = raw[search_from..].find("DisplayDeviceInfo") {
        let start = search_from + rel;
        let next_start = start + "DisplayDeviceInfo".len();
        let block_end = raw[next_start..]
            .find("DisplayDeviceInfo")
            .map_or(raw.len(), |off| next_start + off);
        let block = &raw[start..block_end];
        search_from = next_start;

        let Some(unique_id) = extract_between(block, "uniqueId=\"", "\"") else {
            continue;
        };
        if unique_id.is_empty() {
            continue;
        }

        let Some(stack_str) = extract_between(block, "mCurrentLayerStack=", "\n") else {
            continue;
        };
        let stack_trimmed = stack_str.trim();
        if stack_trimmed == "-1" || stack_trimmed.is_empty() {
            continue;
        }
        let Ok(layer_stack) = stack_trimmed.parse::<u32>() else {
            continue;
        };

        let Some(rect_str) = extract_between(block, "mCurrentLayerStackRect=", "\n") else {
            continue;
        };
        let Some((left, top, right, bottom)) = parse_rect(rect_str) else {
            continue;
        };

        let orientation = extract_between(block, "mCurrentOrientation=", "\n")
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let display_type = extract_between(block, "type ", ",")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        result.push(DumpDisplayInfo {
            unique_id: unique_id.to_string(),
            layer_stack,
            orientation,
            display_type,
            left,
            top,
            right,
            bottom,
        });
    }

    result
}

/// Compute scale/rotation matrix and translation for mirroring the primary display
/// onto a secondary display (physical or virtual).
fn compute_mirror_transform(
    builtin_w: i32,
    builtin_h: i32,
    builtin_ori: i32,
    target: &DumpDisplayInfo,
    android_version: u32,
) -> Option<MirrorTransform> {
    if builtin_w <= 0 || builtin_h <= 0 || target.right <= 0 || target.bottom <= 0 {
        return None;
    }

    let surface_w = target.bottom.min(target.right) as f32;
    let surface_h = target.bottom.max(target.right) as f32;
    let bw = builtin_w as f32;
    let bh = builtin_h as f32;

    let raw_scale_x = surface_w / bw;
    let raw_scale_y = surface_h / bh;
    let mut scale_x = raw_scale_x;
    let mut scale_y = raw_scale_y;
    let mut fit_axis = 0u8;

    let height_gap = surface_h - scale_x * bh;
    let width_gap = surface_w - scale_y * bw;
    if (0.0..10.0).contains(&height_gap) {
        scale_x = scale_y;
        fit_axis = 1;
    } else if (0.0..10.0).contains(&width_gap) {
        scale_y = scale_x;
        fit_axis = 2;
    }

    let relative_ori = (builtin_ori - target.orientation).rem_euclid(4) as u32;
    let same_res = (raw_scale_x - 1.0).abs() < 0.01 && (raw_scale_y - 1.0).abs() < 0.01;
    let effective_ori = if same_res { 0 } else { relative_ori };
    let needs_rotation = relative_ori == 1 || relative_ori == 3;

    let (mat_sx, mat_sy) = if needs_rotation && !same_res {
        (scale_y, scale_x)
    } else {
        (scale_x, scale_y)
    };

    let is_virtual_14_plus = android_version >= 14 && target.display_type == "VIRTUAL";

    let (dsdx, dtdx, dtdy, dsdy) = if is_virtual_14_plus {
        match effective_ori {
            1 => (0.0, mat_sy, -mat_sx, 0.0),
            2 => (-mat_sx, 0.0, 0.0, -mat_sy),
            3 => (0.0, -mat_sy, mat_sx, 0.0),
            _ => (mat_sx, 0.0, 0.0, mat_sy),
        }
    } else {
        (mat_sx, 0.0, 0.0, mat_sy)
    };

    let mut pos_x = 0.0f32;
    let mut pos_y = 0.0f32;
    if is_virtual_14_plus {
        match effective_ori {
            0 => match fit_axis {
                1 => pos_x = (surface_w - bw * scale_x) / 2.0,
                2 => pos_y = (surface_h - bh * scale_y) / 2.0,
                _ => {}
            },
            1 => match fit_axis {
                1 => pos_x = surface_w - (surface_w - bw * scale_y) / 2.0,
                2 => pos_y = (surface_h - bh * scale_y) / 2.0,
                _ => {}
            },
            2 => match fit_axis {
                1 => {
                    pos_x = surface_w - (surface_w - bw * scale_x) / 2.0;
                    pos_y = surface_h;
                }
                2 => {
                    pos_x = surface_w;
                    pos_y = surface_h - (surface_h - bh * scale_y) / 2.0;
                }
                _ => {}
            },
            3 => match fit_axis {
                1 => {
                    pos_x = (surface_w - bw * scale_x) / 2.0;
                    pos_y = surface_h;
                }
                2 => {
                    pos_y = bh - (surface_h - bh * scale_x) / 2.0;
                }
                _ => {}
            },
            _ => {}
        }
    } else {
        match fit_axis {
            1 => {
                if effective_ori == 1 || effective_ori == 3 {
                    pos_y = (surface_w - bw * scale_y) / 2.0;
                } else {
                    pos_x = (surface_w - bw * scale_x) / 2.0;
                }
            }
            2 => {
                if effective_ori == 1 || effective_ori == 3 {
                    pos_x = (surface_h - bh * scale_x) / 2.0;
                } else {
                    pos_y = (surface_h - bh * scale_y) / 2.0;
                }
            }
            _ => {}
        }
    }

    Some(MirrorTransform {
        dsdx,
        dtdx,
        dtdy,
        dsdy,
        pos_x,
        pos_y,
    })
}

// Resolved function pointers

struct Functionals {
    android_version: u32,
    create_surface_abi: CreateSurfaceAbi,

    ref_base_inc_strong: Option<FnRefBaseIncStrong>,
    ref_base_dec_strong: Option<FnRefBaseDecStrong>,
    string8_ctor: Option<FnString8Ctor>,
    string8_dtor: Option<FnString8Dtor>,
    layer_metadata_ctor: Option<FnLayerMetadataCtor>,
    layer_metadata_dtor: Option<FnLayerMetadataDtor>,
    layer_metadata_set_int32: Option<FnLayerMetadataSetInt32>,
    scc_ctor: Option<FnSCCCtor>,
    scc_create_surface: Option<FnSCCCreateSurface>,
    scc_create_surface_v9: Option<FnSCCCreateSurfaceV9>,
    scc_mirror_surface_v3: Option<FnSCCMirrorSurfaceV3>,
    scc_mirror_surface_sp: Option<FnSCCMirrorSurfaceSp>,
    scc_mirror_surface_v2: Option<FnSCCMirrorSurfaceV2>,
    scc_mirror_surface_v1: Option<FnSCCMirrorSurfaceV1>,
    get_internal_display_token: Option<FnGetInternalDisplayToken>,
    get_built_in_display: Option<FnGetBuiltInDisplay>,
    get_display_state: Option<FnGetDisplayState>,
    get_display_info_legacy: Option<FnGetDisplayInfoLegacy>,
    get_physical_display_ids: Option<FnGetPhysicalDisplayIds>,
    get_physical_display_token: Option<FnGetPhysicalDisplayToken>,
    open_global_transaction: Option<FnOpenGlobalTransaction>,
    close_global_transaction: Option<FnCloseGlobalTransaction>,
    transaction_ctor: Option<FnTransactionCtor>,
    transaction_dtor: Option<FnTransactionDtor>,
    transaction_set_layer: Option<FnTransactionSetLayer>,
    transaction_set_flags: Option<FnTransactionSetFlags>,
    transaction_set_trusted_overlay_v2: Option<FnTransactionSetTrustedOverlayEnum>,
    transaction_set_trusted_overlay_v1: Option<FnTransactionSetTrustedOverlayBool>,
    transaction_set_layer_stack: Option<FnTransactionSetLayerStack>,
    transaction_show: Option<FnTransactionShowHide>,
    transaction_hide: Option<FnTransactionShowHide>,
    transaction_reparent: Option<FnTransactionReparent>,
    transaction_set_matrix: Option<FnTransactionSetMatrix>,
    transaction_set_position: Option<FnTransactionSetPosition>,
    transaction_apply_2arg: Option<FnTransactionApply2>,
    transaction_apply_1arg: Option<FnTransactionApply1>,
    surface_control_validate: Option<FnSurfaceControlValidate>,
    surface_control_get_surface: Option<FnSurfaceControlGetSurface>,
    surface_control_disconnect: Option<FnSurfaceControlDisconnect>,
    surface_control_set_layer: Option<FnSurfaceControlSetLayer>,
}

impl Functionals {
    /// Detect Android major version from `ro.build.version.release`,
    /// `ro.build.version.sdk`, and `ro.build.version.codename`.
    fn detect_android_version() -> u32 {
        let release = get_system_property("ro.build.version.release");
        let sdk = get_system_property("ro.build.version.sdk");
        let codename = get_system_property("ro.build.version.codename");
        resolve_android_version(&release, &sdk, &codename)
    }

    fn resolve<T: Copy>(lib: &libloading::Library, symbol: &[u8]) -> Option<T> {
        unsafe { lib.get::<T>(symbol).ok().map(|sym| *sym) }
    }

    /// Resolve `SurfaceComposerClient::createSurface` using version-ordered runtime
    /// probing so Android 17+ (`const gui::LayerMetadata&`), Android 14-16 (by value),
    /// preview builds, and OEM backports all resolve automatically.
    fn resolve_create_surface(
        libgui: &libloading::Library,
        version: u32,
    ) -> Option<(
        CreateSurfaceAbi,
        Option<FnSCCCreateSurface>,
        Option<FnSCCCreateSurfaceV9>,
    )> {
        let probe_order: &[CreateSurfaceAbi] = match version {
            17.. => &[
                CreateSurfaceAbi::V17GuiConstRef,
                CreateSurfaceAbi::V14GuiByValue,
                CreateSurfaceAbi::V12LegacyBinder,
            ],
            14..=16 => &[
                CreateSurfaceAbi::V14GuiByValue,
                CreateSurfaceAbi::V17GuiConstRef,
                CreateSurfaceAbi::V12LegacyBinder,
            ],
            12..=13 => &[
                CreateSurfaceAbi::V12LegacyBinder,
                CreateSurfaceAbi::V14GuiByValue,
                CreateSurfaceAbi::V17GuiConstRef,
                CreateSurfaceAbi::V11LegacyControl,
            ],
            11 => &[
                CreateSurfaceAbi::V11LegacyControl,
                CreateSurfaceAbi::V12LegacyBinder,
                CreateSurfaceAbi::V10LegacyNoHint,
            ],
            10 => &[
                CreateSurfaceAbi::V10LegacyNoHint,
                CreateSurfaceAbi::V11LegacyControl,
            ],
            9 => &[
                CreateSurfaceAbi::V9WindowTypeInt,
                CreateSurfaceAbi::V8WindowTypeUint,
            ],
            _ => &[
                CreateSurfaceAbi::V8WindowTypeUint,
                CreateSurfaceAbi::V9WindowTypeInt,
            ],
        };

        for &abi in probe_order {
            match abi {
                CreateSurfaceAbi::V17GuiConstRef => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurface>(libgui, SYM_CREATE_SURFACE_V17)
                    {
                        return Some((abi, Some(f), None));
                    }
                }
                CreateSurfaceAbi::V14GuiByValue => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurface>(libgui, SYM_CREATE_SURFACE_V14)
                    {
                        return Some((abi, Some(f), None));
                    }
                }
                CreateSurfaceAbi::V12LegacyBinder => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurface>(libgui, SYM_CREATE_SURFACE_V12)
                    {
                        return Some((abi, Some(f), None));
                    }
                }
                CreateSurfaceAbi::V11LegacyControl => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurface>(libgui, SYM_CREATE_SURFACE_V11)
                    {
                        return Some((abi, Some(f), None));
                    }
                }
                CreateSurfaceAbi::V10LegacyNoHint => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurface>(libgui, SYM_CREATE_SURFACE_V10)
                    {
                        return Some((abi, Some(f), None));
                    }
                }
                CreateSurfaceAbi::V9WindowTypeInt => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurfaceV9>(libgui, SYM_CREATE_SURFACE_V9)
                    {
                        return Some((abi, None, Some(f)));
                    }
                }
                CreateSurfaceAbi::V8WindowTypeUint => {
                    if let Some(f) =
                        Self::resolve::<FnSCCCreateSurfaceV9>(libgui, SYM_CREATE_SURFACE_V8)
                    {
                        return Some((abi, None, Some(f)));
                    }
                }
            }
        }
        None
    }

    /// Load all required function pointers from `libgui.so` and `libutils.so`.
    fn load() -> Result<Self, String> {
        let version = Self::detect_android_version();
        crate::log_i!("Android version detected: {}", version);

        if version < 8 {
            return Err(format!("Unsupported Android version: {}", version));
        }

        #[cfg(target_pointer_width = "64")]
        let (gui_path, utils_path) = ("/system/lib64/libgui.so", "/system/lib64/libutils.so");
        #[cfg(target_pointer_width = "32")]
        let (gui_path, utils_path) = ("/system/lib/libgui.so", "/system/lib/libutils.so");

        let libgui = unsafe { libloading::Library::new(gui_path) }
            .map_err(|e| format!("Failed to open {}: {}", gui_path, e))?;
        let libutils = unsafe { libloading::Library::new(utils_path) }
            .map_err(|e| format!("Failed to open {}: {}", utils_path, e))?;

        let (create_surface_abi, scc_create_surface, scc_create_surface_v9) =
            Self::resolve_create_surface(&libgui, version).ok_or_else(|| {
                "Failed to resolve SurfaceComposerClient::createSurface".to_string()
            })?;

        // Resolve LayerMetadata strictly from the same C++ namespace as `createSurface`
        // so we never invoke a legacy `android::LayerMetadata` destructor on a
        // `android::gui::LayerMetadata` instance (or vice versa).
        let (layer_metadata_ctor, layer_metadata_dtor, layer_metadata_set_int32) =
            if create_surface_abi.uses_gui_metadata() {
                (
                    Self::resolve(&libgui, SYM_GUI_LAYER_METADATA_CTOR)
                        .or_else(|| Self::resolve(&libgui, SYM_GUI_LAYER_METADATA_CTOR_C1)),
                    Self::resolve(&libgui, SYM_GUI_LAYER_METADATA_DTOR_D2)
                        .or_else(|| Self::resolve(&libgui, SYM_GUI_LAYER_METADATA_DTOR_D1)),
                    Self::resolve(&libgui, SYM_GUI_LAYER_METADATA_SET_INT32),
                )
            } else if create_surface_abi.uses_legacy_metadata() {
                (
                    Self::resolve(&libgui, SYM_LEGACY_LAYER_METADATA_CTOR)
                        .or_else(|| Self::resolve(&libgui, SYM_LEGACY_LAYER_METADATA_CTOR_C1)),
                    Self::resolve(&libgui, SYM_LEGACY_LAYER_METADATA_DTOR_D2)
                        .or_else(|| Self::resolve(&libgui, SYM_LEGACY_LAYER_METADATA_DTOR_D1)),
                    Self::resolve(&libgui, SYM_LEGACY_LAYER_METADATA_SET_INT32),
                )
            } else {
                (None, None, None)
            };

        let surface_control_get_surface = if version >= 12 {
            Self::resolve(&libgui, SYM_SC_GET_SURFACE_NON_CONST)
                .or_else(|| Self::resolve(&libgui, SYM_SC_GET_SURFACE_CONST))
        } else {
            Self::resolve(&libgui, SYM_SC_GET_SURFACE_CONST)
                .or_else(|| Self::resolve(&libgui, SYM_SC_GET_SURFACE_NON_CONST))
        };

        let f = Functionals {
            android_version: version,
            create_surface_abi,
            ref_base_inc_strong: Self::resolve(&libutils, SYM_REF_BASE_INC_STRONG),
            ref_base_dec_strong: Self::resolve(&libutils, SYM_REF_BASE_DEC_STRONG),
            string8_ctor: Self::resolve(&libutils, SYM_STRING8_CTOR),
            string8_dtor: Self::resolve(&libutils, SYM_STRING8_DTOR),
            layer_metadata_ctor,
            layer_metadata_dtor,
            layer_metadata_set_int32,
            scc_ctor: Self::resolve(&libgui, SYM_SCC_CTOR),
            scc_create_surface,
            scc_create_surface_v9,
            scc_mirror_surface_v3: Self::resolve(&libgui, SYM_MIRROR_SURFACE_V3),
            scc_mirror_surface_sp: Self::resolve(&libgui, SYM_MIRROR_SURFACE_SP),
            scc_mirror_surface_v2: Self::resolve(&libgui, SYM_MIRROR_SURFACE_V2),
            scc_mirror_surface_v1: Self::resolve(&libgui, SYM_MIRROR_SURFACE_V1),
            get_internal_display_token: Self::resolve(&libgui, SYM_GET_INTERNAL_DISPLAY_TOKEN),
            get_built_in_display: Self::resolve(&libgui, SYM_GET_BUILT_IN_DISPLAY),
            get_display_state: Self::resolve(&libgui, SYM_GET_DISPLAY_STATE),
            get_display_info_legacy: Self::resolve(&libgui, SYM_GET_DISPLAY_INFO_LEGACY),
            get_physical_display_ids: Self::resolve(&libgui, SYM_GET_PHYSICAL_DISPLAY_IDS),
            get_physical_display_token: Self::resolve(&libgui, SYM_GET_PHYSICAL_DISPLAY_TOKEN),
            open_global_transaction: Self::resolve(&libgui, SYM_OPEN_GLOBAL_TXN),
            close_global_transaction: Self::resolve(&libgui, SYM_CLOSE_GLOBAL_TXN),
            transaction_ctor: Self::resolve(&libgui, SYM_TXN_CTOR),
            transaction_dtor: Self::resolve(&libgui, SYM_TXN_DTOR_D2)
                .or_else(|| Self::resolve(&libgui, SYM_TXN_DTOR_D1)),
            transaction_set_layer: Self::resolve(&libgui, SYM_TXN_SET_LAYER),
            transaction_set_flags: Self::resolve(&libgui, SYM_TXN_SET_FLAGS),
            transaction_set_trusted_overlay_v2: Self::resolve(
                &libgui,
                SYM_TXN_SET_TRUSTED_OVERLAY_V2,
            ),
            transaction_set_trusted_overlay_v1: Self::resolve(
                &libgui,
                SYM_TXN_SET_TRUSTED_OVERLAY_V1,
            ),
            transaction_set_layer_stack: Self::resolve(&libgui, SYM_TXN_SET_LAYER_STACK),
            transaction_show: Self::resolve(&libgui, SYM_TXN_SHOW),
            transaction_hide: Self::resolve(&libgui, SYM_TXN_HIDE),
            transaction_reparent: Self::resolve(&libgui, SYM_TXN_REPARENT),
            transaction_set_matrix: Self::resolve(&libgui, SYM_TXN_SET_MATRIX),
            transaction_set_position: Self::resolve(&libgui, SYM_TXN_SET_POSITION),
            transaction_apply_2arg: Self::resolve(&libgui, SYM_TXN_APPLY_2ARG),
            transaction_apply_1arg: Self::resolve(&libgui, SYM_TXN_APPLY_1ARG),
            surface_control_validate: Self::resolve(&libgui, SYM_SC_VALIDATE),
            surface_control_get_surface,
            surface_control_disconnect: Self::resolve(&libgui, SYM_SC_DISCONNECT),
            surface_control_set_layer: Self::resolve(&libgui, SYM_SC_SET_LAYER),
        };

        if f.scc_ctor.is_none() {
            return Err("Failed to resolve SurfaceComposerClient constructor".into());
        }
        if f.ref_base_inc_strong.is_none() {
            return Err("Failed to resolve RefBase::incStrong".into());
        }

        let trusted_overlay_abi = if f.transaction_set_trusted_overlay_v2.is_some() {
            "v2-enum"
        } else if f.transaction_set_trusted_overlay_v1.is_some() {
            "v1-bool"
        } else {
            "none"
        };
        let mirror_abi = if f.scc_mirror_surface_v3.is_some() {
            "v3-3arg"
        } else if f.scc_mirror_surface_sp.is_some() {
            "v2-sp"
        } else if f.scc_mirror_surface_v2.is_some() {
            "v2-2arg"
        } else if f.scc_mirror_surface_v1.is_some() {
            "v1-1arg"
        } else {
            "none"
        };
        crate::log_i!(
            "SurfaceFlinger symbols resolved: createSurface={}, setTrustedOverlay={}, setLayer={}, mirrorSurface={}",
            f.create_surface_abi.as_str(),
            trusted_overlay_abi,
            f.transaction_set_layer.is_some(),
            mirror_abi
        );

        if version >= 12 {
            if f.transaction_set_trusted_overlay_v2.is_none()
                && f.transaction_set_trusted_overlay_v1.is_none()
            {
                crate::log_w!(
                    "Transaction::setTrustedOverlay not resolved on Android {}; overlay may be treated as untrusted",
                    version
                );
            }
            if f.transaction_set_layer.is_none() {
                crate::log_w!(
                    "Transaction::setLayer not resolved on Android {}; overlay Z-order will remain default",
                    version
                );
            }
        }

        // Keep libraries mapped for the lifetime of the process so function pointers stay valid.
        std::mem::forget(libgui);
        std::mem::forget(libutils);

        Ok(f)
    }

    /// Invoke `Transaction::setTrustedOverlay` using the Android 15+ `gui::TrustedOverlay`
    /// enum overload when available, falling back to the Android 12-14 `bool` overload.
    unsafe fn set_trusted_overlay(
        &self,
        txn_ptr: *mut c_void,
        sc_sp: &StrongPointer,
        enabled: bool,
    ) -> bool {
        let enum_val = if enabled {
            TRUSTED_OVERLAY_ENABLED
        } else {
            TRUSTED_OVERLAY_DISABLED
        };

        if self.android_version >= 15 {
            if let Some(f) = self.transaction_set_trusted_overlay_v2 {
                f(txn_ptr, sc_sp, enum_val);
                return true;
            }
            if let Some(f) = self.transaction_set_trusted_overlay_v1 {
                f(txn_ptr, sc_sp, enabled);
                return true;
            }
        } else {
            if let Some(f) = self.transaction_set_trusted_overlay_v1 {
                f(txn_ptr, sc_sp, enabled);
                return true;
            }
            if let Some(f) = self.transaction_set_trusted_overlay_v2 {
                f(txn_ptr, sc_sp, enum_val);
                return true;
            }
        }
        false
    }

    /// Invoke `Transaction::apply` selecting the 2-arg (`apply(sync, oneWay)`) or 1-arg
    /// (`apply(sync)`) overload with automatic fallback.
    unsafe fn apply_transaction(
        &self,
        txn_ptr: *mut c_void,
        synchronous: bool,
        one_way: bool,
    ) -> Result<i32, String> {
        if self.android_version <= 12 {
            if let Some(apply1) = self.transaction_apply_1arg {
                return Ok(apply1(txn_ptr, synchronous));
            }
            if let Some(apply2) = self.transaction_apply_2arg {
                return Ok(apply2(txn_ptr, synchronous, one_way));
            }
        } else {
            if let Some(apply2) = self.transaction_apply_2arg {
                return Ok(apply2(txn_ptr, synchronous, one_way));
            }
            if let Some(apply1) = self.transaction_apply_1arg {
                return Ok(apply1(txn_ptr, synchronous));
            }
        }
        Err("Transaction::apply not resolved".into())
    }

    /// Probe available `SurfaceComposerClient::mirrorSurface` overloads (Android 17 v3 ->
    /// Android 15+ sp -> Android 13-14 v2 -> v1).
    unsafe fn call_mirror_surface(
        &self,
        scc_ptr: *mut c_void,
        source_sc: *mut c_void,
    ) -> *mut c_void {
        if let Some(f) = self.scc_mirror_surface_v3 {
            let sp = f(
                scc_ptr,
                source_sc,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if !sp.pointer.is_null() {
                return sp.pointer;
            }
        }
        if let Some(f) = self.scc_mirror_surface_sp {
            let src_sp = StrongPointer { pointer: source_sc };
            let sp = f(scc_ptr, &src_sp);
            if !sp.pointer.is_null() {
                return sp.pointer;
            }
        }
        if let Some(f) = self.scc_mirror_surface_v2 {
            let sp = f(scc_ptr, source_sc, std::ptr::null_mut());
            if !sp.pointer.is_null() {
                return sp.pointer;
            }
        }
        if let Some(f) = self.scc_mirror_surface_v1 {
            let sp = f(scc_ptr, source_sc);
            if !sp.pointer.is_null() {
                return sp.pointer;
            }
        }
        std::ptr::null_mut()
    }
}

// SurfaceComposerClient

/// Main interface for creating Android floating overlay windows via SurfaceFlinger.
pub struct SurfaceComposerClient {
    /// C-heap-allocated opaque storage for the C++ `SurfaceComposerClient` (`RefBase`) object.
    ///
    /// Ownership invariant: allocated via `libc::calloc` (matching Android bionic's C++
    /// `operator delete`). `RefBase::decStrong()` invokes C++ `delete this` when the last
    /// strong reference drops, so Rust MUST NOT own this allocation in a `Box` or free it
    /// after calling `decStrong`.
    scc_data: *mut OpaqueStorage,
    /// Reusable C++ `SurfaceComposerClient::Transaction` (initialized lazily once).
    txn_storage: Option<Box<OpaqueStorage>>,
    /// Cached primary display `IBinder` token (avoids Binder RefBase leaks on polling).
    cached_display_token: Option<StrongPointer>,
    /// Resolved function pointers.
    funcs: Functionals,
    /// Tracks created primary surfaces for leak-free cleanup.
    surfaces: HashMap<usize, SurfaceControlData>,
    /// Cached display info (throttled to 250 ms).
    display_cache: CachedDisplayInfo,

    // Multi-display mirror state (Android 13-17+)
    mirrors: HashMap<u32, MirrorLayerEntry>,
    mirror_enabled: bool,
    mirror_hidden: bool,
    mirror_last_poll: Option<Instant>,
    mirror_builtin_w: i32,
    mirror_builtin_h: i32,
    mirror_builtin_ori: i32,
}

impl SurfaceComposerClient {
    /// Initialize by loading `libgui.so`/`libutils.so` and constructing `SurfaceComposerClient`.
    pub fn new() -> Result<Self, String> {
        let funcs = Functionals::load()?;
        // SAFETY: Allocate zeroed storage on the C heap (`libc::calloc`) so that when
        // `Drop` invokes `RefBase::decStrong` and Android's C++ runtime calls `delete this`,
        // deallocation goes through the matching C/C++ heap allocator without a double-free.
        let scc_raw = unsafe { libc::calloc(1, std::mem::size_of::<OpaqueStorage>()) };
        if scc_raw.is_null() {
            return Err("Failed to allocate SurfaceComposerClient storage".into());
        }
        let scc_data = scc_raw.cast::<OpaqueStorage>();

        unsafe {
            (funcs.scc_ctor.unwrap())(scc_raw);
            if let Some(inc) = funcs.ref_base_inc_strong {
                inc(scc_raw, std::ptr::null());
            }
        }

        crate::log_i!(
            "SurfaceComposerClient initialized (Android {}, createSurface={})",
            funcs.android_version,
            funcs.create_surface_abi.as_str()
        );

        Ok(Self {
            scc_data,
            txn_storage: None,
            cached_display_token: None,
            funcs,
            surfaces: HashMap::new(),
            display_cache: CachedDisplayInfo::new(DISPLAY_POLL_INTERVAL),
            mirrors: HashMap::new(),
            mirror_enabled: false,
            mirror_hidden: true,
            mirror_last_poll: None,
            mirror_builtin_w: -1,
            mirror_builtin_h: -1,
            mirror_builtin_ori: 0,
        })
    }

    /// Return the detected major Android version (e.g. `14`, `15`, `16`, `17`).
    #[inline]
    pub fn android_version(&self) -> u32 {
        self.funcs.android_version
    }

    /// Lazily construct the reusable C++ `SurfaceComposerClient::Transaction`.
    fn ensure_transaction(&mut self) -> Result<*mut c_void, String> {
        if self.txn_storage.is_none() {
            let ctor = self
                .funcs
                .transaction_ctor
                .ok_or_else(|| "Transaction constructor not resolved".to_string())?;
            let mut storage = Box::new(OpaqueStorage::zeroed());
            unsafe { ctor(storage.as_mut_ptr()) };
            self.txn_storage = Some(storage);
        }
        Ok(self.txn_storage.as_mut().unwrap().as_mut_ptr())
    }

    /// Create and configure a raw `android::SurfaceControl*` (caller owns 1 strong ref).
    fn create_surface_control_raw(
        &mut self,
        name: &str,
        width: i32,
        height: i32,
        hide: bool,
        secure: bool,
    ) -> Result<*mut c_void, String> {
        let version = self.funcs.android_version;
        let abi = self.funcs.create_surface_abi;
        let c_name = CString::new(name).map_err(|e| format!("Invalid name: {}", e))?;

        if abi.is_v9_style() && self.funcs.scc_create_surface_v9.is_none() {
            return Err("createSurface (v8/v9) not resolved".into());
        }
        if !abi.is_v9_style() && self.funcs.scc_create_surface.is_none() {
            return Err("createSurface not resolved".into());
        }

        let mut name_storage = OpaqueStorage::zeroed();
        if let Some(ctor) = self.funcs.string8_ctor {
            unsafe { ctor(name_storage.as_mut_ptr(), c_name.as_ptr()) };
        }

        let mut metadata_storage = OpaqueStorage::zeroed();
        let mut metadata_constructed = false;
        if !abi.is_v9_style() {
            if let Some(ctor) = self.funcs.layer_metadata_ctor {
                unsafe { ctor(metadata_storage.as_mut_ptr()) };
                metadata_constructed = true;
            }
        }

        let flags = surface_privacy_flags(hide, secure, version);

        let mut fake_parent = StrongPointer::default();
        let parent_handle: *mut c_void = if abi.uses_binder_parent() {
            &mut fake_parent as *mut StrongPointer as *mut c_void
        } else {
            std::ptr::null_mut()
        };

        let scc_ptr = self.scc_data.cast::<c_void>();
        let result: StrongPointer = if abi.is_v9_style() {
            let create_fn = self.funcs.scc_create_surface_v9.unwrap();
            let value: i32 = if !secure && hide { 441731 } else { -1 };
            unsafe {
                create_fn(
                    scc_ptr,
                    name_storage.as_mut_ptr(),
                    width as u32,
                    height as u32,
                    1,
                    flags,
                    std::ptr::null_mut(),
                    value,
                    -1,
                )
            }
        } else {
            if hide && version > 9 && version < 12 {
                if let Some(set) = self.funcs.layer_metadata_set_int32 {
                    unsafe { set(metadata_storage.as_mut_ptr(), 2, 441731) };
                }
            }

            let create_fn = self.funcs.scc_create_surface.unwrap();
            unsafe {
                create_fn(
                    scc_ptr,
                    name_storage.as_mut_ptr(),
                    width as u32,
                    height as u32,
                    1,
                    flags,
                    parent_handle,
                    metadata_storage.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            }
        };

        if metadata_constructed {
            if let Some(dtor) = self.funcs.layer_metadata_dtor {
                unsafe { dtor(metadata_storage.as_mut_ptr()) };
            }
        }

        if let Some(dtor) = self.funcs.string8_dtor {
            unsafe { dtor(name_storage.as_mut_ptr()) };
        }

        let sc_ptr = unsafe { result.pointer };
        if sc_ptr.is_null() {
            return Err("createSurface returned null".into());
        }

        if let Some(validate) = self.funcs.surface_control_validate {
            let status = unsafe { validate(sc_ptr) };
            if status != 0 {
                if let Some(dec) = self.funcs.ref_base_dec_strong {
                    unsafe { dec(sc_ptr, std::ptr::null()) };
                }
                return Err(format!("SurfaceControl::validate failed: {}", status));
            }
        }

        if version >= 12 {
            if let Ok(txn_ptr) = self.ensure_transaction() {
                unsafe {
                    self.funcs.set_trusted_overlay(txn_ptr, &result, true);
                    if let Some(set_layer) = self.funcs.transaction_set_layer {
                        set_layer(txn_ptr, &result, OVERLAY_Z_LAYER);
                    }
                    if let Some(show) = self.funcs.transaction_show {
                        show(txn_ptr, &result);
                    }
                    match self.funcs.apply_transaction(txn_ptr, false, true) {
                        Ok(0) => {}
                        Ok(rc) => crate::log_w!("Initial Transaction::apply returned {}", rc),
                        Err(e) => crate::log_w!("Initial Transaction::apply skipped: {}", e),
                    }
                }
            }
        } else if version == 8 {
            if let (Some(open_g), Some(set_l), Some(close_g)) = (
                self.funcs.open_global_transaction,
                self.funcs.surface_control_set_layer,
                self.funcs.close_global_transaction,
            ) {
                unsafe {
                    open_g();
                    set_l(sc_ptr, OVERLAY_Z_LAYER);
                    close_g(false);
                }
            }
        }

        Ok(sc_ptr)
    }

    /// Create a floating overlay surface.
    ///
    /// - `name`: Surface name (visible in `dumpsys SurfaceFlinger`)
    /// - `width`, `height`: Surface dimensions (for zero-lag rotation, pass `M x M` where `M = max(w, h)`)
    /// - `hide`: Streamer mode / hide from capture (metadata or flag `0x40`)
    /// - `secure`: Apply `FLAG_SECURE` (`0x80`, black screen in recordings)
    pub fn create_surface(
        &mut self,
        name: &str,
        width: i32,
        height: i32,
        hide: bool,
        secure: bool,
    ) -> Result<NativeWindowHandle, String> {
        crate::log_d!(
            "create_surface(name={}, {}x{}, hide={}, secure={}, android={}, abi={})",
            name,
            width,
            height,
            hide,
            secure,
            self.funcs.android_version,
            self.funcs.create_surface_abi.as_str()
        );

        let sc_ptr = self.create_surface_control_raw(name, width, height, hide, secure)?;

        let Some(get_surface) = self.funcs.surface_control_get_surface else {
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                unsafe { dec(sc_ptr, std::ptr::null()) };
            }
            return Err("getSurface not resolved".into());
        };
        let surface_sp = unsafe { get_surface(sc_ptr) };
        let surface_ptr = unsafe { surface_sp.pointer };

        if surface_ptr.is_null() {
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                unsafe { dec(sc_ptr, std::ptr::null()) };
            }
            return Err("getSurface returned null".into());
        }

        let native_window_ptr =
            (surface_ptr as usize + SURFACE_TO_NATIVE_WINDOW_OFFSET) as *mut ANativeWindow;
        let Some(handle) = (unsafe { NativeWindowHandle::from_raw(native_window_ptr) }) else {
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                unsafe {
                    dec(surface_ptr, std::ptr::null());
                    dec(sc_ptr, std::ptr::null());
                }
            }
            return Err("Computed ANativeWindow pointer is null".into());
        };

        crate::log_d!(
            "Surface created: sc={:p} surface={:p} window={:p}",
            sc_ptr,
            surface_ptr,
            handle.as_ptr()
        );

        self.surfaces.insert(
            handle.as_ptr() as usize,
            SurfaceControlData {
                control_raw: sc_ptr,
                surface_raw: surface_ptr,
            },
        );

        Ok(handle)
    }

    /// Query display dimensions & orientation (throttled via `CachedDisplayInfo`).
    pub fn get_display_info(&mut self) -> Result<DisplayInfo, String> {
        if !self.display_cache.is_stale() {
            return Ok(self.display_cache.get());
        }

        let info = self.query_display_info()?;
        self.display_cache.update(info);
        Ok(info)
    }

    /// Obtain primary physical display token via `getPhysicalDisplayIds` + `getPhysicalDisplayToken`.
    fn fetch_physical_display_token(&self) -> Result<StrongPointer, String> {
        let get_ids = self
            .funcs
            .get_physical_display_ids
            .ok_or("getPhysicalDisplayIds not resolved")?;
        let ids = unsafe { get_ids() };
        let first_id = ids
            .as_slice()
            .first()
            .copied()
            .ok_or_else(|| "No physical displays found".to_string())?;
        drop(ids);
        let get_token = self
            .funcs
            .get_physical_display_token
            .ok_or("getPhysicalDisplayToken not resolved")?;
        Ok(unsafe { get_token(first_id) })
    }

    /// Obtain (or return cached) primary physical display `IBinder` token.
    fn get_or_fetch_display_token(&mut self) -> Result<StrongPointer, String> {
        if let Some(token) = self.cached_display_token {
            if !unsafe { token.pointer }.is_null() {
                return Ok(token);
            }
        }

        let version = self.funcs.android_version;
        let display_token = if version <= 9 {
            let get_fn = self
                .funcs
                .get_built_in_display
                .ok_or("getBuiltInDisplay not resolved")?;
            unsafe { get_fn(0) }
        } else if version < 14 {
            if let Some(get_fn) = self.funcs.get_internal_display_token {
                unsafe { get_fn() }
            } else {
                self.fetch_physical_display_token()?
            }
        } else if self.funcs.get_physical_display_ids.is_some()
            && self.funcs.get_physical_display_token.is_some()
        {
            self.fetch_physical_display_token()?
        } else if let Some(get_fn) = self.funcs.get_internal_display_token {
            unsafe { get_fn() }
        } else {
            return Err("getPhysicalDisplayIds / getPhysicalDisplayToken not resolved".into());
        };

        if unsafe { display_token.pointer }.is_null() {
            return Err("Display token is null".into());
        }

        self.cached_display_token = Some(display_token);
        Ok(display_token)
    }

    fn invalidate_display_token(&mut self) {
        if let Some(token) = self.cached_display_token.take() {
            let ptr = unsafe { token.pointer };
            if !ptr.is_null() {
                if let Some(dec) = self.funcs.ref_base_dec_strong {
                    unsafe { dec(ptr, std::ptr::null()) };
                }
            }
        }
    }

    fn query_display_info(&mut self) -> Result<DisplayInfo, String> {
        let token = self.get_or_fetch_display_token()?;
        match self.query_display_with_token(&token) {
            Ok(info) => Ok(info),
            Err(first_err) => {
                // Token may have been invalidated after display hotplug; refresh once.
                crate::log_w!(
                    "Display query failed ({}), refreshing display token",
                    first_err
                );
                self.invalidate_display_token();
                let fresh_token = self.get_or_fetch_display_token()?;
                self.query_display_with_token(&fresh_token)
            }
        }
    }

    fn query_display_with_token(
        &self,
        display_token: &StrongPointer,
    ) -> Result<DisplayInfo, String> {
        let version = self.funcs.android_version;

        if version >= 11 {
            let get_state = self
                .funcs
                .get_display_state
                .ok_or("getDisplayState not resolved")?;
            let mut state = UiDisplayState::default();
            let result = unsafe { get_state(display_token, &mut state) };
            if result != 0 {
                return Err(format!("getDisplayState failed: {}", result));
            }
            Ok(DisplayInfo {
                orientation: state.orientation,
                width: state.layer_stack_width,
                height: state.layer_stack_height,
            })
        } else {
            let get_info = self
                .funcs
                .get_display_info_legacy
                .ok_or("getDisplayInfo not resolved")?;
            let mut info = UiDisplayInfoLegacy::default();
            let result = unsafe { get_info(display_token, &mut info) };
            if result != 0 {
                return Err(format!("getDisplayInfo failed: {}", result));
            }
            let is_rotated = info.orientation == 1 || info.orientation == 3;
            Ok(DisplayInfo {
                orientation: info.orientation as u32,
                width: if is_rotated {
                    info.h as i32
                } else {
                    info.w as i32
                },
                height: if is_rotated {
                    info.w as i32
                } else {
                    info.h as i32
                },
            })
        }
    }

    /// Live-update surface privacy flags (`FLAG_SECURE` = `0x80`, skip-screenshot = `0x40`)
    /// via `SurfaceComposerClient::Transaction::setFlags` without recreating the surface.
    ///
    /// Supported on Android 12+. Returns `Err` if unsupported so callers can fall back to
    /// recreating the surface and swapping `EGLSurface`.
    pub fn set_surface_flags(
        &mut self,
        window: NativeWindowHandle,
        hide: bool,
        secure: bool,
    ) -> Result<(), String> {
        let version = self.funcs.android_version;
        if version < 12 {
            return Err("Live Transaction::setFlags requires Android 12+".into());
        }

        let set_flags = self
            .funcs
            .transaction_set_flags
            .ok_or_else(|| "Transaction::setFlags not resolved".to_string())?;

        let key = window.as_ptr() as usize;
        let sc_raw = self
            .surfaces
            .get(&key)
            .ok_or_else(|| "Unknown ANativeWindow handle".to_string())?
            .control_raw;

        let txn_ptr = self.ensure_transaction()?;
        let sc_sp = StrongPointer { pointer: sc_raw };
        let flags = surface_privacy_flags(hide, secure, version);
        let mask: u32 = FLAG_SECURE | FLAG_SKIP_SCREENSHOT;

        unsafe {
            set_flags(txn_ptr, &sc_sp, flags, mask);
        }

        let rc = unsafe { self.funcs.apply_transaction(txn_ptr, false, true)? };
        if rc != 0 {
            return Err(format!("Transaction::apply failed: {}", rc));
        }

        crate::log_d!(
            "Live Transaction::setFlags applied (hide={}, secure={}, flags=0x{:x})",
            hide,
            secure,
            flags
        );
        Ok(())
    }

    /// Enable or disable secondary/external display mirroring (Android 13-17+).
    pub fn set_mirror_enabled(&mut self, enabled: bool) {
        if self.mirror_enabled == enabled {
            return;
        }
        self.mirror_enabled = enabled;
        self.mirror_last_poll = None;
        if !enabled {
            self.set_mirrors_visible(false);
            self.mirror_hidden = true;
        } else if self.mirror_hidden && !self.mirrors.is_empty() {
            self.set_mirrors_visible(true);
            for entry in self.mirrors.values_mut() {
                entry.scaled = false;
                entry.positioned = false;
            }
            self.mirror_hidden = false;
        }
        crate::log_i!(
            "Multi-display mirroring {}",
            if enabled { "enabled" } else { "disabled" }
        );
    }

    /// Show or hide all active mirror layers without tearing them down.
    pub fn set_mirrors_visible(&mut self, visible: bool) {
        if self.mirrors.is_empty() {
            return;
        }
        let op = if visible {
            self.funcs.transaction_show
        } else {
            self.funcs.transaction_hide
        };
        let Some(op_fn) = op else {
            return;
        };
        let Ok(txn_ptr) = self.ensure_transaction() else {
            return;
        };
        for entry in self.mirrors.values() {
            if !entry.mirror_sc.is_null() {
                let sp = StrongPointer {
                    pointer: entry.mirror_sc,
                };
                unsafe { op_fn(txn_ptr, &sp) };
            }
        }
        let _ = unsafe { self.funcs.apply_transaction(txn_ptr, false, true) };
    }

    /// Disconnect and release all secondary-display mirror layers cleanly.
    pub fn clear_mirrors(&mut self) {
        let disconnect = self.funcs.surface_control_disconnect;
        let dec = self.funcs.ref_base_dec_strong;
        for (_, entry) in self.mirrors.drain() {
            Self::release_surface_control_with(disconnect, dec, entry.mirror_sc);
            Self::release_surface_control_with(disconnect, dec, entry.mirror_root_sc);
        }
    }

    fn release_surface_control_with(
        disconnect: Option<FnSurfaceControlDisconnect>,
        dec: Option<FnRefBaseDecStrong>,
        sc_raw: *mut c_void,
    ) {
        if sc_raw.is_null() {
            return;
        }
        if let Some(disconnect_fn) = disconnect {
            unsafe { disconnect_fn(sc_raw) };
        }
        if let Some(dec_fn) = dec {
            unsafe { dec_fn(sc_raw, std::ptr::null()) };
        }
    }

    fn release_surface_control(&self, sc_raw: *mut c_void) {
        Self::release_surface_control_with(
            self.funcs.surface_control_disconnect,
            self.funcs.ref_base_dec_strong,
            sc_raw,
        );
    }

    /// Mirror `window` onto a specific non-primary `layer_stack` (Android 13-17+).
    pub fn mirror_surface(
        &mut self,
        window: NativeWindowHandle,
        layer_stack: u32,
    ) -> Result<(), String> {
        if self.funcs.android_version < 13 {
            return Err("mirrorSurface requires Android 13+".into());
        }
        let key = window.as_ptr() as usize;
        let source_sc = self
            .surfaces
            .get(&key)
            .ok_or_else(|| "Unknown ANativeWindow handle".to_string())?
            .control_raw;

        let scc_ptr = self.scc_data.cast::<c_void>();
        let mirror_sc = unsafe { self.funcs.call_mirror_surface(scc_ptr, source_sc) };
        if mirror_sc.is_null() {
            return Err("mirrorSurface returned null or symbol unresolved".into());
        }

        let display_info = self.get_display_info().unwrap_or(DisplayInfo {
            orientation: 0,
            width: 1080,
            height: 2400,
        });
        let root_name = format!("MirrorRoot@{}", layer_stack);
        let mirror_root_sc = match self.create_surface_control_raw(
            &root_name,
            display_info.width.max(1),
            display_info.height.max(1),
            false,
            false,
        ) {
            Ok(ptr) => ptr,
            Err(e) => {
                self.release_surface_control(mirror_sc);
                return Err(e);
            }
        };

        let txn_ptr = match self.ensure_transaction() {
            Ok(p) => p,
            Err(e) => {
                self.release_surface_control(mirror_sc);
                self.release_surface_control(mirror_root_sc);
                return Err(e);
            }
        };

        let root_sp = StrongPointer {
            pointer: mirror_root_sc,
        };
        let mirror_sp = StrongPointer { pointer: mirror_sc };

        unsafe {
            if let Some(set_layer) = self.funcs.transaction_set_layer {
                set_layer(txn_ptr, &root_sp, OVERLAY_Z_LAYER);
            }
            if let Some(set_ls) = self.funcs.transaction_set_layer_stack {
                set_ls(txn_ptr, &root_sp, layer_stack);
            }
            let _ = self.funcs.apply_transaction(txn_ptr, false, true);

            if let Some(set_ls) = self.funcs.transaction_set_layer_stack {
                set_ls(txn_ptr, &mirror_sp, layer_stack);
            }
            if let Some(show) = self.funcs.transaction_show {
                show(txn_ptr, &mirror_sp);
            }
            if let Some(reparent) = self.funcs.transaction_reparent {
                reparent(txn_ptr, &mirror_sp, &root_sp);
            }
            let _ = self.funcs.apply_transaction(txn_ptr, false, true);
        }

        if let Some(old) = self.mirrors.insert(
            layer_stack,
            MirrorLayerEntry {
                mirror_sc,
                mirror_root_sc,
                scaled: false,
                positioned: false,
            },
        ) {
            self.release_surface_control(old.mirror_sc);
            self.release_surface_control(old.mirror_root_sc);
        }

        crate::log_i!(
            "Mirror layer created for layerStack={} (mirror={:p}, root={:p})",
            layer_stack,
            mirror_sc,
            mirror_root_sc
        );
        Ok(())
    }

    /// Discover secondary/virtual displays via `dumpsys display` (throttled to 1s) and
    /// keep mirror layers synchronized with primary display orientation and aspect ratio.
    pub fn process_mirror_displays(&mut self, window: NativeWindowHandle) {
        if self.funcs.android_version < 13 {
            return;
        }
        if !self.mirror_enabled {
            if !self.mirror_hidden {
                self.set_mirrors_visible(false);
                self.mirror_hidden = true;
            }
            return;
        }
        if let Some(last) = self.mirror_last_poll {
            if last.elapsed() < MIRROR_POLL_INTERVAL {
                return;
            }
        }
        // Stamp BEFORE spawning `dumpsys` so fork failures under memory pressure
        // do not retry every frame at 60-165 Hz.
        self.mirror_last_poll = Some(Instant::now());

        if self.mirror_hidden {
            if !self.mirrors.is_empty() {
                self.set_mirrors_visible(true);
                for entry in self.mirrors.values_mut() {
                    entry.scaled = false;
                    entry.positioned = false;
                }
            }
            self.mirror_hidden = false;
        }

        let output = match Command::new("dumpsys").arg("display").output() {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
            Ok(_) => return,
            Err(e) => {
                crate::log_w!("dumpsys display failed: {}", e);
                return;
            }
        };

        let displays = parse_dumpsys_display(&output);
        let mut active_stacks = Vec::new();

        for d in &displays {
            if d.layer_stack == 0 {
                if self.mirror_builtin_w != -1 && self.mirror_builtin_ori != d.orientation {
                    crate::log_i!(
                        "Primary display orientation changed {} -> {}, refreshing mirrors",
                        self.mirror_builtin_ori,
                        d.orientation
                    );
                    self.clear_mirrors();
                }
                self.mirror_builtin_ori = d.orientation;
                if d.orientation == 1 || d.orientation == 3 {
                    self.mirror_builtin_w = d.bottom;
                    self.mirror_builtin_h = d.right;
                } else {
                    self.mirror_builtin_w = d.right;
                    self.mirror_builtin_h = d.bottom;
                }
                continue;
            }

            active_stacks.push(d.layer_stack);

            if !self.mirrors.contains_key(&d.layer_stack) {
                if let Err(_e) = self.mirror_surface(window, d.layer_stack) {
                    crate::log_d!(
                        "Mirror setup for layerStack={} skipped: {}",
                        d.layer_stack,
                        _e
                    );
                    continue;
                }
            }

            let needs_update = self
                .mirrors
                .get(&d.layer_stack)
                .is_some_and(|m| !m.scaled || !m.positioned);
            if needs_update {
                if let Some(tf) = compute_mirror_transform(
                    self.mirror_builtin_w,
                    self.mirror_builtin_h,
                    self.mirror_builtin_ori,
                    d,
                    self.funcs.android_version,
                ) {
                    let mirror_sc = self
                        .mirrors
                        .get(&d.layer_stack)
                        .map(|m| m.mirror_sc)
                        .unwrap_or(std::ptr::null_mut());
                    if !mirror_sc.is_null() {
                        if let Ok(txn_ptr) = self.ensure_transaction() {
                            let sp = StrongPointer { pointer: mirror_sc };
                            unsafe {
                                if let Some(set_mat) = self.funcs.transaction_set_matrix {
                                    set_mat(txn_ptr, &sp, tf.dsdx, tf.dtdx, tf.dtdy, tf.dsdy);
                                }
                                if let Some(set_pos) = self.funcs.transaction_set_position {
                                    set_pos(txn_ptr, &sp, tf.pos_x, tf.pos_y);
                                }
                                let _ = self.funcs.apply_transaction(txn_ptr, false, true);
                            }
                            if let Some(entry) = self.mirrors.get_mut(&d.layer_stack) {
                                entry.scaled = true;
                                entry.positioned = true;
                            }
                        }
                    }
                }
            }
        }

        // Clean up mirrors whose secondary displays have disconnected.
        let stale: Vec<u32> = self
            .mirrors
            .keys()
            .copied()
            .filter(|ls| !active_stacks.contains(ls))
            .collect();
        for ls in stale {
            if let Some(entry) = self.mirrors.remove(&ls) {
                self.release_surface_control(entry.mirror_sc);
                self.release_surface_control(entry.mirror_root_sc);
            }
        }
    }

    fn destroy_surface_by_key(&mut self, key: usize) {
        // Any mirror layers referencing a destroyed surface must be released first.
        self.clear_mirrors();

        if let Some(sc) = self.surfaces.remove(&key) {
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                // 1. Release strong ref on android::Surface (exact raw pointer)
                unsafe { dec(sc.surface_raw, std::ptr::null()) };
            }
            if let Some(disconnect) = self.funcs.surface_control_disconnect {
                // 2. Disconnect SurfaceControl from SurfaceFlinger
                unsafe { disconnect(sc.control_raw) };
            }
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                // 3. Release strong ref on android::SurfaceControl
                unsafe { dec(sc.control_raw, std::ptr::null()) };
            }
            crate::log_d!("Surface destroyed: {:#x}", key);
        }
    }

    /// Destroy a previously created surface cleanly without reverse pointer math.
    pub fn destroy_surface(&mut self, window: NativeWindowHandle) {
        self.destroy_surface_by_key(window.as_ptr() as usize);
    }
}

impl Drop for SurfaceComposerClient {
    fn drop(&mut self) {
        self.clear_mirrors();

        let keys: Vec<usize> = self.surfaces.keys().copied().collect();
        for key in keys {
            self.destroy_surface_by_key(key);
        }

        self.invalidate_display_token();

        if let Some(ref mut txn) = self.txn_storage.take() {
            if let Some(dtor) = self.funcs.transaction_dtor {
                unsafe { dtor(txn.as_mut_ptr()) };
            }
        }

        // SAFETY: `self.scc_data` was allocated with `libc::calloc` (C heap).
        // When `ref_base_dec_strong` drops the last strong reference on `SurfaceComposerClient`,
        // Android's C++ runtime invokes `~SurfaceComposerClient()` and `delete this` (`free`),
        // so Rust must NOT call `libc::free` afterward. Only if `decStrong` was unresolved do
        // we free the raw buffer directly with `libc::free`.
        if !self.scc_data.is_null() {
            let ptr = self.scc_data.cast::<c_void>();
            self.scc_data = std::ptr::null_mut();
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                unsafe { dec(ptr, std::ptr::null()) };
            } else {
                unsafe { libc::free(ptr) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_dotted_android_versions() {
        assert_eq!(parse_android_version("8"), 8);
        assert_eq!(parse_android_version("8.1.0"), 8);
        assert_eq!(parse_android_version("9"), 9);
        assert_eq!(parse_android_version("10.0"), 10);
        assert_eq!(parse_android_version("14"), 14);
        assert_eq!(parse_android_version("15"), 15);
        assert_eq!(parse_android_version("16"), 16);
        assert_eq!(parse_android_version("17"), 17);
        assert_eq!(parse_android_version("18"), 18);
        assert_eq!(parse_android_version(" 15.1 "), 15);
    }

    #[test]
    fn resolves_android_17_preview_and_sdk_combinations() {
        // Finalized Android 17 (API 37)
        assert_eq!(resolve_android_version("17", "37", "REL"), 17);
        // Android 17 Developer Preview / Beta on SDK 36 + non-REL codename
        assert_eq!(
            resolve_android_version("CinnamonBun", "36", "CinnamonBun"),
            17
        );
        assert_eq!(resolve_android_version("16", "36", "CinnamonBun"), 17);
        // Android 16 finalized & preview
        assert_eq!(resolve_android_version("16", "36", "REL"), 16);
        assert_eq!(resolve_android_version("Baklava", "35", "Baklava"), 16);
        // Android 15 / 14 / 8 finalized
        assert_eq!(resolve_android_version("15", "35", "REL"), 15);
        assert_eq!(resolve_android_version("14", "34", "REL"), 14);
        assert_eq!(resolve_android_version("8.1.0", "27", "REL"), 8);
        // Unknown preview codename with no SDK -> modern Android 17 fallback
        assert_eq!(parse_android_version("CinnamonBun"), 17);
        assert_eq!(parse_android_version("Baklava"), 17);
        assert_eq!(parse_android_version(""), 17);
    }

    #[test]
    fn privacy_flags_combine_skip_screenshot_and_secure() {
        assert_eq!(surface_privacy_flags(false, false, 17), 0);
        assert_eq!(surface_privacy_flags(true, false, 17), FLAG_SKIP_SCREENSHOT);
        assert_eq!(surface_privacy_flags(false, true, 17), FLAG_SECURE);
        assert_eq!(
            surface_privacy_flags(true, true, 17),
            FLAG_SECURE | FLAG_SKIP_SCREENSHOT
        );
        // Android 10-11 uses LayerMetadata instead of FLAG_SKIP_SCREENSHOT
        assert_eq!(surface_privacy_flags(true, false, 11), 0);
        assert_eq!(surface_privacy_flags(true, true, 11), FLAG_SECURE);
    }

    #[test]
    fn parses_dumpsys_display_blocks_safely() {
        let sample = r#"
DisplayDeviceInfo{"Built-in Screen": uniqueId="local:4630947232161729153", 1080 x 2400, type INTERNAL, state ON}
  mCurrentLayerStack=0
  mCurrentOrientation=1
  mCurrentLayerStackRect=(0, 0 - 1080, 2400)
DisplayDeviceInfo{"Disabled": uniqueId="virtual:dead", type VIRTUAL, state OFF}
  mCurrentLayerStack=-1
  mCurrentOrientation=0
  mCurrentLayerStackRect=(0, 0 - 720, 1280)
DisplayDeviceInfo{"scrcpy": uniqueId="virtual:com.genymobile.scrcpy", 1080 x 2400, type VIRTUAL, state ON}
  mCurrentLayerStack=42
  mCurrentOrientation=0
  mCurrentLayerStackRect=(0, 0 - 1080, 2400)
DisplayDeviceInfo{"Malformed": uniqueId="virtual:broken", type VIRTUAL}
  mCurrentLayerStack=99
  mCurrentLayerStackRect=invalid
"#;
        let parsed = parse_dumpsys_display(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].unique_id, "local:4630947232161729153");
        assert_eq!(parsed[0].layer_stack, 0);
        assert_eq!(parsed[0].orientation, 1);
        assert_eq!(parsed[0].display_type, "INTERNAL");
        assert_eq!((parsed[0].right, parsed[0].bottom), (1080, 2400));

        assert_eq!(parsed[1].unique_id, "virtual:com.genymobile.scrcpy");
        assert_eq!(parsed[1].layer_stack, 42);
        assert_eq!(parsed[1].orientation, 0);
        assert_eq!(parsed[1].display_type, "VIRTUAL");
    }

    #[test]
    fn mirror_transform_handles_same_resolution_and_virtual_rotation() {
        let target = DumpDisplayInfo {
            unique_id: "virtual:test".into(),
            layer_stack: 2,
            orientation: 0,
            display_type: "VIRTUAL".into(),
            left: 0,
            top: 0,
            right: 1080,
            bottom: 2400,
        };
        let tf = compute_mirror_transform(1080, 2400, 0, &target, 17).unwrap();
        assert!((tf.dsdx - 1.0).abs() < 1e-4);
        assert!((tf.dsdy - 1.0).abs() < 1e-4);
        assert_eq!((tf.dtdx, tf.dtdy), (0.0, 0.0));
        assert_eq!((tf.pos_x, tf.pos_y), (0.0, 0.0));

        // Guard against invalid dimensions
        assert!(compute_mirror_transform(0, 2400, 0, &target, 17).is_none());
    }

    #[test]
    fn abi_struct_sizes_match_target_pointer_width() {
        assert!(std::mem::size_of::<StrongPointer>() > 16);
        assert!(std::mem::size_of::<UiDisplayState>() >= 16);
        assert!(std::mem::size_of::<OpaqueStorage>() >= 2048);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<CppVector>(), 24);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(std::mem::size_of::<CppVector>(), 12);
    }

    #[test]
    fn cpp_vector_reads_and_frees_c_heap_buffer() {
        let count = 2usize;
        let buf = unsafe { libc::calloc(count, std::mem::size_of::<PhysicalDisplayId>()) }
            .cast::<PhysicalDisplayId>();
        assert!(!buf.is_null());
        unsafe {
            buf.write(PhysicalDisplayId { value: 111 });
            buf.add(1).write(PhysicalDisplayId { value: 222 });
            let vec = CppVector {
                begin: buf,
                end: buf.add(count),
                end_cap: buf.add(count),
            };
            let values: Vec<u64> = vec.as_slice().iter().map(|id| id.value).collect();
            assert_eq!(values, vec![111, 222]);
            // Dropping `vec` frees `buf` via `libc::free`.
        }
    }

    #[test]
    fn native_window_handle_rejects_null_and_preserves_non_null() {
        assert!(unsafe { NativeWindowHandle::from_raw(std::ptr::null_mut()) }.is_none());
        let mut dummy: u8 = 0;
        let ptr = (&mut dummy as *mut u8).cast::<ANativeWindow>();
        let handle = unsafe { NativeWindowHandle::from_raw(ptr) }.unwrap();
        assert_eq!(handle.as_ptr(), ptr);
    }
}
