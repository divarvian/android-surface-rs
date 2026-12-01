//! SurfaceComposerClient — creates floating overlay windows on Android
//! by directly calling into SurfaceFlinger via `dlsym`'d function pointers.
//!
//! Supports Android 8–17+ with per-version symbol resolution patches.
//! Key hardening over the initial port:
//! - Stores exact `surface_raw` alongside `control_raw` (no reverse pointer math bug).
//! - Caches the Binder `display_token` and releases it via `decStrong` on drop,
//!   making fast 250 ms orientation polling completely leak-free.
//! - Reuses a single `Transaction` instance (matching C++ `static` semantics) and
//!   releases `SurfaceComposerClient` via `decStrong` on drop.
//! - Handles dotted Android version strings (`"8.1.0"`) and Android 15–17+ uniformly.

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::time::Duration;

use super::display::{CachedDisplayInfo, DisplayInfo};

// ─── Android FFI types ──────────────────────────────────────────────

/// Opaque Android native window type.
pub enum ANativeWindow {}

#[cfg(target_os = "android")]
extern "C" {
    pub fn ANativeWindow_setBuffersGeometry(
        window: *mut ANativeWindow,
        width: i32,
        height: i32,
        format: i32,
    ) -> i32;
    pub fn ANativeWindow_getWidth(window: *mut ANativeWindow) -> i32;
    pub fn ANativeWindow_getHeight(window: *mut ANativeWindow) -> i32;
    fn __system_property_get(name: *const c_char, value: *mut c_char) -> i32;
}

#[cfg(not(target_os = "android"))]
unsafe fn __system_property_get(_name: *const c_char, _value: *mut c_char) -> i32 {
    0
}

/// Offset from `android::Surface*` to its `ANativeWindow` subobject.
/// On 64-bit Android, `RefBase` is 16 bytes (8B vptr + 8B mRefs), so the
/// `ANativeWindow` (`_wnd` magic) starts at offset 16.
#[cfg(target_pointer_width = "64")]
const SURFACE_TO_NATIVE_WINDOW_OFFSET: usize = 16;
#[cfg(target_pointer_width = "32")]
const SURFACE_TO_NATIVE_WINDOW_OFFSET: usize = 8;

/// Default display info polling interval (safe with cached `display_token`).
const DISPLAY_POLL_INTERVAL: Duration = Duration::from_millis(250);

// ─── C++ ABI compatible types ───────────────────────────────────────

/// Matches the C++ `sp<T>` strong pointer return ABI on AArch64.
///
/// ABI HACK: Real C++ `sp<T>` is 8 bytes, but has a non-trivial destructor
/// (`~sp()` calls `decStrong`). On AArch64, the C++ ABI returns
/// non-trivially-destructible types via the hidden `x8` (`sret`) register
/// regardless of size. Making this union 32 bytes (> 16) forces Rust's
/// `extern "C"` ABI to also use `x8` (`sret`).
#[repr(C)]
#[derive(Copy, Clone)]
pub union StrongPointer {
    pub pointer: *mut c_void,
    _padding: [u64; 4], // 32 bytes — forces sret on AArch64
}

impl Default for StrongPointer {
    fn default() -> Self {
        StrongPointer {
            _padding: [0u64; 4],
        }
    }
}

/// C++ `ui::DisplayState` — matches layout on aarch64.
#[repr(C)]
#[derive(Default)]
struct UiDisplayState {
    layer_stack_id: u32,     // LayerStack::id
    orientation: u32,        // Rotation enum (0-3)
    layer_stack_width: i32,  // Size::width
    layer_stack_height: i32, // Size::height
}

/// C++ `DisplayInfo` (legacy, Android 8–10).
#[repr(C)]
#[derive(Default)]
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
    value: u64,
}

/// Opaque 1024-byte storage for C++ objects (`String8`, `LayerMetadata`, `Transaction`, `SurfaceComposerClient`).
#[repr(C, align(16))]
struct OpaqueStorage {
    data: [u8; 1024],
}

