//! Display information with duration-based caching.

use std::time::{Duration, Instant};

/// Display information from SurfaceFlinger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayInfo {
    pub orientation: u32,
    pub width: i32,
    pub height: i32,
}

impl DisplayInfo {
    /// Returns the side length for a square surface `M x M` that covers both
    /// portrait and landscape orientations without ever recreating the surface.
    pub fn square_size(&self) -> i32 {
        self.width.max(self.height)
    }

    /// Returns `true` if dimensions are valid positive integers.
    pub fn is_valid(&self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// Cached display info to throttle SurfaceFlinger Binder queries.
pub struct CachedDisplayInfo {
    info: DisplayInfo,
    last_query: Option<Instant>,
    cache_duration: Duration,
}

impl CachedDisplayInfo {
    pub fn new(cache_duration: Duration) -> Self {
        Self {
            info: DisplayInfo::default(),
            last_query: None,
            cache_duration,
        }
    }

    /// Returns `true` if the cache is empty or older than `cache_duration`.
    pub fn is_stale(&self) -> bool {
        match self.last_query {
            None => true,
            Some(t) => t.elapsed() >= self.cache_duration,
        }
    }

    /// Update the cached info and reset its timestamp.
    pub fn update(&mut self, info: DisplayInfo) {
        self.info = info;
        self.last_query = Some(Instant::now());
    }

    /// Get the cached info (may be stale if `is_stale()` is true).
    pub fn get(&self) -> DisplayInfo {
        self.info
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_info_square_size_and_validity() {
        let portrait = DisplayInfo {
            orientation: 0,
            width: 1080,
            height: 2400,
        };
        let landscape = DisplayInfo {
            orientation: 1,
            width: 2400,
            height: 1080,
        };
        assert_eq!(portrait.square_size(), 2400);
        assert_eq!(landscape.square_size(), 2400);
        assert!(portrait.is_valid());
        assert!(!DisplayInfo::default().is_valid());
    }

    #[test]
    fn cached_display_info_staleness() {
        let mut cache = CachedDisplayInfo::new(Duration::from_millis(50));
        assert!(cache.is_stale());

        let info = DisplayInfo {
            orientation: 1,
            width: 2400,
            height: 1080,
        };
        cache.update(info);
        assert!(!cache.is_stale());
        assert_eq!(cache.get(), info);

        std::thread::sleep(Duration::from_millis(60));
        assert!(cache.is_stale());
    }
}
