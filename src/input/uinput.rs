//! Linux `/dev/uinput` virtual multi-touch device (MT Protocol Type B).
//!
//! Creates a virtual touchscreen mirroring the primary physical touch device's
//! dimensions, bus/vendor/product ID, and key capabilities so non-UI touches are
//! forwarded cleanly to Android's InputReader with zero bleed-through and zero
//! stuck fingers.

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::os::unix::io::RawFd;
use std::time::{SystemTime, UNIX_EPOCH};

// Android bionic uses `c_int` for ioctl request, glibc Linux uses `c_ulong`.
#[cfg(target_os = "android")]
pub type IoctlReq = libc::c_int;
#[cfg(not(target_os = "android"))]
pub type IoctlReq = libc::c_ulong;

#[inline]
pub const fn ioctl_req(val: u32) -> IoctlReq {
    val as IoctlReq
}

// Linux input ABI structures

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InputEvent {
    pub tv_sec: libc::time_t,
    pub tv_usec: libc::suseconds_t,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InputAbsinfo {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InputId {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

const UINPUT_MAX_NAME_SIZE: usize = 80;
const ABS_CNT: usize = 0x40;

#[repr(C)]
struct UinputUserDev {
    name: [c_char; UINPUT_MAX_NAME_SIZE],
    id: InputId,
    ff_effects_max: u32,
    absmax: [i32; ABS_CNT],
    absmin: [i32; ABS_CNT],
    absfuzz: [i32; ABS_CNT],
    absflat: [i32; ABS_CNT],
}

// Linux input event constants

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;

pub const SYN_REPORT: u16 = 0x00;

pub const BTN_TOOL_FINGER: u16 = 0x145;
pub const BTN_TOUCH: u16 = 0x14a;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_TOUCH_MAJOR: u16 = 0x30;
pub const ABS_MT_WIDTH_MAJOR: u16 = 0x32;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;

pub const INPUT_PROP_DIRECT: c_int = 0x01;
const BUS_USB: u16 = 0x03;

// evdev & uinput ioctl numbers

pub const EVIOCGRAB: u32 = 0x4004_4590; // _IOW('E', 0x90, int)
pub const EVIOCGID: u32 = 0x8008_4502; // _IOR('E', 0x02, struct input_id)

pub const fn eviocgbit(ev: u32, len: u32) -> u32 {
    (2u32 << 30) | (len << 16) | ((b'E' as u32) << 8) | (0x20 + ev)
}

pub const fn eviocgabs(abs: u16) -> u32 {
    (2u32 << 30) | (24u32 << 16) | ((b'E' as u32) << 8) | (0x40 + abs as u32)
}

const UI_DEV_CREATE: u32 = 0x5501; // _IO('U', 1)
const UI_DEV_DESTROY: u32 = 0x5502; // _IO('U', 2)
const UI_SET_EVBIT: u32 = 0x4004_5564; // _IOW('U', 100, int)
const UI_SET_KEYBIT: u32 = 0x4004_5565; // _IOW('U', 101, int)
const UI_SET_ABSBIT: u32 = 0x4004_5567; // _IOW('U', 103, int)
const UI_SET_PROPBIT: u32 = 0x4004_556e; // _IOW('U', 110, int)

#[cfg(target_pointer_width = "64")]
const UI_SET_PHYS: u32 = 0x4008_556c; // _IOW('U', 108, char*)
#[cfg(target_pointer_width = "32")]
const UI_SET_PHYS: u32 = 0x4004_556c;

pub const MAX_VIRTUAL_SLOTS: usize = 10;

/// One active finger slot to be synchronized onto the virtual touchscreen.
#[derive(Clone, Copy, Default)]
pub struct VirtualFinger {
    pub active: bool,
    pub tracking_id: i32,
    pub x: i32,
    pub y: i32,
    pub touch_major: i32,
}

/// Manages a `/dev/uinput` MT Protocol Type B virtual touchscreen.
pub struct VirtualTouch {
    fd: RawFd,
    max_x: i32,
    max_y: i32,
    prev_tid: [i32; MAX_VIRTUAL_SLOTS],
    prev_any_down: bool,
}

impl VirtualTouch {
    /// Open `/dev/uinput` and register a virtual direct multi-touch screen
    /// matching `primary_fd`'s capabilities and `[0..max_x] x [0..max_y]` range.
    pub fn create(primary_fd: RawFd, max_x: i32, max_y: i32) -> Result<Self, String> {
        if max_x <= 0 || max_y <= 0 {
            return Err("Invalid touch axis bounds for uinput".into());
        }

        let path = CString::new("/dev/uinput").unwrap();
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK) };
        if fd < 0 {
            return Err(format!(
                "Failed to open /dev/uinput: {}",
                std::io::Error::last_os_error()
            ));
        }

        let setup_res = Self::configure_device(fd, primary_fd, max_x, max_y);
        if let Err(e) = setup_res {
            unsafe {
                libc::close(fd);
            }
            return Err(e);
        }

        crate::log_i!(
            "Virtual /dev/uinput touchscreen created (range={}x{})",
            max_x,
            max_y
        );

        Ok(Self {
            fd,
            max_x,
            max_y,
            prev_tid: [-1; MAX_VIRTUAL_SLOTS],
            prev_any_down: false,
        })
    }

    fn ioctl_int(fd: RawFd, req: u32, val: c_int, label: &str) -> Result<(), String> {
        let rc = unsafe { libc::ioctl(fd, ioctl_req(req), val) };
        if rc < 0 {
            return Err(format!(
                "{} failed: {}",
                label,
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn configure_device(
        fd: RawFd,
        primary_fd: RawFd,
        max_x: i32,
        max_y: i32,
    ) -> Result<(), String> {
        // Direct touchscreen property (required by Android TouchInputMapper)
        Self::ioctl_int(
            fd,
            UI_SET_PROPBIT,
            INPUT_PROP_DIRECT,
            "UI_SET_PROPBIT(DIRECT)",
        )?;

        // Key events
        Self::ioctl_int(fd, UI_SET_EVBIT, EV_KEY as c_int, "UI_SET_EVBIT(EV_KEY)")?;
        Self::ioctl_int(
            fd,
            UI_SET_KEYBIT,
            BTN_TOUCH as c_int,
            "UI_SET_KEYBIT(BTN_TOUCH)",
        )?;
        Self::ioctl_int(
            fd,
            UI_SET_KEYBIT,
            BTN_TOOL_FINGER as c_int,
            "UI_SET_KEYBIT(BTN_TOOL_FINGER)",
        )?;

        unsafe {
            // Mirror extra keybits from primary device (e.g. wakeup/gesture keys)
            let mut key_bits = [0u8; 96];
            let klen = libc::ioctl(
                primary_fd,
                ioctl_req(eviocgbit(EV_KEY as u32, key_bits.len() as u32)),
                key_bits.as_mut_ptr(),
            );
            if klen > 0 {
                let bytes = (klen as usize).min(key_bits.len());
                for (byte_idx, &b) in key_bits[..bytes].iter().enumerate() {
                    if b == 0 {
                        continue;
                    }
                    for bit in 0..8 {
                        if (b & (1 << bit)) != 0 {
                            let code = (byte_idx * 8 + bit) as c_int;
                            if code != BTN_TOUCH as c_int
                                && code != BTN_TOOL_FINGER as c_int
                                && libc::ioctl(fd, ioctl_req(UI_SET_KEYBIT), code) < 0
                            {
                                crate::log_d!(
                                    "Optional UI_SET_KEYBIT({}) ignored: {}",
                                    code,
                                    std::io::Error::last_os_error()
                                );
                            }
                        }
                    }
                }
            }

            // Randomized phys string
            let phys = CString::new(random_ident("ts_")).unwrap();
            if libc::ioctl(fd, ioctl_req(UI_SET_PHYS), phys.as_ptr()) < 0 {
                return Err(format!(
                    "UI_SET_PHYS failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }

        // Absolute axes (MT Protocol Type B + single-touch fallback)
        Self::ioctl_int(fd, UI_SET_EVBIT, EV_ABS as c_int, "UI_SET_EVBIT(EV_ABS)")?;
        for &(abs, name) in &[
            (ABS_X, "ABS_X"),
            (ABS_Y, "ABS_Y"),
            (ABS_MT_SLOT, "ABS_MT_SLOT"),
            (ABS_MT_POSITION_X, "ABS_MT_POSITION_X"),
            (ABS_MT_POSITION_Y, "ABS_MT_POSITION_Y"),
            (ABS_MT_TRACKING_ID, "ABS_MT_TRACKING_ID"),
            (ABS_MT_TOUCH_MAJOR, "ABS_MT_TOUCH_MAJOR"),
            (ABS_MT_WIDTH_MAJOR, "ABS_MT_WIDTH_MAJOR"),
        ] {
            Self::ioctl_int(fd, UI_SET_ABSBIT, abs as c_int, name)?;
        }

        unsafe {
            let mut ui_dev: UinputUserDev = std::mem::zeroed();
            let dev_name = random_ident("input_");
            for (i, b) in dev_name.bytes().take(UINPUT_MAX_NAME_SIZE - 1).enumerate() {
                ui_dev.name[i] = b as c_char;
            }

            let mut id = InputId::default();
            if libc::ioctl(primary_fd, ioctl_req(EVIOCGID), &mut id) == 0 {
                ui_dev.id = id;
            } else {
                ui_dev.id = InputId {
                    bustype: BUS_USB,
                    vendor: 0x1234,
                    product: 0x5678,
                    version: 1,
                };
            }

            ui_dev.absmin[ABS_X as usize] = 0;
            ui_dev.absmax[ABS_X as usize] = max_x;
            ui_dev.absmin[ABS_Y as usize] = 0;
            ui_dev.absmax[ABS_Y as usize] = max_y;

            ui_dev.absmin[ABS_MT_SLOT as usize] = 0;
            ui_dev.absmax[ABS_MT_SLOT as usize] = (MAX_VIRTUAL_SLOTS - 1) as i32;

            ui_dev.absmin[ABS_MT_POSITION_X as usize] = 0;
            ui_dev.absmax[ABS_MT_POSITION_X as usize] = max_x;
            ui_dev.absmin[ABS_MT_POSITION_Y as usize] = 0;
            ui_dev.absmax[ABS_MT_POSITION_Y as usize] = max_y;

            ui_dev.absmin[ABS_MT_TRACKING_ID as usize] = 0;
            ui_dev.absmax[ABS_MT_TRACKING_ID as usize] = 65535;

            ui_dev.absmin[ABS_MT_TOUCH_MAJOR as usize] = 0;
            ui_dev.absmax[ABS_MT_TOUCH_MAJOR as usize] = 255;
            ui_dev.absmin[ABS_MT_WIDTH_MAJOR as usize] = 0;
            ui_dev.absmax[ABS_MT_WIDTH_MAJOR as usize] = 255;

            let written = libc::write(
                fd,
                &ui_dev as *const UinputUserDev as *const libc::c_void,
                std::mem::size_of::<UinputUserDev>(),
            );
            if written != std::mem::size_of::<UinputUserDev>() as isize {
                return Err(format!(
                    "Failed to write uinput_user_dev: {}",
                    std::io::Error::last_os_error()
                ));
            }

            if libc::ioctl(fd, ioctl_req(UI_DEV_CREATE)) < 0 {
                return Err(format!(
                    "UI_DEV_CREATE failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }

        Ok(())
    }

    pub fn max_x(&self) -> i32 {
        self.max_x
    }

    pub fn max_y(&self) -> i32 {
        self.max_y
    }

    /// Synchronize all passthrough finger slots to `/dev/uinput` in a single
    /// atomic `write()` syscall using MT Protocol Type B.
    ///
    /// Internal tracking state (`prev_tid`, `prev_any_down`) is only committed
    /// after the kernel write succeeds so transient `EAGAIN` errors never desync
    /// Android's InputReader slot state.
    pub fn sync_fingers(&mut self, fingers: &[VirtualFinger; MAX_VIRTUAL_SLOTS]) {
        if self.fd < 0 {
            return;
        }

        let mut buf = [InputEvent::default(); 96];
        let mut count = 0usize;

        let push =
            |buf: &mut [InputEvent; 96], count: &mut usize, type_: u16, code: u16, value: i32| {
                if *count < buf.len() {
                    buf[*count] = InputEvent {
                        tv_sec: 0,
                        tv_usec: 0,
                        type_,
                        code,
                        value,
                    };
                    *count += 1;
                }
            };

        let mut next_tid = self.prev_tid;
        let mut any_active = false;
        let mut dirty = false;

        for (slot, finger) in fingers.iter().enumerate() {
            if finger.active {
                any_active = true;
                dirty = true;
                push(&mut buf, &mut count, EV_ABS, ABS_MT_SLOT, slot as i32);
                if next_tid[slot] != finger.tracking_id {
                    push(
                        &mut buf,
                        &mut count,
                        EV_ABS,
                        ABS_MT_TRACKING_ID,
                        finger.tracking_id,
                    );
                    next_tid[slot] = finger.tracking_id;
                }
                push(
                    &mut buf,
                    &mut count,
                    EV_ABS,
                    ABS_MT_POSITION_X,
                    finger.x.clamp(0, self.max_x),
                );
                push(
                    &mut buf,
                    &mut count,
                    EV_ABS,
                    ABS_MT_POSITION_Y,
                    finger.y.clamp(0, self.max_y),
                );
                if finger.touch_major > 0 {
                    push(
                        &mut buf,
                        &mut count,
                        EV_ABS,
                        ABS_MT_TOUCH_MAJOR,
                        finger.touch_major.clamp(1, 255),
                    );
                }
            } else if next_tid[slot] != -1 {
                dirty = true;
                push(&mut buf, &mut count, EV_ABS, ABS_MT_SLOT, slot as i32);
                push(&mut buf, &mut count, EV_ABS, ABS_MT_TRACKING_ID, -1);
                next_tid[slot] = -1;
            }
        }

        if any_active && !self.prev_any_down {
            push(&mut buf, &mut count, EV_KEY, BTN_TOUCH, 1);
            push(&mut buf, &mut count, EV_KEY, BTN_TOOL_FINGER, 1);
            dirty = true;
        } else if !any_active && self.prev_any_down {
            push(&mut buf, &mut count, EV_KEY, BTN_TOUCH, 0);
            push(&mut buf, &mut count, EV_KEY, BTN_TOOL_FINGER, 0);
            dirty = true;
        }

        if dirty && count > 0 {
            push(&mut buf, &mut count, EV_SYN, SYN_REPORT, 0);
            let byte_len = count * std::mem::size_of::<InputEvent>();
            let mut written_total = 0usize;
            let mut eagain_retries = 0u32;
            let mut write_ok = true;

            while written_total < byte_len {
                let ptr = unsafe {
                    (buf.as_ptr() as *const u8).add(written_total) as *const libc::c_void
                };
                let n = unsafe { libc::write(self.fd, ptr, byte_len - written_total) };
                if n > 0 {
                    written_total += n as usize;
                } else if n < 0 {
                    let errno = std::io::Error::last_os_error().raw_os_error();
                    if errno == Some(libc::EINTR) {
                        continue;
                    }
                    if (errno == Some(libc::EAGAIN) || errno == Some(libc::EWOULDBLOCK))
                        && eagain_retries < 3
                    {
                        eagain_retries += 1;
                        std::thread::yield_now();
                        continue;
                    }
                    crate::log_w!(
                        "uinput write failed ({}/{} bytes): {}",
                        written_total,
                        byte_len,
                        std::io::Error::last_os_error()
                    );
                    write_ok = false;
                    break;
                } else {
                    write_ok = false;
                    break;
                }
            }

            if write_ok {
                self.prev_tid = next_tid;
                self.prev_any_down = any_active;
            }
        }
    }

    /// Release all currently pressed virtual fingers cleanly (prevents stuck touches).
    pub fn release_all(&mut self) {
        let empty = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        self.sync_fingers(&empty);
    }

    /// Destroy the virtual device and close its file descriptor (idempotent).
    pub fn destroy(&mut self) {
        if self.fd >= 0 {
            self.release_all();
            unsafe {
                libc::ioctl(self.fd, ioctl_req(UI_DEV_DESTROY));
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

impl Drop for VirtualTouch {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Generate a short pseudo-random ASCII identifier without pulling in `rand`.
fn random_ident(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5eed_cafe);
    let pid = std::process::id() as u64;
    let mut state = nanos ^ (pid.wrapping_mul(0x9e37_79b9_7f4a_7c15));

    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::from(prefix);
    for _ in 0..8 {
        // xorshift64*
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let idx = (state.wrapping_mul(0x2545_f491_4f6c_dd1d) as usize) % alphabet.len();
        out.push(alphabet[idx] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uinput_struct_and_ioctl_constants_match_linux_abi() {
        assert_eq!(std::mem::size_of::<InputId>(), 8);
        assert_eq!(std::mem::size_of::<InputAbsinfo>(), 24);
        assert_eq!(std::mem::size_of::<UinputUserDev>(), 1116);
        assert_eq!(eviocgabs(ABS_MT_POSITION_X), 0x8018_4575);
        assert_eq!(eviocgabs(ABS_MT_POSITION_Y), 0x8018_4576);
        assert_eq!(eviocgbit(EV_ABS as u32, 128), 0x8080_4523);
    }

    #[test]
    fn sync_fingers_commits_state_only_when_write_succeeds() {
        let mut fds = [-1; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);

        let mut vt = VirtualTouch {
            fd: fds[1],
            max_x: 1000,
            max_y: 2000,
            prev_tid: [-1; MAX_VIRTUAL_SLOTS],
            prev_any_down: false,
        };

        let mut fingers = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        fingers[0] = VirtualFinger {
            active: true,
            tracking_id: 42,
            x: 250,
            y: 500,
            touch_major: 10,
        };

        // Pipe open -> write succeeds and state commits.
        vt.sync_fingers(&fingers);
        assert_eq!(vt.prev_tid[0], 42);
        assert!(vt.prev_any_down);

        // Close read end so subsequent write fails with EPIPE; disable Drop's ioctl/close cleanly after.
        unsafe { libc::close(fds[0]) };
        let empty = [VirtualFinger::default(); MAX_VIRTUAL_SLOTS];
        // Ignore SIGPIPE in test process if needed? Better: close write end first so write returns EBADF!
        unsafe { libc::close(fds[1]) };
        vt.sync_fingers(&empty);
        // Write failed (EBADF) -> previous state must NOT be overwritten.
        assert_eq!(vt.prev_tid[0], 42);
        assert!(vt.prev_any_down);

        // Prevent Drop from closing the already-closed fd.
        vt.fd = -1;
    }
}