impl OpaqueStorage {
    fn zeroed() -> Self {
        Self { data: [0u8; 1024] }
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

// ─── Function pointer types ─────────────────────────────────────────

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
    *mut c_void, // name (String8)
    u32,         // width
    u32,         // height
    i32,         // format
    u32,         // flags
    *mut c_void, // parentHandle
    *mut c_void, // layerMetadata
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
type FnGetInternalDisplayToken = unsafe extern "C" fn() -> StrongPointer;
type FnGetBuiltInDisplay = unsafe extern "C" fn(i32) -> StrongPointer;
type FnGetDisplayState = unsafe extern "C" fn(*const StrongPointer, *mut UiDisplayState) -> i32;
type FnGetDisplayInfoLegacy =
    unsafe extern "C" fn(*const StrongPointer, *mut UiDisplayInfoLegacy) -> i32;
type FnGetPhysicalDisplayIds = unsafe extern "C" fn() -> CppVector;
type FnGetPhysicalDisplayToken = unsafe extern "C" fn(PhysicalDisplayId) -> StrongPointer;
type FnTransactionCtor = unsafe extern "C" fn(*mut c_void);
type FnTransactionDtor = unsafe extern "C" fn(*mut c_void);
type FnTransactionSetLayer =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, i32) -> *mut c_void;
type FnTransactionSetFlags =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, u32, u32) -> *mut c_void;
type FnTransactionSetTrustedOverlay =
    unsafe extern "C" fn(*mut c_void, *const StrongPointer, bool) -> *mut c_void;
type FnTransactionApply2 = unsafe extern "C" fn(*mut c_void, bool, bool) -> i32;
type FnTransactionApply1 = unsafe extern "C" fn(*mut c_void, bool) -> i32;
type FnSurfaceControlValidate = unsafe extern "C" fn(*mut c_void) -> i32;
type FnSurfaceControlGetSurface = unsafe extern "C" fn(*mut c_void) -> StrongPointer;
type FnSurfaceControlDisconnect = unsafe extern "C" fn(*mut c_void);

/// Minimal C++ `std::vector<PhysicalDisplayId>` layout on aarch64 Android (libc++).
/// 24 bytes (> 16), so Rust uses `x8` sret matching libc++'s non-trivial return ABI.
#[repr(C)]
struct CppVector {
    begin: *const PhysicalDisplayId,
    end: *const PhysicalDisplayId,
    end_cap: *const PhysicalDisplayId,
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

/// Parse `ro.build.version.release` strings like `"8.1.0"`, `"10"`, `"16"`,
/// `"17"`, or preview codenames like `"Baklava"` into a major Android version.
pub(crate) fn parse_android_version(raw: &str) -> u32 {
    let trimmed = raw.trim();
    let major_str = trimmed.split('.').next().unwrap_or("");
    let digits: String = major_str
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        16 // Preview codename or empty -> assume modern Android
    } else {
        digits.parse::<u32>().unwrap_or(16)
    }
}

// ─── Resolved function pointers ─────────────────────────────────────

struct Functionals {
    android_version: u32,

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
    get_internal_display_token: Option<FnGetInternalDisplayToken>,
    get_built_in_display: Option<FnGetBuiltInDisplay>,
    get_display_state: Option<FnGetDisplayState>,
    get_display_info_legacy: Option<FnGetDisplayInfoLegacy>,
    get_physical_display_ids: Option<FnGetPhysicalDisplayIds>,
    get_physical_display_token: Option<FnGetPhysicalDisplayToken>,
    transaction_ctor: Option<FnTransactionCtor>,
    transaction_dtor: Option<FnTransactionDtor>,
    transaction_set_layer: Option<FnTransactionSetLayer>,
    transaction_set_flags: Option<FnTransactionSetFlags>,
    transaction_set_trusted_overlay: Option<FnTransactionSetTrustedOverlay>,
    transaction_apply_2arg: Option<FnTransactionApply2>,
    transaction_apply_1arg: Option<FnTransactionApply1>,
    surface_control_validate: Option<FnSurfaceControlValidate>,
    surface_control_get_surface: Option<FnSurfaceControlGetSurface>,
    surface_control_disconnect: Option<FnSurfaceControlDisconnect>,
}

