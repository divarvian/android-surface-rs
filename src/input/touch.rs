//! Multi-touch `/dev/input` reader with `/dev/uinput` virtual pass-through
//! and per-slot ImGui hit-testing.
//!
//! Architecture:
//! - Scans `/dev/input/event*` for direct multi-touch devices (`ABS_MT_POSITION_X/Y`)
//!   and stores per-device axis bounds (`min_x..max_x`, `min_y..max_y`).
//! - Attempts to create a `/dev/uinput` virtual touchscreen and grab physical
//!   touch devices once (`InputMode::UinputPassthrough`). If `/dev/uinput` or
//!   grabbing is unavailable, automatically falls back to `InputMode::PassiveFallback`
//!   (non-blocking read-only) so the device screen is never locked out.
//! - On every `SYN_REPORT`, newly pressed fingers are hit-tested against the latest
//!   published ImGui window rects in rotated screen coordinates:
//!     * Inside UI rect  -> `CapturedByUi` (forwarded to ImGui only, zero bleed-through).
//!     * Outside UI rect -> `Passthrough` (forwarded to `/dev/uinput` at native rate).
//!
//!   Per-slot isolation means multi-touch works simultaneously in the background app
//!   and the overlay without stuck fingers.

use std::ffi::CString;
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::coords::{
    hit_test_rects, raw_to_screen, scale_raw_to_virtual, ScreenViewport, TouchAxisBounds, UiRect,
};
use super::injector::{InjectionEngine, TouchInjector, PHYSICAL_VIRTUAL_SLOTS};
use super::uinput::{
    eviocgabs, eviocgbit, ioctl_req, InputAbsinfo, InputEvent, VirtualFinger, VirtualTouch,
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TOUCH_MAJOR, ABS_MT_TRACKING_ID,
    EVIOCGRAB, EV_ABS, EV_SYN, MAX_VIRTUAL_SLOTS, SYN_REPORT,
};

const MAX_SLOTS: usize = 10;
const MAX_DEVICES: usize = 5;
const READ_BATCH_SIZE: usize = 64;

/// Active touch transport mode (displayed in Debug tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// Physical touch grabbed once; non-UI slots forwarded via `/dev/uinput`.
    UinputPassthrough,
    /// Read-only passive sniffing (no grab, used if `/dev/uinput` is unavailable).
    PassiveFallback,
    /// No `/dev/input` access at all.
    Dummy,
}

impl InputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            InputMode::UinputPassthrough => "uinput pass-through (zero bleed)",
            InputMode::PassiveFallback => "passive fallback (read-only)",
            InputMode::Dummy => "disabled (no /dev/input)",
        }
    }
}

#[derive(Clone, Copy)]
struct TouchDevice {
    fd: RawFd,
    bounds: TouchAxisBounds,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotCapture {
    Undecided,
    CapturedByUi,
    Passthrough,
}

#[derive(Clone, Copy)]
struct SlotState {
    tracking_id: i32,
    virtual_tid: i32,
    virtual_slot: Option<usize>,
    raw_x: i32,
    raw_y: i32,
    touch_major: i32,
    active: bool,
    capture: SlotCapture,
}

impl Default for SlotState {
    fn default() -> Self {
        Self {
            tracking_id: -1,
            virtual_tid: -1,
            virtual_slot: None,
            raw_x: 0,
            raw_y: 0,
            touch_major: 0,
            active: false,
            capture: SlotCapture::Undecided,
        }
    }
}

struct DeviceSlots {
    current_slot: usize,
    slots: [SlotState; MAX_SLOTS],
}

impl Default for DeviceSlots {
    fn default() -> Self {
        Self {
            current_slot: 0,
            slots: [SlotState::default(); MAX_SLOTS],
        }
    }
}

/// Pure, testable MT-B event router separating UI-captured fingers from `/dev/uinput` passthrough.
struct TouchRouterState {
    dev_slots: Vec<DeviceSlots>,
    next_virtual_tid: i32,
    virt_slot_in_use: [bool; PHYSICAL_VIRTUAL_SLOTS],
}

impl TouchRouterState {
    fn new(device_count: usize) -> Self {
        Self {
            dev_slots: (0..device_count).map(|_| DeviceSlots::default()).collect(),
            next_virtual_tid: 1,
            virt_slot_in_use: [false; PHYSICAL_VIRTUAL_SLOTS],
        }
    }

