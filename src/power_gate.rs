use std::ffi::CStr;
use std::fs;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const DISP_FEATURE_DEVICE: &CStr = c"/dev/mi_display/disp_feature";
const MI_DISP_PRIMARY: u32 = 0;
const MI_DISP_EVENT_POWER: u32 = 0;
const MI_DISP_POWER_ON: i32 = 0;
const MI_DISP_IOCTL_REGISTER_EVENT: libc::c_ulong = 0x400c_4407;

const SCREEN_STATE_PATH: &str = "/sys/class/thermal/thermal_message/screen_state";
const BRIGHTNESS_PATH: &str = "/sys/class/backlight/panel0-backlight/brightness";
const USB_ONLINE_PATH: &str = "/sys/class/power_supply/usb/online";
const WIRELESS_ONLINE_PATH: &str = "/sys/class/power_supply/wireless/online";
const AC_ONLINE_PATH: &str = "/sys/class/power_supply/ac/online";
const BATTERY_STATUS_PATH: &str = "/sys/class/power_supply/battery/status";

#[repr(C)]
struct DispEventReq {
    flag: u32,
    disp_id: u32,
    event_type: u32,
}

#[repr(C)]
struct DispEventHeader {
    disp_id: i32,
    event_type: u32,
    length: u32,
}

struct GateInner {
    screen_on: bool,
    charging: bool,
    shutdown: bool,
    enabled: bool,
}

impl GateInner {
    fn is_active(&self) -> bool {
        !self.enabled || self.screen_on || self.charging || self.shutdown
    }
}

struct PowerGate {
    state: Mutex<GateInner>,
    cond: Condvar,
    wake_fd: AtomicI32,
}

static GATE: OnceLock<Arc<PowerGate>> = OnceLock::new();
static ACTIVE_FAST: AtomicBool = AtomicBool::new(true);
static SCREEN_ON_FAST: AtomicBool = AtomicBool::new(true);

fn get_gate() -> &'static Arc<PowerGate> {
    GATE.get_or_init(|| {
        Arc::new(PowerGate {
            state: Mutex::new(GateInner {
                screen_on: true,
                charging: false,
                shutdown: false,
                enabled: false,
            }),
            cond: Condvar::new(),
            wake_fd: AtomicI32::new(-1),
        })
    })
}

pub fn init(shutdown: &'static AtomicBool) {
    let gate = Arc::clone(get_gate());

    let disp_fd = open_disp_feature();
    let uevent_fd = open_uevent_socket();
    let wake_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if wake_fd >= 0 {
        gate.wake_fd.store(wake_fd, Ordering::Release);
    }

    let screen_on = probe_screen_on();
    let charging = probe_charging();
    let can_gate = disp_fd >= 0 && uevent_fd >= 0;

    if let Ok(mut inner) = gate.state.lock() {
        inner.screen_on = screen_on;
        inner.charging = charging;
        inner.enabled = can_gate;
        ACTIVE_FAST.store(inner.is_active(), Ordering::Release);
        SCREEN_ON_FAST.store(inner.screen_on, Ordering::Release);
    }

    if !can_gate {
        crate::klog(&format!(
            "power-gate: fallback active (disp_fd={disp_fd} uevent_fd={uevent_fd})"
        ));
        if disp_fd >= 0 {
            unsafe { libc::close(disp_fd) };
        }
        if uevent_fd >= 0 {
            unsafe { libc::close(uevent_fd) };
        }
        return;
    }

    crate::klog(&format!(
        "power-gate ready: screen_on={screen_on} charging={charging}"
    ));

    let _ = thread::Builder::new()
        .name("power-gate".into())
        .spawn(move || monitor_loop(gate, disp_fd, uevent_fd, wake_fd, shutdown));
}

pub fn notify_shutdown() {
    let gate = get_gate();
    if let Ok(mut inner) = gate.state.lock() {
        inner.shutdown = true;
        ACTIVE_FAST.store(true, Ordering::Release);
        SCREEN_ON_FAST.store(true, Ordering::Release);
    }
    gate.cond.notify_all();
    let fd = gate.wake_fd.load(Ordering::Acquire);
    if fd >= 0 {
        let val: u64 = 1;
        unsafe {
            libc::write(fd, (&val as *const u64).cast(), std::mem::size_of::<u64>());
        }
    }
}

pub fn wake_all() {
    get_gate().cond.notify_all();
}

