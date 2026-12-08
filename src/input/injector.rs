//! Non-blocking touch simulation / gesture injection over `/dev/uinput`.
//!
//! Uses dedicated virtual slots (`8..10`) so injected taps, smooth swipes, and
//! continuous touch-down/move/up gestures never collide with real human fingers
//! (`slots 0..8`). Coordinates are accepted in rotated screen pixels and converted
//! automatically via [`super::coords::screen_to_virtual`].

use std::collections::VecDeque;
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::coords::{screen_to_virtual, ScreenViewport};
use super::uinput::{VirtualFinger, MAX_VIRTUAL_SLOTS};

/// Virtual slots `0..PHYSICAL_VIRTUAL_SLOTS` are reserved for real physical fingers.
pub const PHYSICAL_VIRTUAL_SLOTS: usize = 8;
/// Number of dedicated virtual slots reserved for injected gestures (`8` and `9`).
pub const INJECTED_SLOT_COUNT: usize = MAX_VIRTUAL_SLOTS - PHYSICAL_VIRTUAL_SLOTS;

#[derive(Debug, Clone)]
pub(crate) enum InjectCommand {
    Tap {
        x: f32,
        y: f32,
        hold: Duration,
    },
    Swipe {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        duration: Duration,
    },
    Down {
        finger_id: usize,
        x: f32,
        y: f32,
    },
    Move {
        finger_id: usize,
        x: f32,
        y: f32,
    },
    Up {
        finger_id: usize,
    },
    ReleaseAll,
}

/// Thread-safe, cloneable handle for injecting touch events into `/dev/uinput`.
#[derive(Clone)]
pub struct TouchInjector {
    enabled: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<InjectCommand>>>,
    wake_fd: Arc<Mutex<RawFd>>,
}

impl TouchInjector {
    pub(crate) fn new(enabled: bool, wake_write_fd: RawFd) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            queue: Arc::new(Mutex::new(VecDeque::new())),
            wake_fd: Arc::new(Mutex::new(wake_write_fd)),
        }
    }

    pub(crate) fn disabled() -> Self {
        Self::new(false, -1)
    }

    pub(crate) fn disable(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        if let Ok(mut fd) = self.wake_fd.lock() {
            *fd = -1;
        }
    }

    /// Returns `true` if `/dev/uinput` pass-through is active and injection is supported.
    pub fn is_available(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Queue a non-blocking tap at rotated screen coordinates `(x, y)` held for `hold_ms`.
    pub fn tap(&self, x: f32, y: f32, hold_ms: u64) -> bool {
        self.push(InjectCommand::Tap {
            x,
            y,
            hold: Duration::from_millis(hold_ms.clamp(10, 5000)),
        })
    }

    /// Queue a smooth interpolated swipe from `(x1, y1)` to `(x2, y2)` over `duration_ms`.
    pub fn swipe(&self, x1: f32, y1: f32, x2: f32, y2: f32, duration_ms: u64) -> bool {
        self.push(InjectCommand::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration: Duration::from_millis(duration_ms.clamp(16, 10_000)),
        })
    }

    /// Press and hold an injected finger (`finger_id`: `0` or `1`) at `(x, y)`.
    pub fn touch_down(&self, finger_id: u8, x: f32, y: f32) -> bool {
        let id = finger_id as usize;
        if id >= INJECTED_SLOT_COUNT {
            return false;
        }
        self.push(InjectCommand::Down {
            finger_id: id,
            x,
            y,
        })
    }

    /// Move an active injected finger (`finger_id`: `0` or `1`) to `(x, y)`.
    pub fn touch_move(&self, finger_id: u8, x: f32, y: f32) -> bool {
        let id = finger_id as usize;
        if id >= INJECTED_SLOT_COUNT {
            return false;
        }
        self.push(InjectCommand::Move {
            finger_id: id,
            x,
            y,
        })
    }

    /// Release an active injected finger (`finger_id`: `0` or `1`).
    pub fn touch_up(&self, finger_id: u8) -> bool {
        let id = finger_id as usize;
        if id >= INJECTED_SLOT_COUNT {
            return false;
        }
        self.push(InjectCommand::Up { finger_id: id })
    }

    /// Immediately release all injected fingers and cancel any active tap/swipe.
    pub fn release_all(&self) {
        let _ = self.push(InjectCommand::ReleaseAll);
    }

    fn push(&self, cmd: InjectCommand) -> bool {
        if !self.is_available() {
            return false;
        }
        if let Ok(mut q) = self.queue.lock() {
            if q.len() >= 64 {
                q.pop_front();
            }
            q.push_back(cmd);
        } else {
            return false;
        }
        if let Ok(fd) = self.wake_fd.lock() {
            if *fd >= 0 {
                unsafe {
                    let b = [1u8];
                    libc::write(*fd, b.as_ptr() as *const libc::c_void, 1);
                }
            }
        }
        true
    }

    pub(crate) fn drain_commands(&self, out: &mut Vec<InjectCommand>) {
        if let Ok(mut q) = self.queue.lock() {
            out.extend(q.drain(..));
        }
    }
}