    fn apply_abs_event(&mut self, dev_idx: usize, code: u16, value: i32) {
        let state = &mut self.dev_slots[dev_idx];
        match code {
            ABS_MT_SLOT => {
                if value >= 0 && (value as usize) < MAX_SLOTS {
                    state.current_slot = value as usize;
                }
            }
            ABS_MT_TRACKING_ID => {
                let slot = &mut state.slots[state.current_slot];
                slot.tracking_id = value;
                if let Some(vs) = slot.virtual_slot.take() {
                    self.virt_slot_in_use[vs] = false;
                }
                slot.active = value != -1;
                slot.capture = SlotCapture::Undecided;
                slot.virtual_tid = -1;
            }
            ABS_MT_POSITION_X => {
                state.slots[state.current_slot].raw_x = value;
            }
            ABS_MT_POSITION_Y => {
                state.slots[state.current_slot].raw_y = value;
            }
            ABS_MT_TOUCH_MAJOR => {
                state.slots[state.current_slot].touch_major = value;
            }
            _ => {}
        }
    }

    /// Process a batch of evdev events, invoking `on_syn_report` immediately upon every
    /// `EV_SYN / SYN_REPORT` so fast `DOWN -> SYN_REPORT -> UP -> SYN_REPORT` taps in
    /// a single `read()` batch are never collapsed or dropped.
    fn process_event_batch<F>(
        &mut self,
        dev_idx: usize,
        events: &[InputEvent],
        mut on_syn_report: F,
    ) where
        F: FnMut(&mut Self),
    {
        for ev in events {
            if ev.type_ == EV_ABS {
                self.apply_abs_event(dev_idx, ev.code, ev.value);
            } else if ev.type_ == EV_SYN && ev.code == SYN_REPORT {
                on_syn_report(self);
            }
        }
    }

    /// Run hit-testing on newly active slots and build the current UI touch point +
    /// passthrough `VirtualFinger` snapshot.
    fn compute_frame(
        &mut self,
        dev_bounds: &[TouchAxisBounds],
        viewport: ScreenViewport,
        ui_rects: &[UiRect],
        virt_range: Option<(i32, i32)>,
    ) -> (Option<(f32, f32)>, [VirtualFinger; MAX_VIRTUAL_SLOTS]) {
        let mut ui_touch: Option<(f32, f32)> = None;
        let mut virt_fingers = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];

        for (dev_idx, &bounds) in dev_bounds.iter().enumerate() {
            for slot in &mut self.dev_slots[dev_idx].slots {
                if !slot.active {
                    continue;
                }

                let screen_pt = raw_to_screen(slot.raw_x, slot.raw_y, bounds, viewport);

                // Decide ownership once when the finger first touches down.
                if slot.capture == SlotCapture::Undecided {
                    let hit_ui = match screen_pt {
                        Some((sx, sy)) => hit_test_rects(sx, sy, ui_rects),
                        None => false,
                    };
                    slot.capture = if hit_ui {
                        SlotCapture::CapturedByUi
                    } else {
                        SlotCapture::Passthrough
                    };
                }

                match slot.capture {
                    SlotCapture::CapturedByUi => {
                        if ui_touch.is_none() {
                            ui_touch = screen_pt;
                        }
                    }
                    SlotCapture::Passthrough => {
                        if let Some((virt_max_x, virt_max_y)) = virt_range {
                            // Allocate a stable virtual slot for the finger's lifetime
                            if slot.virtual_slot.is_none() {
                                if let Some(free_slot) =
                                    self.virt_slot_in_use.iter().position(|&used| !used)
                                {
                                    self.virt_slot_in_use[free_slot] = true;
                                    slot.virtual_slot = Some(free_slot);
                                    slot.virtual_tid = self.next_virtual_tid;
                                    self.next_virtual_tid = if self.next_virtual_tid >= 65000 {
                                        1
                                    } else {
                                        self.next_virtual_tid + 1
                                    };
                                }
                            }
                            if let Some(vs) = slot.virtual_slot {
                                let (vx, vy) = scale_raw_to_virtual(
                                    slot.raw_x, slot.raw_y, bounds, virt_max_x, virt_max_y,
                                );
                                virt_fingers[vs] = VirtualFinger {
                                    active: true,
                                    tracking_id: slot.virtual_tid,
                                    x: vx,
                                    y: vy,
                                    touch_major: slot.touch_major,
                                };
                            }
                        }
                    }
                    SlotCapture::Undecided => {}
                }
            }
        }

        (ui_touch, virt_fingers)
    }
}