pub fn is_active() -> bool {
    ACTIVE_FAST.load(Ordering::Acquire)
}

pub fn is_screen_on_cached() -> bool {
    SCREEN_ON_FAST.load(Ordering::Acquire)
}

/// Blocks with 0% CPU while screen is OFF and device is DISCHARGING.
/// Returns `true` when thermal engine should run (screen ON or charging),
/// or `false` if `stop` became true.
pub fn wait_until_active(stop: &AtomicBool) -> bool {
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    if ACTIVE_FAST.load(Ordering::Acquire) {
        return true;
    }
    let gate = get_gate();
    let Ok(mut inner) = gate.state.lock() else {
        return !stop.load(Ordering::Relaxed);
    };
    while !inner.is_active() && !stop.load(Ordering::Relaxed) {
        inner = match gate.cond.wait(inner) {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
    }
    !stop.load(Ordering::Relaxed) && !inner.shutdown
}

/// Blocks with 0% CPU while screen is OFF (even during charging), for screen-only
/// helpers like `idle_fps`. Returns `false` if `stop` became true.
pub fn wait_until_screen_on(stop: &AtomicBool) -> bool {
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    let gate = get_gate();
    let Ok(mut inner) = gate.state.lock() else {
        return !stop.load(Ordering::Relaxed);
    };
    if !inner.enabled {
        return !stop.load(Ordering::Relaxed);
    }
    while !inner.screen_on && !inner.shutdown && !stop.load(Ordering::Relaxed) {
        inner = match gate.cond.wait(inner) {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
    }
    !stop.load(Ordering::Relaxed) && !inner.shutdown
}

/// Sleeps for `duration` while active, waking immediately on shutdown or pause.
pub fn sleep_active(duration: Duration, stop: &AtomicBool) {
    if stop.load(Ordering::Relaxed) || !ACTIVE_FAST.load(Ordering::Acquire) {
        return;
    }
    let gate = get_gate();
    let Ok(inner) = gate.state.lock() else {
        thread::sleep(duration);
        return;
    };
    if !inner.is_active() || stop.load(Ordering::Relaxed) {
        return;
    }
    let _ = gate.cond.wait_timeout(inner, duration);
}

fn monitor_loop(
    gate: Arc<PowerGate>,
    disp_fd: RawFd,
    uevent_fd: RawFd,
    wake_fd: RawFd,
    shutdown: &AtomicBool,
) {
    let header_size = std::mem::size_of::<DispEventHeader>();
    let mut disp_buf = [0u8; 256];
    let mut uevent_buf = [0u8; 4096];

    while !shutdown.load(Ordering::Relaxed) {
        let mut pfds = [
            libc::pollfd {
                fd: disp_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: uevent_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds: libc::nfds_t = if wake_fd >= 0 { 3 } else { 2 };
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, -1) };
        if rc <= 0 {
            continue;
        }
        if nfds == 3 && (pfds[2].revents & libc::POLLIN) != 0 {
            let mut val: u64 = 0;
            unsafe {
                libc::read(
                    wake_fd,
                    (&mut val as *mut u64).cast(),
                    std::mem::size_of::<u64>(),
                );
            }
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
        }

        if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP)) != 0 {
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        if (pfds[0].revents & libc::POLLIN) != 0 {
            if let Some(now_on) = read_disp_power_event(disp_fd, &mut disp_buf, header_size) {
                update_state(&gate, Some(now_on), None);
            }
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            if drain_power_supply_uevents(uevent_fd, &mut uevent_buf) {
                let now_charging = probe_charging();
                update_state(&gate, None, Some(now_charging));
            }
        }
    }

    unsafe {
        libc::close(disp_fd);
        libc::close(uevent_fd);
        if wake_fd >= 0 {
            libc::close(wake_fd);
        }
    }
}

fn update_state(gate: &PowerGate, screen_on: Option<bool>, charging: Option<bool>) {
    let Ok(mut inner) = gate.state.lock() else {
        return;
    };
    let prev_active = inner.is_active();
    let prev_screen = inner.screen_on;
    let prev_charging = inner.charging;

    if let Some(s) = screen_on {
        inner.screen_on = s;
    }
    if let Some(c) = charging {
        inner.charging = c;
    }

    let now_active = inner.is_active();
    ACTIVE_FAST.store(now_active, Ordering::Release);
    SCREEN_ON_FAST.store(inner.screen_on, Ordering::Release);

    if prev_active != now_active || prev_screen != inner.screen_on || prev_charging != inner.charging {
        if now_active != prev_active {
            crate::klog(&format!(
                "power-gate: {} (screen_on={} charging={})",
                if now_active { "resume" } else { "pause 0cpu" },
                inner.screen_on,
                inner.charging
            ));
        }
        gate.cond.notify_all();
    }
}

fn open_disp_feature() -> RawFd {
    let fd = unsafe {
        libc::open(
            DISP_FEATURE_DEVICE.as_ptr(),
            libc::O_RDWR | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return -1;
    }
    let req = DispEventReq {
        flag: 0,
        disp_id: MI_DISP_PRIMARY,
        event_type: MI_DISP_EVENT_POWER,
    };
    if unsafe { libc::ioctl(fd, MI_DISP_IOCTL_REGISTER_EVENT as libc::Ioctl, &req) } < 0 {
        unsafe { libc::close(fd) };
        return -1;
    }
    fd
}

fn read_disp_power_event(fd: RawFd, buf: &mut [u8; 256], header_size: usize) -> Option<bool> {
    let got = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if got < (header_size + 4) as isize {
        return None;
    }
    let event_type = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let total_len = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
    if total_len < header_size + 4 || total_len > buf.len() {
        return None;
    }
    if (got as usize) < total_len {
        let rem = total_len - (got as usize);
        let more = unsafe {
            libc::read(
                fd,
                buf.as_mut_ptr().add(got as usize).cast(),
                rem,
            )
        };
        if more < rem as isize {
            return None;
        }
    }
    if event_type != MI_DISP_EVENT_POWER {
        return None;
    }
    let power_state = i32::from_ne_bytes([buf[12], buf[13], buf[14], buf[15]]);
    Some(power_state == MI_DISP_POWER_ON)
}

fn open_uevent_socket() -> RawFd {
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_KOBJECT_UEVENT,
        )
    };
    if fd < 0 {
        return -1;
    }
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = 1;
    let rc = unsafe {
        libc::bind(
            fd,
            (&addr as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        unsafe { libc::close(fd) };
        return -1;
    }
    fd
}

fn drain_power_supply_uevents(fd: RawFd, buf: &mut [u8; 4096]) -> bool {
    let mut saw_power = false;
    loop {
        let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), libc::MSG_DONTWAIT) };
        if n <= 0 {
            break;
        }
        let slice = &buf[..n as usize];
        if contains_subslice(slice, b"SUBSYSTEM=power_supply")
            || contains_subslice(slice, b"POWER_SUPPLY_ONLINE=")
            || contains_subslice(slice, b"POWER_SUPPLY_STATUS=")
        {
            saw_power = true;
        }
    }
    saw_power
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn probe_screen_on() -> bool {
    if let Ok(val) = fs::read_to_string(SCREEN_STATE_PATH) {
        return val.trim() == "1";
    }
    fs::read_to_string(BRIGHTNESS_PATH)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map(|b| b > 0)
        .unwrap_or(true)
}