#[derive(Clone, Copy)]
enum ActiveGesture {
    None,
    Tap {
        x: f32,
        y: f32,
        started: Instant,
        hold: Duration,
    },
    Swipe {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        started: Instant,
        duration: Duration,
    },
    Manual {
        x: f32,
        y: f32,
    },
}

#[derive(Clone, Copy)]
struct InjectedSlot {
    gesture: ActiveGesture,
    tid: i32,
    /// Queued replacement gesture waiting for one MT-B lift frame (`ABS_MT_TRACKING_ID = -1`)
    /// so an active virtual slot never jumps directly from one tracking ID to another.
    pending_after_lift: Option<(ActiveGesture, i32)>,
}

impl Default for InjectedSlot {
    fn default() -> Self {
        Self {
            gesture: ActiveGesture::None,
            tid: -1,
            pending_after_lift: None,
        }
    }
}

/// Runs inside the input reader thread, advancing timed tap/swipe gestures smoothly
/// without blocking physical touchscreen polling.
pub(crate) struct InjectionEngine {
    slots: [InjectedSlot; INJECTED_SLOT_COUNT],
    next_tid: i32,
}

impl Default for InjectionEngine {
    fn default() -> Self {
        Self {
            slots: [InjectedSlot::default(); INJECTED_SLOT_COUNT],
            next_tid: 50_000,
        }
    }
}

impl InjectionEngine {
    fn alloc_tid(&mut self) -> i32 {
        let tid = self.next_tid;
        self.next_tid = if self.next_tid >= 65_000 {
            50_000
        } else {
            self.next_tid + 1
        };
        tid
    }

    /// Pick an inactive slot for a new timed `Tap` / `Swipe`; if every slot is busy,
    /// prefer reusing a slot running a timed gesture before falling back to slot 0.
    fn pick_slot_for_timed(&self) -> usize {
        if let Some(free) = self.slots.iter().position(|s| {
            matches!(s.gesture, ActiveGesture::None) && s.pending_after_lift.is_none()
        }) {
            return free;
        }
        if let Some(timed) = self.slots.iter().position(|s| {
            matches!(
                s.gesture,
                ActiveGesture::Tap { .. } | ActiveGesture::Swipe { .. }
            )
        }) {
            return timed;
        }
        0
    }

    /// Assign `gesture` to `slot_idx` while preserving Linux MT Protocol Type B:
    /// if the slot currently holds an active contact, schedule one lift frame
    /// (`active = false` / `ABS_MT_TRACKING_ID = -1`) before activating the new tracking ID.
    fn assign_slot(&mut self, slot_idx: usize, gesture: ActiveGesture) {
        let tid = self.alloc_tid();
        let slot = &mut self.slots[slot_idx];
        let is_active = !matches!(slot.gesture, ActiveGesture::None);
        if is_active || slot.pending_after_lift.is_some() {
            slot.gesture = ActiveGesture::None;
            slot.tid = -1;
            slot.pending_after_lift = Some((gesture, tid));
        } else {
            slot.gesture = gesture;
            slot.tid = tid;
            slot.pending_after_lift = None;
        }
    }

    /// Apply queued commands from [`TouchInjector`]. Returns `true` if state changed.
    pub fn apply_commands(&mut self, cmds: &[InjectCommand], now: Instant) -> bool {
        let mut changed = false;
        for cmd in cmds {
            changed = true;
            match *cmd {
                InjectCommand::Tap { x, y, hold } => {
                    let idx = self.pick_slot_for_timed();
                    self.assign_slot(
                        idx,
                        ActiveGesture::Tap {
                            x,
                            y,
                            started: now,
                            hold,
                        },
                    );
                }
                InjectCommand::Swipe {
                    x1,
                    y1,
                    x2,
                    y2,
                    duration,
                } => {
                    let idx = self.pick_slot_for_timed();
                    self.assign_slot(
                        idx,
                        ActiveGesture::Swipe {
                            x1,
                            y1,
                            x2,
                            y2,
                            started: now,
                            duration,
                        },
                    );
                }
                InjectCommand::Down { finger_id, x, y } => {
                    self.assign_slot(finger_id, ActiveGesture::Manual { x, y });
                }
                InjectCommand::Move { finger_id, x, y } => {
                    let slot = &mut self.slots[finger_id];
                    if matches!(slot.gesture, ActiveGesture::Manual { .. }) {
                        slot.gesture = ActiveGesture::Manual { x, y };
                    } else if let Some((ActiveGesture::Manual { .. }, tid)) =
                        slot.pending_after_lift
                    {
                        slot.pending_after_lift = Some((ActiveGesture::Manual { x, y }, tid));
                    }
                }
                InjectCommand::Up { finger_id } => {
                    self.slots[finger_id] = InjectedSlot::default();
                }
                InjectCommand::ReleaseAll => {
                    self.slots = [InjectedSlot::default(); INJECTED_SLOT_COUNT];
                }
            }
        }
        changed
    }