fn publish_ui_pointer(
    ptr: &mut UiPointerState,
    ui_touch: Option<(f32, f32)>,
    ui_activity_seq: &AtomicU64,
) {
    if let Some((sx, sy)) = ui_touch {
        if !ptr.down && ptr.pending_press.is_none() {
            ptr.pending_press = Some((sx, sy));
        }
        ptr.x = sx;
        ptr.y = sy;
        ptr.down = true;
        ui_activity_seq.fetch_add(1, Ordering::Relaxed);
    } else {
        if ptr.down {
            ui_activity_seq.fetch_add(1, Ordering::Relaxed);
        }
        ptr.down = false;
    }
}

/// Shared state published by the render thread for instant hit-testing & rotation sync.
struct OverlayHitState {
    viewport: ScreenViewport,
    ui_rects: Vec<UiRect>,
}

/// Shared pointer state produced by the input thread and consumed by ImGui each frame.
#[derive(Default)]
struct UiPointerState {
    x: f32,
    y: f32,
    down: bool,
    /// Latched finger-down position so ultra-fast taps (< 1 render frame) are never dropped.
    pending_press: Option<(f32, f32)>,
}

/// 4-state touchscreen-to-ImGui pointer machine.
///
/// Guarantees Dear ImGui ALWAYS receives one hover frame (`mouse_pos = [x, y], mouse_down = false`)
/// before `mouse_down = true`, so `HoveredIdPreviousFrame` matches the tapped widget and
/// `StartMouseMovingWindow()` never hijacks collapse/tab/checkbox/slider clicks.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PointerPhase {
    Idle,
    Hovering { x: f32, y: f32 },
    Pressed { x: f32, y: f32 },
    Released { x: f32, y: f32 },
}

fn step_pointer_phase(
    phase: PointerPhase,
    is_down: bool,
    cur_x: f32,
    cur_y: f32,
    pending_press: Option<(f32, f32)>,
) -> (PointerPhase, [f32; 2], bool) {
    match phase {
        PointerPhase::Idle | PointerPhase::Released { .. } => {
            if let Some((px, py)) = pending_press {
                (PointerPhase::Hovering { x: px, y: py }, [px, py], false)
            } else if is_down {
                (
                    PointerPhase::Hovering { x: cur_x, y: cur_y },
                    [cur_x, cur_y],
                    false,
                )
            } else {
                (PointerPhase::Idle, [-f32::MAX, -f32::MAX], false)
            }
        }
        PointerPhase::Hovering { x, y } => {
            let (px, py) = if is_down { (cur_x, cur_y) } else { (x, y) };
            (PointerPhase::Pressed { x: px, y: py }, [px, py], true)
        }
        PointerPhase::Pressed { x, y } => {
            if is_down {
                (
                    PointerPhase::Pressed { x: cur_x, y: cur_y },
                    [cur_x, cur_y],
                    true,
                )
            } else {
                (PointerPhase::Released { x, y }, [x, y], false)
            }
        }
    }
}

pub struct InputManager {
    devices: Vec<TouchDevice>,
    grabbed_fds: Vec<RawFd>,
    mode: InputMode,
    running: Arc<AtomicBool>,
    reader_thread: Option<std::thread::JoinHandle<()>>,
    virtual_touch: Option<VirtualTouch>,
    overlay_state: Arc<Mutex<OverlayHitState>>,
    ui_pointer: Arc<Mutex<UiPointerState>>,
    ui_activity_seq: Arc<AtomicU64>,
    injector: TouchInjector,
    shutdown_fd: [RawFd; 2],
    inject_wake_fd: [RawFd; 2],
    pointer_phase: PointerPhase,
}

impl InputManager {
    /// Create a no-op `InputManager` (used when `/dev/input` is unavailable).
    pub fn dummy() -> Self {
        Self {
            devices: Vec::new(),
            grabbed_fds: Vec::new(),
            mode: InputMode::Dummy,
            running: Arc::new(AtomicBool::new(false)),
            reader_thread: None,
            virtual_touch: None,
            overlay_state: Arc::new(Mutex::new(OverlayHitState {
                viewport: ScreenViewport::default(),
                ui_rects: Vec::new(),
            })),
            ui_pointer: Arc::new(Mutex::new(UiPointerState::default())),
            ui_activity_seq: Arc::new(AtomicU64::new(0)),
            injector: TouchInjector::disabled(),
            shutdown_fd: [-1, -1],
            inject_wake_fd: [-1, -1],
            pointer_phase: PointerPhase::Idle,
        }
    }

    /// Discover touch devices and initialize `/dev/uinput` pass-through (with passive fallback).
    pub fn new(initial_viewport: ScreenViewport) -> Result<Self, String> {
        let mut devices = Vec::new();

        // Collect and sort `/dev/input/event*` deterministically so event0/event1 is primary.
        let mut paths: Vec<String> = std::fs::read_dir("/dev/input")
            .map_err(|e| format!("Failed to read /dev/input: {}", e))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path().to_string_lossy().into_owned())
            .filter(|p| p.contains("event"))
            .collect();
        paths.sort();