impl Functionals {
    /// Detect Android major version from system property `ro.build.version.release`.
    fn detect_android_version() -> u32 {
        let mut buf = [0u8; 128];
        let prop = CString::new("ro.build.version.release").unwrap();
        let len = unsafe { __system_property_get(prop.as_ptr(), buf.as_mut_ptr() as *mut c_char) };
        if len > 0 {
            let s = std::str::from_utf8(&buf[..len as usize]).unwrap_or("");
            parse_android_version(s)
        } else {
            16
        }
    }

    fn resolve<T: Copy>(lib: &libloading::Library, symbol: &[u8]) -> Option<T> {
        unsafe { lib.get::<T>(symbol).ok().map(|sym| *sym) }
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

        // ── Resolve base symbols ────────────────────────────────────
        let mut f = Functionals {
            android_version: version,
            ref_base_inc_strong: Self::resolve(&libutils, b"_ZNK7android7RefBase9incStrongEPKv\0"),
            ref_base_dec_strong: Self::resolve(&libutils, b"_ZNK7android7RefBase9decStrongEPKv\0"),
            string8_ctor: Self::resolve(&libutils, b"_ZN7android7String8C2EPKc\0"),
            string8_dtor: Self::resolve(&libutils, b"_ZN7android7String8D2Ev\0"),
            layer_metadata_ctor: Self::resolve(&libgui, b"_ZN7android13LayerMetadataC2Ev\0"),
            layer_metadata_dtor: Self::resolve(&libgui, b"_ZN7android13LayerMetadataD2Ev\0")
                .or_else(|| Self::resolve(&libgui, b"_ZN7android13LayerMetadataD1Ev\0")),
            layer_metadata_set_int32: Self::resolve(
                &libgui,
                b"_ZN7android13LayerMetadata8setInt32Eji\0",
            ),
            scc_ctor: Self::resolve(&libgui, b"_ZN7android21SurfaceComposerClientC2Ev\0"),
            scc_create_surface: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijRKNS_2spINS_7IBinderEEENS_13LayerMetadataEPj\0",
            ),
            scc_create_surface_v9: None,
            get_internal_display_token: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient23getInternalDisplayTokenEv\0",
            ),
            get_built_in_display: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient17getBuiltInDisplayEi\0",
            ),
            get_display_state: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient15getDisplayStateERKNS_2spINS_7IBinderEEEPNS_2ui12DisplayStateE\0",
            ),
            get_display_info_legacy: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient14getDisplayInfoERKNS_2spINS_7IBinderEEEPNS_11DisplayInfoE\0",
            ),
            get_physical_display_ids: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient21getPhysicalDisplayIdsEv\0",
            ),
            get_physical_display_token: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient23getPhysicalDisplayTokenENS_17PhysicalDisplayIdE\0",
            ),
            transaction_ctor: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11TransactionC2Ev\0",
            ),
            transaction_dtor: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11TransactionD2Ev\0",
            )
            .or_else(|| {
                Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient11TransactionD1Ev\0",
                )
            }),
            transaction_set_layer: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11Transaction8setLayerERKNS_2spINS_14SurfaceControlEEEi\0",
            ),
            transaction_set_flags: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11Transaction8setFlagsERKNS_2spINS_14SurfaceControlEEEjj\0",
            ),
            transaction_set_trusted_overlay: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11Transaction17setTrustedOverlayERKNS_2spINS_14SurfaceControlEEEb\0",
            ),
            transaction_apply_2arg: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11Transaction5applyEbb\0",
            ),
            transaction_apply_1arg: Self::resolve(
                &libgui,
                b"_ZN7android21SurfaceComposerClient11Transaction5applyEb\0",
            ),
            surface_control_validate: Self::resolve(
                &libgui,
                b"_ZNK7android14SurfaceControl8validateEv\0",
            ),
            surface_control_get_surface: Self::resolve(
                &libgui,
                b"_ZN7android14SurfaceControl10getSurfaceEv\0",
            ),
            surface_control_disconnect: Self::resolve(
                &libgui,
                b"_ZN7android14SurfaceControl10disconnectEv\0",
            ),
        };

        // ── Apply per-version patches ───────────────────────────────
        match version {
            15.. => {
                // Android 15, 16, 17+
                f.layer_metadata_ctor =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataC2Ev\0")
                        .or(f.layer_metadata_ctor);
                f.layer_metadata_dtor =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataD2Ev\0")
                        .or_else(|| Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataD1Ev\0"))
                        .or(f.layer_metadata_dtor);
                f.scc_create_surface = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjiiRKNS_2spINS_7IBinderEEENS_3gui13LayerMetadataEPj\0",
                )
                .or(f.scc_create_surface);
                f.layer_metadata_set_int32 =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadata8setInt32Eji\0")
                        .or(f.layer_metadata_set_int32);
            }
            14 => {
                f.layer_metadata_ctor =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataC2Ev\0")
                        .or(f.layer_metadata_ctor);
                f.layer_metadata_dtor =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataD2Ev\0")
                        .or_else(|| Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadataD1Ev\0"))
                        .or(f.layer_metadata_dtor);
                f.scc_create_surface = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjiiRKNS_2spINS_7IBinderEEENS_3gui13LayerMetadataEPj\0",
                )
                .or(f.scc_create_surface);
                f.layer_metadata_set_int32 =
                    Self::resolve(&libgui, b"_ZN7android3gui13LayerMetadata8setInt32Eji\0")
                        .or(f.layer_metadata_set_int32);
            }
            13 | 12 => {
                // Base symbols already cover Android 12 & 13 (apply_1arg resolved above).
            }
            11 => {
                f.scc_create_surface = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlENS_13LayerMetadataEPj\0",
                )
                .or(f.scc_create_surface);
                f.surface_control_get_surface =
                    Self::resolve(&libgui, b"_ZNK7android14SurfaceControl10getSurfaceEv\0")
                        .or(f.surface_control_get_surface);
            }
            10 => {
                f.scc_create_surface = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlENS_13LayerMetadataE\0",
                )
                .or(f.scc_create_surface);
                f.surface_control_get_surface =
                    Self::resolve(&libgui, b"_ZNK7android14SurfaceControl10getSurfaceEv\0")
                        .or(f.surface_control_get_surface);
            }
            9 => {
                f.scc_create_surface_v9 = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlEii\0",
                );
                f.surface_control_get_surface =
                    Self::resolve(&libgui, b"_ZNK7android14SurfaceControl10getSurfaceEv\0")
                        .or(f.surface_control_get_surface);
            }
            8 => {
                f.scc_create_surface_v9 = Self::resolve(
                    &libgui,
                    b"_ZN7android21SurfaceComposerClient13createSurfaceERKNS_7String8EjjijPNS_14SurfaceControlEjj\0",
                );
                f.surface_control_get_surface =
                    Self::resolve(&libgui, b"_ZNK7android14SurfaceControl10getSurfaceEv\0")
                        .or(f.surface_control_get_surface);
            }
            _ => {}
        }

        if f.scc_ctor.is_none() {
            return Err("Failed to resolve SurfaceComposerClient constructor".into());
        }
        if f.scc_create_surface.is_none() && f.scc_create_surface_v9.is_none() {
            return Err("Failed to resolve SurfaceComposerClient::createSurface".into());
        }
        if f.ref_base_inc_strong.is_none() {
            return Err("Failed to resolve RefBase::incStrong".into());
        }

        // Keep libraries mapped for the lifetime of the process so function pointers stay valid.
        std::mem::forget(libgui);
        std::mem::forget(libutils);

        Ok(f)
    }
}