    /// Returns `true` if any timed `Tap`, `Swipe`, or pending MT-B lift-and-repress
    /// needs periodic `poll()` wakeups.
    pub fn has_timed_gesture(&self) -> bool {
        self.slots.iter().any(|s| {
            s.pending_after_lift.is_some()
                || matches!(
                    s.gesture,
                    ActiveGesture::Tap { .. } | ActiveGesture::Swipe { .. }
                )
        })
    }

    /// Advance timed gestures to `now` and write active injected fingers into
    /// `virt_fingers[PHYSICAL_VIRTUAL_SLOTS..MAX_VIRTUAL_SLOTS]`.
    /// Returns `true` if any injected slot is active, lifting, or finished on this tick.
    pub fn step_into(
        &mut self,
        now: Instant,
        viewport: ScreenViewport,
        virt_max_x: i32,
        virt_max_y: i32,
        virt_fingers: &mut [VirtualFinger; MAX_VIRTUAL_SLOTS],
    ) -> bool {
        let mut touched = false;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let vslot = PHYSICAL_VIRTUAL_SLOTS + idx;
            match slot.gesture {
                ActiveGesture::None => {
                    if let Some((mut next_gesture, next_tid)) = slot.pending_after_lift.take() {
                        // Emit one clean lift frame (`virt_fingers[vslot].active == false`)
                        // on this tick, then activate the queued replacement on the next tick.
                        touched = true;
                        match &mut next_gesture {
                            ActiveGesture::Tap { started, .. }
                            | ActiveGesture::Swipe { started, .. } => {
                                *started = now;
                            }
                            ActiveGesture::Manual { .. } | ActiveGesture::None => {}
                        }
                        slot.gesture = next_gesture;
                        slot.tid = next_tid;
                    }
                }
                ActiveGesture::Tap {
                    x,
                    y,
                    started,
                    hold,
                } => {
                    touched = true;
                    if now.saturating_duration_since(started) >= hold {
                        slot.gesture = ActiveGesture::None;
                        slot.tid = -1;
                    } else if let Some((vx, vy)) =
                        screen_to_virtual(x, y, viewport, virt_max_x, virt_max_y)
                    {
                        virt_fingers[vslot] = VirtualFinger {
                            active: true,
                            tracking_id: slot.tid,
                            x: vx,
                            y: vy,
                            touch_major: 12,
                        };
                    }
                }
                ActiveGesture::Swipe {
                    x1,
                    y1,
                    x2,
                    y2,
                    started,
                    duration,
                } => {
                    touched = true;
                    let elapsed = now.saturating_duration_since(started);
                    if elapsed >= duration {
                        slot.gesture = ActiveGesture::None;
                        slot.tid = -1;
                    } else {
                        let t = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
                        // Smooth ease-in-out cubic interpolation for natural swipe motion
                        let eased = if t < 0.5 {
                            4.0 * t * t * t
                        } else {
                            1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
                        };
                        let cx = x1 + (x2 - x1) * eased;
                        let cy = y1 + (y2 - y1) * eased;
                        if let Some((vx, vy)) =
                            screen_to_virtual(cx, cy, viewport, virt_max_x, virt_max_y)
                        {
                            virt_fingers[vslot] = VirtualFinger {
                                active: true,
                                tracking_id: slot.tid,
                                x: vx,
                                y: vy,
                                touch_major: 12,
                            };
                        }
                    }
                }
                ActiveGesture::Manual { x, y } => {
                    touched = true;
                    if let Some((vx, vy)) =
                        screen_to_virtual(x, y, viewport, virt_max_x, virt_max_y)
                    {
                        virt_fingers[vslot] = VirtualFinger {
                            active: true,
                            tracking_id: slot.tid,
                            x: vx,
                            y: vy,
                            touch_major: 12,
                        };
                    }
                }
            }
        }
        touched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injection_engine_executes_tap_and_releases_after_hold() {
        let mut eng = InjectionEngine::default();
        let t0 = Instant::now();
        let vp = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };

        eng.apply_commands(
            &[InjectCommand::Tap {
                x: 500.0,
                y: 1000.0,
                hold: Duration::from_millis(50),
            }],
            t0,
        );
        assert!(eng.has_timed_gesture());

