//! Sleep-based frame rate limiter and Smart Idle FPS power controller.

use std::time::{Duration, Instant};

pub struct FrameLimiter {
    target_fps: u32,
    target_frame_time: Duration,
    frame_start: Instant,
}

impl FrameLimiter {
    pub fn new(target_fps: u32) -> Self {
        let safe_fps = target_fps.max(1);
        Self {
            target_fps: safe_fps,
            target_frame_time: Duration::from_secs_f64(1.0 / safe_fps as f64),
            frame_start: Instant::now(),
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

    pub fn begin_frame(&mut self) {
        self.frame_start = Instant::now();
    }

    pub fn end_frame(&self) {
        let elapsed = self.frame_start.elapsed();
        if elapsed < self.target_frame_time {
            std::thread::sleep(self.target_frame_time - elapsed);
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
