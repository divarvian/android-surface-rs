//! Async-signal-safe SIGINT / SIGTERM handling for graceful shutdown.
//!
//! Ensures touch grabs (`EVIOCGRAB`), `/dev/uinput` virtual devices, EGL
//! contexts, and SurfaceFlinger surfaces are always released cleanly on Ctrl+C
//! or `kill`.

use std::sync::atomic::{AtomicBool, Ordering};

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    // Atomic store is strictly async-signal-safe.
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Register SIGINT and SIGTERM handlers.
pub fn install_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;

        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

/// Returns `true` once SIGINT or SIGTERM has been received.
pub fn should_shutdown() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
}
