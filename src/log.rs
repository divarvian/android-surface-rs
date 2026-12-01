//! Android logcat logging via direct FFI (with host stub for unit tests).
//!
//! - `log_i!`, `log_w!`, `log_e!` always log.
//! - `log_d!` only logs in debug builds (`#[cfg(debug_assertions)]`), keeping
//!   release logcat clean and avoiding formatting overhead.

use std::os::raw::c_int;

#[allow(dead_code)]
pub const ANDROID_LOG_VERBOSE: c_int = 2;
#[allow(dead_code)]
pub const ANDROID_LOG_DEBUG: c_int = 3;
pub const ANDROID_LOG_INFO: c_int = 4;
pub const ANDROID_LOG_WARN: c_int = 5;
pub const ANDROID_LOG_ERROR: c_int = 6;

#[cfg(target_os = "android")]
mod platform {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};

    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    static LOG_TAG: &[u8] = b"AndroidSurface\0";

    pub fn write(priority: c_int, msg: &str) {
        let c_msg = CString::new(msg).unwrap_or_else(|_| {
            let sanitized = msg.replace('\0', " ");
            CString::new(sanitized).unwrap_or_default()
        });
        unsafe {
            __android_log_write(priority, LOG_TAG.as_ptr() as *const c_char, c_msg.as_ptr());
        }
    }
}

#[cfg(not(target_os = "android"))]
mod platform {
    use std::os::raw::c_int;

    pub fn write(_priority: c_int, _msg: &str) {
        // No-op on non-Android host targets (used for unit tests).
    }
}

/// Write a message to Android logcat at the given priority.
pub fn android_log(priority: c_int, msg: &str) {
    platform::write(priority, msg);
}

#[macro_export]
macro_rules! log_i {
    ($($arg:tt)*) => {
        $crate::log::android_log($crate::log::ANDROID_LOG_INFO, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_w {
    ($($arg:tt)*) => {
        $crate::log::android_log($crate::log::ANDROID_LOG_WARN, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_e {
    ($($arg:tt)*) => {
        $crate::log::android_log($crate::log::ANDROID_LOG_ERROR, &format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_d {
    ($($arg:tt)*) => {
        #[cfg(debug_assertions)]
        $crate::log::android_log($crate::log::ANDROID_LOG_DEBUG, &format!($($arg)*))
    };
}