// ─── SurfaceComposerClient ─────────────────────────────────────────

/// Main interface for creating Android floating overlay windows via SurfaceFlinger.
pub struct SurfaceComposerClient {
    /// Opaque storage for the C++ `SurfaceComposerClient` object.
    scc_data: Box<OpaqueStorage>,
    /// Reusable C++ `SurfaceComposerClient::Transaction` (initialized lazily once).
    txn_storage: Option<Box<OpaqueStorage>>,
    /// Cached primary display `IBinder` token (avoids Binder RefBase leaks on polling).
    cached_display_token: Option<StrongPointer>,
    /// Resolved function pointers.
    funcs: Functionals,
    /// Tracks created surfaces for leak-free cleanup.
    surfaces: HashMap<usize, SurfaceControlData>,
    /// Cached display info (throttled to 250 ms).
    display_cache: CachedDisplayInfo,
}

impl SurfaceComposerClient {
    /// Initialize by loading `libgui.so`/`libutils.so` and constructing `SurfaceComposerClient`.
    pub fn new() -> Result<Self, String> {
        let funcs = Functionals::load()?;
        let mut scc_data = Box::new(OpaqueStorage::zeroed());

        unsafe {
            (funcs.scc_ctor.unwrap())(scc_data.as_mut_ptr());
            if let Some(inc) = funcs.ref_base_inc_strong {
                inc(scc_data.as_mut_ptr(), std::ptr::null());
            }
        }

        crate::log_i!(
            "SurfaceComposerClient initialized (Android {})",
            funcs.android_version
        );

        Ok(Self {
            scc_data,
            txn_storage: None,
            cached_display_token: None,
            funcs,
            surfaces: HashMap::new(),
            display_cache: CachedDisplayInfo::new(DISPLAY_POLL_INTERVAL),
        })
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
    ) -> Result<*mut ANativeWindow, String> {
        let version = self.funcs.android_version;
        crate::log_d!(
            "create_surface(name={}, {}x{}, hide={}, secure={}, android={})",
            name,
            width,
            height,
            hide,
            secure,
            version
        );

        let c_name = CString::new(name).map_err(|e| format!("Invalid name: {}", e))?;
        let mut name_storage = OpaqueStorage::zeroed();
        if let Some(ctor) = self.funcs.string8_ctor {
            unsafe { ctor(name_storage.as_mut_ptr(), c_name.as_ptr()) };
        }

        let mut metadata_storage = OpaqueStorage::zeroed();
        let mut metadata_constructed = false;
        if version > 9 {
            if let Some(ctor) = self.funcs.layer_metadata_ctor {
                unsafe { ctor(metadata_storage.as_mut_ptr()) };
                metadata_constructed = true;
            }
        }

        let mut flags: u32 = if secure { 0x80 } else { 0 };

        let mut fake_parent = StrongPointer::default();
        let parent_handle: *mut c_void = if version >= 12 {
            &mut fake_parent as *mut StrongPointer as *mut c_void
        } else {
            std::ptr::null_mut()
        };

        let result: StrongPointer = if version <= 9 {
            let create_fn = self
                .funcs
                .scc_create_surface_v9
                .ok_or("createSurface (v9) not resolved")?;
            let value: i32 = if !secure && hide { 441731 } else { -1 };
            unsafe {
                create_fn(
                    self.scc_data.as_mut_ptr(),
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
            if !secure && hide {
                if version > 9 && version < 12 {
                    if let Some(set) = self.funcs.layer_metadata_set_int32 {
                        unsafe { set(metadata_storage.as_mut_ptr(), 2, 441731) };
                    }
                } else {
                    flags = 0x40;
                }
            }

            let create_fn = self
                .funcs
                .scc_create_surface
                .ok_or("createSurface not resolved")?;
            unsafe {
                create_fn(
                    self.scc_data.as_mut_ptr(),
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

        if version >= 12 {
            if self.txn_storage.is_none() {
                if let Some(ctor) = self.funcs.transaction_ctor {
                    let mut storage = Box::new(OpaqueStorage::zeroed());
                    unsafe { ctor(storage.as_mut_ptr()) };
                    self.txn_storage = Some(storage);
                }
            }
            if let Some(ref mut txn) = self.txn_storage {
                if let Some(set_overlay) = self.funcs.transaction_set_trusted_overlay {
                    unsafe { set_overlay(txn.as_mut_ptr(), &result, true) };
                }
                if version <= 12 {
                    if let Some(apply) = self.funcs.transaction_apply_1arg {
                        unsafe { apply(txn.as_mut_ptr(), false) };
                    }
                } else if let Some(apply) = self.funcs.transaction_apply_2arg {
                    unsafe { apply(txn.as_mut_ptr(), false, true) };
                }
            }
        }

        let get_surface = self
            .funcs
            .surface_control_get_surface
            .ok_or("getSurface not resolved")?;
        let surface_sp = unsafe { get_surface(sc_ptr) };
        let surface_ptr = unsafe { surface_sp.pointer };

        if surface_ptr.is_null() {
            if let Some(dec) = self.funcs.ref_base_dec_strong {
                unsafe { dec(sc_ptr, std::ptr::null()) };
            }
            return Err("getSurface returned null".into());
        }

        let native_window =
            (surface_ptr as usize + SURFACE_TO_NATIVE_WINDOW_OFFSET) as *mut ANativeWindow;

        crate::log_d!(
            "Surface created: sc={:p} surface={:p} window={:p}",
            sc_ptr,
            surface_ptr,
            native_window
        );

        self.surfaces.insert(
            native_window as usize,
            SurfaceControlData {
                control_raw: sc_ptr,
                surface_raw: surface_ptr,
            },
        );

        Ok(native_window)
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
            let get_fn = self
                .funcs
                .get_internal_display_token
                .ok_or("getInternalDisplayToken not resolved")?;
            unsafe { get_fn() }
        } else {
            let get_ids = self
                .funcs
                .get_physical_display_ids
                .ok_or("getPhysicalDisplayIds not resolved")?;
            let ids = unsafe { get_ids() };
            let slice = ids.as_slice();
            if slice.is_empty() {
                return Err("No physical displays found".into());
            }
            let first_id = slice[0];
            let get_token = self
                .funcs
                .get_physical_display_token
                .ok_or("getPhysicalDisplayToken not resolved")?;
            unsafe { get_token(first_id) }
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
                // Token might have been invalidated after display hotplug — refresh once.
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
        window: *mut ANativeWindow,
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

        let key = window as usize;
        let sc_raw = self
            .surfaces
            .get(&key)
            .ok_or_else(|| "Unknown ANativeWindow handle".to_string())?
            .control_raw;

        if self.txn_storage.is_none() {
            let ctor = self
                .funcs
                .transaction_ctor
                .ok_or_else(|| "Transaction constructor not resolved".to_string())?;
            let mut storage = Box::new(OpaqueStorage::zeroed());
            unsafe { ctor(storage.as_mut_ptr()) };
            self.txn_storage = Some(storage);
        }

        let sc_sp = StrongPointer { pointer: sc_raw };
        let flags: u32 = if secure {
            0x80
        } else if hide {
            0x40
        } else {
            0
        };
        let mask: u32 = 0x80 | 0x40;

        let txn = self.txn_storage.as_mut().unwrap();
        unsafe {
            set_flags(txn.as_mut_ptr(), &sc_sp, flags, mask);
        }

        let rc = if version <= 12 {
            let apply = self
                .funcs
                .transaction_apply_1arg
                .ok_or_else(|| "Transaction::apply(bool) not resolved".to_string())?;
            unsafe { apply(txn.as_mut_ptr(), false) }
        } else {
            let apply = self
                .funcs
                .transaction_apply_2arg
                .ok_or_else(|| "Transaction::apply(bool, bool) not resolved".to_string())?;
            unsafe { apply(txn.as_mut_ptr(), false, true) }
        };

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

    /// Destroy a previously created surface cleanly without reverse pointer math.
    pub fn destroy_surface(&mut self, window: *mut ANativeWindow) {
        let key = window as usize;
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
            crate::log_d!("Surface destroyed: {:p}", window);
        }
    }
}

impl Drop for SurfaceComposerClient {
    fn drop(&mut self) {
        let keys: Vec<usize> = self.surfaces.keys().copied().collect();
        for key in keys {
            self.destroy_surface(key as *mut ANativeWindow);
        }

        self.invalidate_display_token();

        if let Some(ref mut txn) = self.txn_storage.take() {
            if let Some(dtor) = self.funcs.transaction_dtor {
                unsafe { dtor(txn.as_mut_ptr()) };
            }
        }

        if let Some(dec) = self.funcs.ref_base_dec_strong {
            unsafe { dec(self.scc_data.as_mut_ptr(), std::ptr::null()) };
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
        assert_eq!(parse_android_version(" 15.1 "), 15);
    }

    #[test]
    fn parses_preview_codenames_as_modern_android() {
        assert_eq!(parse_android_version("Baklava"), 16);
        assert_eq!(parse_android_version("VanillaIceCream"), 16);
        assert_eq!(parse_android_version(""), 16);
    }

    #[test]
    fn strong_pointer_exceeds_16_bytes_for_aarch64_sret() {
        assert!(std::mem::size_of::<StrongPointer>() > 16);
        assert!(std::mem::size_of::<CppVector>() > 16);
    }
}