fn probe_charging() -> bool {
    for path in [USB_ONLINE_PATH, WIRELESS_ONLINE_PATH, AC_ONLINE_PATH] {
        if fs::read_to_string(path)
            .ok()
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
        {
            return true;
        }
    }
    fs::read_to_string(BATTERY_STATUS_PATH)
        .ok()
        .map(|s| s.trim().eq_ignore_ascii_case("Charging"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_active_only_when_screen_on_or_charging() {
        let mut g = GateInner {
            screen_on: false,
            charging: false,
            shutdown: false,
            enabled: true,
        };
        assert!(!g.is_active());

        g.charging = true;
        assert!(g.is_active());

        g.charging = false;
        g.screen_on = true;
        assert!(g.is_active());

        g.screen_on = false;
        g.shutdown = true;
        assert!(g.is_active());
    }

    #[test]
    fn uevent_matcher_detects_power_supply() {
        let msg = b"change@/devices/platform/soc/power_supply/usb\0SUBSYSTEM=power_supply\0POWER_SUPPLY_ONLINE=1\0";
        assert!(contains_subslice(msg, b"SUBSYSTEM=power_supply"));
        assert!(!contains_subslice(b"change@/devices/virtual/thermal\0SUBSYSTEM=thermal\0", b"SUBSYSTEM=power_supply"));
    }
}