        for path_str in paths {
            if devices.len() >= MAX_DEVICES {
                break;
            }
            let Ok(c_path) = CString::new(path_str.as_str()) else {
                continue;
            };
            unsafe {
                let fd = libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK);
                if fd < 0 {
                    continue;
                }

                // Verify EV_ABS bitmask actually advertises ABS_MT_POSITION_X (53) & Y (54)
                let mut abs_bits = [0u8; 16];
                let bit_res = libc::ioctl(
                    fd,
                    ioctl_req(eviocgbit(EV_ABS as u32, abs_bits.len() as u32)),
                    abs_bits.as_mut_ptr(),
                );
                let has_mt_x = bit_res > 0
                    && ((abs_bits[ABS_MT_POSITION_X as usize / 8]
                        & (1 << (ABS_MT_POSITION_X as usize % 8)))
                        != 0);
                let has_mt_y = bit_res > 0
                    && ((abs_bits[ABS_MT_POSITION_Y as usize / 8]
                        & (1 << (ABS_MT_POSITION_Y as usize % 8)))
                        != 0);

                if !has_mt_x || !has_mt_y {
                    libc::close(fd);
                    continue;
                }

                let mut abs_x = InputAbsinfo::default();
                let mut abs_y = InputAbsinfo::default();
                let res_x = libc::ioctl(fd, ioctl_req(eviocgabs(ABS_MT_POSITION_X)), &mut abs_x);
                let res_y = libc::ioctl(fd, ioctl_req(eviocgabs(ABS_MT_POSITION_Y)), &mut abs_y);

                let bounds = TouchAxisBounds {
                    min_x: abs_x.minimum,
                    max_x: abs_x.maximum,
                    min_y: abs_y.minimum,
                    max_y: abs_y.maximum,
                };

                if res_x >= 0 && res_y >= 0 && bounds.is_valid() {
                    crate::log_i!(
                        "Found touch device {} (x={}..{}, y={}..{})",
                        path_str,
                        bounds.min_x,
                        bounds.max_x,
                        bounds.min_y,
                        bounds.max_y
                    );
                    devices.push(TouchDevice { fd, bounds });
                } else {
                    libc::close(fd);
                }
            }
        }

        if devices.is_empty() {
            return Err("No multi-touch input devices found in /dev/input".into());
        }

        let mut shutdown_fd = [-1, -1];
        let mut inject_wake_fd = [-1, -1];
        unsafe {
            if libc::pipe(shutdown_fd.as_mut_ptr()) < 0 {
                for dev in &devices {
                    libc::close(dev.fd);
                }
                return Err("Failed to create shutdown pipe".into());
            }
            if libc::pipe(inject_wake_fd.as_mut_ptr()) < 0 {
                libc::close(shutdown_fd[0]);
                libc::close(shutdown_fd[1]);
                for dev in &devices {
                    libc::close(dev.fd);
                }
                return Err("Failed to create injector wakeup pipe".into());
            }
            // Non-blocking read/write ends so draining or signaling never stalls
            for &fd in &inject_wake_fd {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
            }
        }

        // Try creating `/dev/uinput` virtual touchscreen and grabbing physical devices.
        let primary = devices[0];
        let virt_span_x = (primary.bounds.max_x - primary.bounds.min_x).max(1);
        let virt_span_y = (primary.bounds.max_y - primary.bounds.min_y).max(1);

        let mut grabbed_fds = Vec::new();
        let (virtual_touch, mode) = match VirtualTouch::create(primary.fd, virt_span_x, virt_span_y)
        {
            Ok(mut vt) => {
                for dev in &devices {
                    let res =
                        unsafe { libc::ioctl(dev.fd, ioctl_req(EVIOCGRAB), 1 as libc::c_int) };
                    if res == 0 {
                        grabbed_fds.push(dev.fd);
                    } else {
                        crate::log_w!(
                            "EVIOCGRAB failed on fd {}: {}",
                            dev.fd,
                            std::io::Error::last_os_error()
                        );
                    }
                }

                if grabbed_fds.is_empty() {
                    crate::log_w!(
                        "Could not grab any physical touch device; falling back to passive mode"
                    );
                    vt.destroy();
                    (None, InputMode::PassiveFallback)
                } else {
                    (Some(vt), InputMode::UinputPassthrough)
                }
            }
            Err(e) => {
                crate::log_w!(
                    "uinput unavailable ({}); using passive read-only fallback",
                    e
                );
                (None, InputMode::PassiveFallback)
            }
        };

        let injector = TouchInjector::new(mode == InputMode::UinputPassthrough, inject_wake_fd[1]);

        Ok(Self {
            devices,
            grabbed_fds,
            mode,
            running: Arc::new(AtomicBool::new(false)),
            reader_thread: None,
            virtual_touch,
            overlay_state: Arc::new(Mutex::new(OverlayHitState {
                viewport: initial_viewport,
                ui_rects: Vec::new(),
            })),
            ui_pointer: Arc::new(Mutex::new(UiPointerState::default())),
            ui_activity_seq: Arc::new(AtomicU64::new(0)),
            injector,
            shutdown_fd,
            inject_wake_fd,
            pointer_phase: PointerPhase::Idle,
        })
    }

    pub fn mode(&self) -> InputMode {
        self.mode
    }

    /// Obtain a cloneable handle for non-blocking touch injection over `/dev/uinput`.
    pub fn injector(&self) -> TouchInjector {
        self.injector.clone()
    }

    /// Monotonic counter incremented whenever a UI touch event is processed.
    pub fn ui_activity_seq(&self) -> u64 {
        self.ui_activity_seq.load(Ordering::Relaxed)
    }

    /// Returns `true` if the ImGui pointer state machine is currently mid-touch or releasing.
    pub fn is_ui_touch_active(&self) -> bool {
        self.pointer_phase != PointerPhase::Idle
    }

    /// Update screen orientation/dimensions and active ImGui window rects for hit-testing.
    ///
    /// Reuses the internal rect buffer capacity to avoid per-frame allocations.
    pub fn set_overlay_state(&self, viewport: ScreenViewport, ui_rects: impl AsRef<[UiRect]>) {
        if let Ok(mut guard) = self.overlay_state.lock() {
            guard.viewport = viewport;
            guard.ui_rects.clear();
            guard.ui_rects.extend_from_slice(ui_rects.as_ref());
        }
    }

    /// Update only the screen viewport (e.g. immediately upon rotation detection).
    pub fn set_viewport(&self, viewport: ScreenViewport) {
        if let Ok(mut guard) = self.overlay_state.lock() {
            guard.viewport = viewport;
        }
    }

    /// Spawn the background touch reader / passthrough thread.
    pub fn start(&mut self) -> Result<(), String> {
        if self.mode == InputMode::Dummy || self.devices.is_empty() {
            return Ok(());
        }
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.running.store(true, Ordering::SeqCst);

        let running = self.running.clone();
        let overlay_state = self.overlay_state.clone();
        let ui_pointer = self.ui_pointer.clone();
        let ui_activity_seq = self.ui_activity_seq.clone();
        let injector = self.injector.clone();
        let devices = self.devices.clone();
        let shutdown_read_fd = self.shutdown_fd[0];
        let inject_wake_read_fd = self.inject_wake_fd[0];
        let mode = self.mode;
        // Move VirtualTouch into the reader thread so it's owned exclusively without lock contention.
        let mut virtual_touch = self.virtual_touch.take();

        self.reader_thread = Some(std::thread::spawn(move || {
            let mut poll_fds = Vec::with_capacity(2 + devices.len());
            poll_fds.push(libc::pollfd {
                fd: shutdown_read_fd,
                events: libc::POLLIN,
                revents: 0,
            });
            poll_fds.push(libc::pollfd {
                fd: inject_wake_read_fd,
                events: libc::POLLIN,
                revents: 0,
            });
            for dev in &devices {
                poll_fds.push(libc::pollfd {
                    fd: dev.fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
            }

            let dev_bounds: Vec<TouchAxisBounds> = devices.iter().map(|d| d.bounds).collect();
            let mut router = TouchRouterState::new(devices.len());
            let mut read_buf = [InputEvent::default(); READ_BATCH_SIZE];
            let mut injection_engine = InjectionEngine::default();
            let mut pending_cmds = Vec::with_capacity(8);
            let mut ui_rects_scratch: Vec<UiRect> = Vec::with_capacity(8);

            let mut flush_frame = |router: &mut TouchRouterState,
                                   virtual_touch: &mut Option<VirtualTouch>,
                                   injection_engine: &mut InjectionEngine,
                                   publish_ui: bool| {
                let viewport = match overlay_state.lock() {
                    Ok(guard) => {
                        ui_rects_scratch.clear();
                        ui_rects_scratch.extend_from_slice(&guard.ui_rects);
                        guard.viewport
                    }
                    Err(_) => return,
                };

                let virt_range = if mode == InputMode::UinputPassthrough {
                    virtual_touch.as_ref().map(|vt| (vt.max_x(), vt.max_y()))
                } else {
                    None
                };

                let (ui_touch, mut virt_fingers) =
                    router.compute_frame(&dev_bounds, viewport, &ui_rects_scratch, virt_range);

                if publish_ui {
                    if let Ok(mut ptr) = ui_pointer.lock() {
                        publish_ui_pointer(&mut ptr, ui_touch, &ui_activity_seq);
                    }
                }

                // Merge injected fingers into dedicated slots 8..10 and flush to `/dev/uinput`
                if let Some(ref mut vt) = virtual_touch {
                    let _ = injection_engine.step_into(
                        std::time::Instant::now(),
                        viewport,
                        vt.max_x(),
                        vt.max_y(),
                        &mut virt_fingers,
                    );
                    vt.sync_fingers(&virt_fingers);
                }
            };

            while running.load(Ordering::SeqCst) {
                let poll_timeout_ms = if injection_engine.has_timed_gesture() {
                    8 // ~120 Hz smooth interpolation during active tap/swipe
                } else {
                    -1 // 0% CPU sleep when idle
                };

                let ret = unsafe {
                    libc::poll(
                        poll_fds.as_mut_ptr(),
                        poll_fds.len() as libc::nfds_t,
                        poll_timeout_ms,
                    )
                };

                if ret < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EINTR) {
                        continue; // Interrupted by signal; re-check `running` and continue.
                    }
                    crate::log_e!("Input poll() failed: {}", err);
                    break;
                }

                if (poll_fds[0].revents & libc::POLLIN) != 0 {
                    break; // Clean shutdown requested via pipe
                }

                let mut inject_dirty = false;
                if (poll_fds[1].revents & libc::POLLIN) != 0 {
                    // Drain wakeup pipe bytes
                    let mut drain = [0u8; 64];
                    loop {
                        let n = unsafe {
                            libc::read(
                                inject_wake_read_fd,
                                drain.as_mut_ptr() as *mut libc::c_void,
                                drain.len(),
                            )
                        };
                        if n <= 0 {
                            break;
                        }
                    }
                    pending_cmds.clear();
                    injector.drain_commands(&mut pending_cmds);
                    if injection_engine.apply_commands(&pending_cmds, std::time::Instant::now()) {
                        inject_dirty = true;
                    }
                } else if ret == 0 && injection_engine.has_timed_gesture() {
                    // Timed tick for active tap/swipe
                    inject_dirty = true;
                }

                let mut flushed_uinput = false;

                for (dev_idx, dev) in devices.iter().enumerate() {
                    let revents = poll_fds[dev_idx + 2].revents;
                    if (revents & libc::POLLIN) == 0 {
                        continue;
                    }

                    // Drain all queued events from this non-blocking fd in batches.
                    loop {
                        let bytes = unsafe {
                            libc::read(
                                dev.fd,
                                read_buf.as_mut_ptr() as *mut libc::c_void,
                                std::mem::size_of_val(&read_buf),
                            )
                        };

                        if bytes <= 0 {
                            let err = std::io::Error::last_os_error();
                            if err.raw_os_error() == Some(libc::EINTR) {
                                continue;
                            }
                            break; // EAGAIN / EWOULDBLOCK or EOF
                        }

                        let ev_count = (bytes as usize) / std::mem::size_of::<InputEvent>();

                        // Flush immediately on every SYN_REPORT within the batch so fast
                        // DOWN -> SYN_REPORT -> UP -> SYN_REPORT taps are never dropped.
                        router.process_event_batch(dev_idx, &read_buf[..ev_count], |router| {
                            flush_frame(router, &mut virtual_touch, &mut injection_engine, true);
                            flushed_uinput = true;
                        });

                        if ev_count < READ_BATCH_SIZE {
                            break;
                        }
                    }
                }

                if inject_dirty && !flushed_uinput {
                    flush_frame(
                        &mut router,
                        &mut virtual_touch,
                        &mut injection_engine,
                        false,
                    );
                }
            }

            // Ensure virtual fingers are released and `/dev/uinput` is destroyed before thread exits.
            if let Some(mut vt) = virtual_touch {
                vt.destroy();
            }
        }));

        Ok(())
    }

    /// Forward touch pointer state to Dear ImGui IO (call once per frame before `render_frame`).
    ///
    /// Uses a 4-state touch sequence (`Idle -> Hovering -> Pressed -> Released -> Idle`)
    /// so widgets (collapse arrow, tabs, checkboxes, sliders) always receive a hover frame
    /// before press, and fast taps are never lost between frames.
    pub fn update_imgui(&mut self, io: &mut imgui::Io) {
        let Ok(mut ptr) = self.ui_pointer.lock() else {
            return;
        };

        let pending = match self.pointer_phase {
            PointerPhase::Idle | PointerPhase::Released { .. } => ptr.pending_press.take(),
            _ => None,
        };
        let (next_phase, mouse_pos, mouse_down) =
            step_pointer_phase(self.pointer_phase, ptr.down, ptr.x, ptr.y, pending);

        self.pointer_phase = next_phase;
        io.mouse_pos = mouse_pos;
        io.mouse_down[0] = mouse_down;
    }

    /// Idempotent cleanup: stops reader thread, destroys `/dev/uinput`, releases all
    /// `EVIOCGRAB`s, and closes every open file descriptor (even if `start()` was never called).
    pub fn shutdown(&mut self) {
        self.injector.disable();

        if self.running.swap(false, Ordering::SeqCst) {
            if self.shutdown_fd[1] >= 0 {
                unsafe {
                    let buf = [1u8];
                    libc::write(self.shutdown_fd[1], buf.as_ptr() as *const libc::c_void, 1);
                }
            }
            if let Some(handle) = self.reader_thread.take() {
                let _ = handle.join();
            }
        }

        if let Some(mut vt) = self.virtual_touch.take() {
            vt.destroy();
        }

        for &fd in &self.grabbed_fds {
            unsafe {
                libc::ioctl(fd, ioctl_req(EVIOCGRAB), 0 as libc::c_int);
            }
        }
        self.grabbed_fds.clear();

        for dev in self.devices.drain(..) {
            unsafe {
                libc::close(dev.fd);
            }
        }

        for fd in &mut self.shutdown_fd {
            if *fd >= 0 {
                unsafe {
                    libc::close(*fd);
                }
                *fd = -1;
            }
        }

        for fd in &mut self.inject_wake_fd {
            if *fd >= 0 {
                unsafe {
                    libc::close(*fd);
                }
                *fd = -1;
            }
        }
    }
}

