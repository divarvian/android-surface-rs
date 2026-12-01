//! Sleep-based frame rate limiter.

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

    #[allow(dead_code)]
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
}