        let mut fingers = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        eng.step_into(t0 + Duration::from_millis(10), vp, 1000, 2000, &mut fingers);
        assert!(fingers[PHYSICAL_VIRTUAL_SLOTS].active);
        assert_eq!(fingers[PHYSICAL_VIRTUAL_SLOTS].x, 500);
        assert_eq!(fingers[PHYSICAL_VIRTUAL_SLOTS].y, 1000);

        let mut fingers2 = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        eng.step_into(
            t0 + Duration::from_millis(60),
            vp,
            1000,
            2000,
            &mut fingers2,
        );
        assert!(!fingers2[PHYSICAL_VIRTUAL_SLOTS].active);
        assert!(!eng.has_timed_gesture());
    }

    #[test]
    fn injection_engine_interpolates_swipe_midpoint() {
        let mut eng = InjectionEngine::default();
        let t0 = Instant::now();
        let vp = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };

        eng.apply_commands(
            &[InjectCommand::Swipe {
                x1: 100.0,
                y1: 500.0,
                x2: 900.0,
                y2: 500.0,
                duration: Duration::from_millis(100),
            }],
            t0,
        );

        let mut fingers = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        eng.step_into(t0 + Duration::from_millis(50), vp, 1000, 2000, &mut fingers);
        assert!(fingers[PHYSICAL_VIRTUAL_SLOTS].active);
        assert_eq!(fingers[PHYSICAL_VIRTUAL_SLOTS].x, 500);
        assert_eq!(fingers[PHYSICAL_VIRTUAL_SLOTS].y, 500);
    }

    #[test]
    fn injection_engine_picks_inactive_slot_and_emits_lift_frame_before_reuse() {
        let mut eng = InjectionEngine::default();
        let t0 = Instant::now();
        let vp = ScreenViewport {
            orientation: 0,
            width: 1000,
            height: 2000,
        };

        // 1st tap takes slot 0 (virtual slot 8)
        eng.apply_commands(
            &[InjectCommand::Tap {
                x: 200.0,
                y: 400.0,
                hold: Duration::from_millis(100),
            }],
            t0,
        );
        // 2nd overlapping tap picks inactive slot 1 (virtual slot 9) instead of clobbering slot 0
        eng.apply_commands(
            &[InjectCommand::Tap {
                x: 800.0,
                y: 1600.0,
                hold: Duration::from_millis(100),
            }],
            t0,
        );

        let mut f1 = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        eng.step_into(t0 + Duration::from_millis(10), vp, 1000, 2000, &mut f1);
        assert!(f1[PHYSICAL_VIRTUAL_SLOTS].active);
        assert_eq!(f1[PHYSICAL_VIRTUAL_SLOTS].x, 200);
        assert!(f1[PHYSICAL_VIRTUAL_SLOTS + 1].active);
        assert_eq!(f1[PHYSICAL_VIRTUAL_SLOTS + 1].x, 800);
        let orig_tid0 = f1[PHYSICAL_VIRTUAL_SLOTS].tracking_id;
        assert_ne!(orig_tid0, f1[PHYSICAL_VIRTUAL_SLOTS + 1].tracking_id);

        // 3rd overlapping tap when all slots are busy must reuse slot 0 via a clean lift frame first!
        let t_reuse = t0 + Duration::from_millis(20);
        eng.apply_commands(
            &[InjectCommand::Tap {
                x: 500.0,
                y: 1000.0,
                hold: Duration::from_millis(50),
            }],
            t_reuse,
        );
        assert!(eng.has_timed_gesture());

        // Tick A: slot 0 MUST be inactive (lift frame -> ABS_MT_TRACKING_ID = -1) while slot 1 stays down
        let mut f_lift = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        assert!(eng.step_into(t_reuse, vp, 1000, 2000, &mut f_lift));
        assert!(!f_lift[PHYSICAL_VIRTUAL_SLOTS].active);
        assert!(f_lift[PHYSICAL_VIRTUAL_SLOTS + 1].active);

        // Tick B: slot 0 now comes down with a new tracking ID at (500, 1000)
        let mut f_new = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        assert!(eng.step_into(
            t_reuse + Duration::from_millis(8),
            vp,
            1000,
            2000,
            &mut f_new
        ));
        assert!(f_new[PHYSICAL_VIRTUAL_SLOTS].active);
        assert_eq!(f_new[PHYSICAL_VIRTUAL_SLOTS].x, 500);
        assert_eq!(f_new[PHYSICAL_VIRTUAL_SLOTS].y, 1000);
        assert_ne!(f_new[PHYSICAL_VIRTUAL_SLOTS].tracking_id, orig_tid0);
    }
}