impl Drop for InputManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_tap_delivers_hover_then_press_then_release_then_park() {
        // Finger tapped and already lifted before Frame 1 (`is_down = false`, `pending_press = Some`)
        let (p1, pos1, down1) = step_pointer_phase(
            PointerPhase::Idle,
            false,
            300.0,
            400.0,
            Some((300.0, 400.0)),
        );
        assert_eq!(pos1, [300.0, 400.0]);
        assert!(!down1); // Frame 1: hover only

        let (p2, pos2, down2) = step_pointer_phase(p1, false, 300.0, 400.0, None);
        assert_eq!(pos2, [300.0, 400.0]);
        assert!(down2); // Frame 2: press

        let (p3, pos3, down3) = step_pointer_phase(p2, false, 300.0, 400.0, None);
        assert_eq!(pos3, [300.0, 400.0]);
        assert!(!down3); // Frame 3: release at exact coords

        let (p4, pos4, down4) = step_pointer_phase(p3, false, 300.0, 400.0, None);
        assert_eq!(p4, PointerPhase::Idle);
        assert_eq!(pos4, [-f32::MAX, -f32::MAX]);
        assert!(!down4); // Frame 4: parked
    }

    #[test]
    fn hold_and_drag_tracks_movement_smoothly() {
        let (p1, pos1, down1) =
            step_pointer_phase(PointerPhase::Idle, true, 100.0, 200.0, Some((100.0, 200.0)));
        assert_eq!(pos1, [100.0, 200.0]);
        assert!(!down1);

        let (p2, pos2, down2) = step_pointer_phase(p1, true, 120.0, 210.0, None);
        assert_eq!(pos2, [120.0, 210.0]);
        assert!(down2);

        let (p3, pos3, down3) = step_pointer_phase(p2, true, 180.0, 250.0, None);
        assert_eq!(pos3, [180.0, 250.0]);
        assert!(down3);

        let (p4, pos4, down4) = step_pointer_phase(p3, false, 180.0, 250.0, None);
        assert_eq!(pos4, [180.0, 250.0]);
        assert!(!down4);

        let (p5, pos5, _) = step_pointer_phase(p4, false, 180.0, 250.0, None);
        assert_eq!(p5, PointerPhase::Idle);
        assert_eq!(pos5, [-f32::MAX, -f32::MAX]);
    }

    fn ev(type_: u16, code: u16, value: i32) -> InputEvent {
        InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_,
            code,
            value,
        }
    }

    #[test]
    fn single_batch_fast_tap_inside_ui_rect_is_not_dropped() {
        let bounds = [TouchAxisBounds {
            min_x: 0,
            max_x: 1000,
            min_y: 0,
            max_y: 2000,
        }];
        let viewport = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };
        let ui_rects = [UiRect::new(100.0, 100.0, 400.0, 400.0)];

        // Single evdev read() batch containing DOWN -> SYN_REPORT -> UP -> SYN_REPORT
        let batch = [
            ev(EV_ABS, ABS_MT_SLOT, 0),
            ev(EV_ABS, ABS_MT_TRACKING_ID, 77),
            ev(EV_ABS, ABS_MT_POSITION_X, 250),
            ev(EV_ABS, ABS_MT_POSITION_Y, 300),
            ev(EV_SYN, SYN_REPORT, 0),
            ev(EV_ABS, ABS_MT_TRACKING_ID, -1),
            ev(EV_SYN, SYN_REPORT, 0),
        ];

        let mut router = TouchRouterState::new(1);
        let mut ptr = UiPointerState::default();
        let seq = AtomicU64::new(0);
        let mut syn_frames = Vec::new();

        router.process_event_batch(0, &batch, |r| {
            let (ui_touch, virt_fingers) =
                r.compute_frame(&bounds, viewport, &ui_rects, Some((1000, 2000)));
            publish_ui_pointer(&mut ptr, ui_touch, &seq);
            syn_frames.push((ui_touch, virt_fingers[0].active));
        });

        // Two distinct SYN_REPORT frames must have been processed: DOWN then UP.
        assert_eq!(syn_frames.len(), 2);
        assert_eq!(syn_frames[0], (Some((250.0, 300.0)), false));
        assert_eq!(syn_frames[1], (None, false));

        // Pointer state has latched the press even though the finger already lifted!
        assert_eq!(ptr.pending_press, Some((250.0, 300.0)));
        assert!(!ptr.down);
        assert_eq!(seq.load(Ordering::Relaxed), 2);

        // And stepping the ImGui pointer phase delivers Hover -> Press -> Release -> Idle
        let (p1, pos1, d1) = step_pointer_phase(
            PointerPhase::Idle,
            ptr.down,
            ptr.x,
            ptr.y,
            ptr.pending_press.take(),
        );
        assert_eq!((pos1, d1), ([250.0, 300.0], false));
        let (p2, pos2, d2) = step_pointer_phase(p1, ptr.down, ptr.x, ptr.y, None);
        assert_eq!((pos2, d2), ([250.0, 300.0], true));
        let (p3, pos3, d3) = step_pointer_phase(p2, ptr.down, ptr.x, ptr.y, None);
        assert_eq!((pos3, d3), ([250.0, 300.0], false));
        let (p4, _, _) = step_pointer_phase(p3, ptr.down, ptr.x, ptr.y, None);
        assert_eq!(p4, PointerPhase::Idle);
    }

    #[test]
    fn single_batch_fast_tap_outside_ui_forwards_passthrough_down_and_up() {
        let bounds = [TouchAxisBounds {
            min_x: 0,
            max_x: 1000,
            min_y: 0,
            max_y: 2000,
        }];
        let viewport = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };
        let ui_rects = [UiRect::new(100.0, 100.0, 200.0, 200.0)];

        // Tap at (700, 1500) outside UI rect: DOWN -> SYN_REPORT -> UP -> SYN_REPORT in one batch
        let batch = [
            ev(EV_ABS, ABS_MT_SLOT, 0),
            ev(EV_ABS, ABS_MT_TRACKING_ID, 88),
            ev(EV_ABS, ABS_MT_POSITION_X, 700),
            ev(EV_ABS, ABS_MT_POSITION_Y, 1500),
            ev(EV_SYN, SYN_REPORT, 0),
            ev(EV_ABS, ABS_MT_TRACKING_ID, -1),
            ev(EV_SYN, SYN_REPORT, 0),
        ];

        let mut router = TouchRouterState::new(1);
        let mut synced_frames = Vec::new();

        router.process_event_batch(0, &batch, |r| {
            let (ui_touch, virt_fingers) =
                r.compute_frame(&bounds, viewport, &ui_rects, Some((1000, 2000)));
            assert!(ui_touch.is_none());
            synced_frames.push(virt_fingers[0]);
        });

        assert_eq!(synced_frames.len(), 2);
        assert!(synced_frames[0].active);
        assert_eq!(synced_frames[0].x, 700);
        assert_eq!(synced_frames[0].y, 1500);
        assert!(synced_frames[0].tracking_id > 0);
        assert!(!synced_frames[1].active);
    }
}
