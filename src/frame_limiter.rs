//! Deadline-based frame rate limiter and Smart Idle FPS power controller.

use std::time::{Duration, Instant};

/// Drift-free frame rate limiter using target-deadline tracking.
///
/// Advances an absolute `next_deadline += target_frame_time` across frames so OS
/// sleep overshoot on one frame is automatically compensated on the next frame.
/// If rendering lags behind by more than 2 frames, the deadline resets to `now`
/// to prevent burst catch-up frames.
pub struct FrameLimiter {
    target_fps: u32,
    target_frame_time: Duration,
    next_deadline: Option<Instant>,
}

impl FrameLimiter {
    pub fn new(target_fps: u32) -> Self {
        let safe_fps = target_fps.max(1);
        Self {
            target_fps: safe_fps,
            target_frame_time: Duration::from_secs_f64(1.0 / safe_fps as f64),
            next_deadline: None,
        }
    }

    pub fn set_target_fps(&mut self, fps: u32) {
        let safe_fps = fps.max(1);
        if safe_fps != self.target_fps {
            self.target_fps = safe_fps;
            self.target_frame_time = Duration::from_secs_f64(1.0 / safe_fps as f64);
        }
    }

    pub fn target_fps(&self) -> u32 {
        self.target_fps
    }

    /// Anchor the deadline clock on the first frame (subsequent frames keep the
    /// tracked target deadline to cancel OS sleep slack).
    pub fn begin_frame(&mut self) {
        self.begin_frame_at(Instant::now());
    }

    fn begin_frame_at(&mut self, now: Instant) {
        if self.next_deadline.is_none() {
            self.next_deadline = Some(now);
        }
    }

    /// Advance the target deadline for `now` and return the sleep duration needed
    /// (if ahead of schedule). Resets the deadline if lagged by more than 2 frames.
    fn compute_sleep_and_advance(&mut self, now: Instant) -> Option<Duration> {
        let base = self.next_deadline.unwrap_or(now);
        let mut deadline = base + self.target_frame_time;
        let max_lag = self.target_frame_time.saturating_mul(2);

        if now >= deadline {
            if now.saturating_duration_since(deadline) > max_lag {
                self.next_deadline = Some(now);
            } else {
                self.next_deadline = Some(deadline);
            }
            None
        } else {
            // Never sleep longer than one frame at the active target rate (e.g. waking from idle).
            let cap = now + self.target_frame_time;
            if deadline > cap {
                deadline = cap;
            }
            self.next_deadline = Some(deadline);
            Some(deadline.saturating_duration_since(now))
        }
    }

    /// Sleep until the next target frame deadline, compensating for OS sleep slack.
    pub fn end_frame(&mut self) {
        if let Some(sleep_dur) = self.compute_sleep_and_advance(Instant::now()) {
            if !sleep_dur.is_zero() {
                std::thread::sleep(sleep_dur);
            }
        }
    }
}

/// Automatically throttles rendering to `idle_fps` after `idle_timeout` without
/// UI interaction or explicit `keep_awake` requests, cutting CPU/GPU power usage.
pub struct IdleFpsController {
    last_activity: Instant,
    idle_timeout: Duration,
    is_idle: bool,
}

impl IdleFpsController {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            last_activity: Instant::now(),
            idle_timeout,
            is_idle: false,
        }
    }

    /// Mark activity right now so the overlay stays at full `target_fps`.
    pub fn wake(&mut self) {
        self.last_activity = Instant::now();
        self.is_idle = false;
    }

    /// Compute the effective FPS cap for the current frame.
    pub fn effective_fps(
        &mut self,
        target_fps: u32,
        idle_fps: Option<u32>,
        keep_awake: bool,
    ) -> u32 {
        let active_cap = target_fps.max(1);
        if keep_awake {
            self.wake();
            return active_cap;
        }
        match idle_fps {
            Some(idle) if self.last_activity.elapsed() >= self.idle_timeout => {
                self.is_idle = true;
                idle.max(1).min(active_cap)
            }
            _ => {
                self.is_idle = false;
                active_cap
            }
        }
    }

    pub fn is_idle(&self) -> bool {
        self.is_idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_fps_clamps_to_one_without_panic() {
        let mut limiter = FrameLimiter::new(0);
        assert_eq!(limiter.target_fps(), 1);
        assert_eq!(limiter.target_frame_time, Duration::from_secs(1));

        limiter.set_target_fps(0);
        assert_eq!(limiter.target_fps(), 1);
    }

    #[test]
    fn updates_target_fps() {
        let mut limiter = FrameLimiter::new(60);
        assert_eq!(limiter.target_fps(), 60);
        limiter.set_target_fps(120);
        assert_eq!(limiter.target_fps(), 120);
        assert!(limiter.target_frame_time < Duration::from_millis(9));
    }

    #[test]
    fn deadline_tracking_compensates_sleep_slack_and_resets_on_large_lag() {
        let mut limiter = FrameLimiter::new(50); // 20 ms per frame
        let t0 = Instant::now();

        // Frame 1: work took 5 ms -> sleep 15 ms (deadline = t0 + 20 ms)
        limiter.begin_frame_at(t0);
        let sleep1 = limiter
            .compute_sleep_and_advance(t0 + Duration::from_millis(5))
            .unwrap();
        assert_eq!(sleep1, Duration::from_millis(15));
        assert_eq!(limiter.next_deadline, Some(t0 + Duration::from_millis(20)));

        // Frame 2: OS sleep overshot by +2 ms (woke at t0 + 22 ms), work took 5 ms (now = t0 + 27 ms).
        // Deadline advances to t0 + 40 ms -> sleep is 13 ms (automatically cancels the 2 ms slack!).
        limiter.begin_frame_at(t0 + Duration::from_millis(22));
        let sleep2 = limiter
            .compute_sleep_and_advance(t0 + Duration::from_millis(27))
            .unwrap();
        assert_eq!(sleep2, Duration::from_millis(13));
        assert_eq!(limiter.next_deadline, Some(t0 + Duration::from_millis(40)));

        // Frame 3: Huge stall (+100 ms > 2 * 20 ms) -> no sleep and deadline resets to now (no burst).
        let stall_now = t0 + Duration::from_millis(160);
        assert!(limiter.compute_sleep_and_advance(stall_now).is_none());
        assert_eq!(limiter.next_deadline, Some(stall_now));

        // Frame 4 after reset: normal 5 ms work -> sleeps full 15 ms.
        let sleep4 = limiter
            .compute_sleep_and_advance(stall_now + Duration::from_millis(5))
            .unwrap();
        assert_eq!(sleep4, Duration::from_millis(15));
    }

    #[test]
    fn idle_fps_controller_throttles_after_timeout_and_wakes() {
        let mut ctrl = IdleFpsController::new(Duration::from_millis(30));
        assert_eq!(ctrl.effective_fps(60, Some(15), false), 60);
        assert!(!ctrl.is_idle());

        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(ctrl.effective_fps(60, Some(15), false), 15);
        assert!(ctrl.is_idle());

        // keep_awake wakes immediately
        assert_eq!(ctrl.effective_fps(60, Some(15), true), 60);
        assert!(!ctrl.is_idle());

        // idle_fps = None never throttles
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(ctrl.effective_fps(60, None, false), 60);
        assert!(!ctrl.is_idle());
    }
}
