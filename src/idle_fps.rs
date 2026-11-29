use crate::mi_thermald::{abx_setting_value, drain_inotify, open_settings_inotify};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const SF_SERVICE: &str = "SurfaceFlinger";
const SF_SET_ACTIVE_CONFIG: u32 = 1035;

/// SurfaceFlinger hardware mode IDs on peridot (all group=0, seamless switch):
/// id=0 -> 60 Hz, id=1 -> 120 Hz, id=2 -> 90 Hz, -1 -> release override back to DisplayManager policy.
const MODE_IDLE_60HZ: i32 = 0;
const MODE_ACTIVE_120HZ: i32 = 1;
const MODE_90HZ: i32 = 2;
const MODE_RELEASE_OVERRIDE: i32 = -1;

const DEFAULT_IDLE_TIMEOUT_MS: u64 = 1500;
const GPU_BUSY_THRESHOLD_PCT: u64 = 25;
const SCREEN_STATE_PATH: &str = "/sys/class/thermal/thermal_message/screen_state";
const GPU_BUSY_PATH: &str = "/sys/class/kgsl/kgsl-3d0/gpubusy";
const INPUT_DEVICES_PATH: &str = "/proc/bus/input/devices";
const COSMIC_CONF_DIR: &str = "/data/vendor/kave_cosmic";
const COSMIC_IDLE_FPS_CONF: &str = "/data/vendor/kave_cosmic/idle_fps.conf";

pub fn spawn(shutdown: &'static AtomicBool) {
    if matches!(
        std::env::var("HOSHIKV_IDLE_FPS").ok().as_deref(),
        Some("0" | "false" | "no" | "off")
    ) {
        crate::klog("idle-fps disabled via HOSHIKV_IDLE_FPS");
        return;
    }

    let timeout_ms = std::env::var("HOSHIKV_IDLE_FPS_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&ms| ms >= 500)
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_MS);

    let _ = thread::Builder::new()
        .name("idle-fps".into())
        .spawn(move || run(shutdown, Duration::from_millis(timeout_ms)));
}

fn run(shutdown: &AtomicBool, idle_timeout: Duration) {
    // Wait briefly so binder_thread initializes ProcessState first.
    thread::sleep(Duration::from_secs(3));

    let Some(touch_path) = wait_for_touch_device(shutdown) else {
        return;
    };

    // Lazily open touchscreen evdev ONLY while idle-fps 60Hz drop is actively enabled,
    // so when idle-fps is OFF (default 120Hz) we hold zero fd on /dev/input/event7 and
    // never cause evdev buffer copies in [irq/322-xiaomi_tpgoodix_ts].
    let mut touch_file: Option<File> = None;

    // Optional power-key device (e.g. pmic_pwrkey) for instant wake-from-screen-off detection.
    let mut pwrkey_file: Option<File> = None;

    crate::klog(&format!(
        "idle-fps ready: touch_dev={} timeout={}ms",
        touch_path.display(),
        idle_timeout.as_millis()
    ));

    let mut sf = SurfaceFlingerClient::default();
    let mut settings = DisplaySettingsCache::new();
    let mut in_idle_60 = false;
    let mut applied_locked_mode: Option<i32> = None;
    let mut was_screen_on = is_screen_on();
    let mut last_touch = Instant::now();
    let mut last_state_check = Instant::now() - Duration::from_secs(10);
    let mut drain_buf = [0u8; 512];

    while !shutdown.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now.duration_since(last_state_check) >= Duration::from_secs(2) {
            last_state_check = now;
            let want_idle_drop = settings.should_idle_drop();
            let locked_mode = settings.locked_mode();

            // Release input devices & sleep quietly when neither idle-drop nor 60/90Hz lock is active.
            if !want_idle_drop && locked_mode.is_none() {
                if touch_file.is_some() {
                    touch_file = None;
                    pwrkey_file = None;
                }
                if in_idle_60 && is_screen_on() {
                    let _ = sf.set_mode(MODE_ACTIVE_120HZ);
                    let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
                    in_idle_60 = false;
                }
                if applied_locked_mode.is_some() {
                    if is_screen_on() {
                        let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
                    }
                    applied_locked_mode = None;
                }
                if !is_screen_on() {
                    crate::power_gate::wait_until_screen_on(shutdown);
                } else {
                    thread::sleep(Duration::from_secs(3));
                }
                continue;
            }

            if !is_screen_on() {
                was_screen_on = false;
                wait_while_screen_off(pwrkey_file.as_mut(), &mut drain_buf, shutdown);
                last_state_check = Instant::now() - Duration::from_secs(10);
                continue;
            }

            if want_idle_drop && touch_file.is_none() {
                touch_file = open_nonblock(&touch_path);
                pwrkey_file = find_pwrkey_path().and_then(|p| open_nonblock(&p));
            }

            // Screen just transitioned OFF -> ON: drain stale events and restore mode immediately.
            if !was_screen_on {
                was_screen_on = true;
                in_idle_60 = false;
                if let Some(tf) = touch_file.as_mut() {
                    drain_fd(tf, &mut drain_buf);
                }
                if let Some(pf) = pwrkey_file.as_mut() {
                    drain_fd(pf, &mut drain_buf);
                }
                if let Some(locked) = locked_mode {
                    thread::sleep(Duration::from_millis(120));
                    if is_screen_on() && sf.set_mode(locked) {
                        applied_locked_mode = Some(locked);
                    }
                } else if !settings.is_standard_60_only() {
                    thread::sleep(Duration::from_millis(120));
                    if is_screen_on() && sf.set_mode(MODE_ACTIVE_120HZ) {
                        let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
                    }
                }
                last_touch = Instant::now();
            }

            if let Some(locked) = locked_mode {
                if touch_file.is_some() {
                    touch_file = None;
                    pwrkey_file = None;
                }
                if applied_locked_mode != Some(locked) && is_screen_on() {
                    if sf.set_mode(locked) {
                        applied_locked_mode = Some(locked);
                        in_idle_60 = false;
                    }
                }
                thread::sleep(Duration::from_secs(2));
                last_touch = Instant::now();
                last_state_check = Instant::now() - Duration::from_secs(10);
                continue;
            } else if applied_locked_mode.is_some() {
                if is_screen_on() {
                    let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
                }
                applied_locked_mode = None;
            }
        }

        let Some(tf) = touch_file.as_mut() else {
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        let fd = tf.as_raw_fd();

        if in_idle_60 {
            let mut pfds = [
                libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: pwrkey_file.as_ref().map_or(-1, |f| f.as_raw_fd()),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let nfds: libc::nfds_t = if pwrkey_file.is_some() { 2 } else { 1 };
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, 2000) };
            if rc > 0 {
                let touch_ev = (pfds[0].revents & libc::POLLIN) != 0;
                let pwr_ev = nfds == 2 && (pfds[1].revents & libc::POLLIN) != 0;
                if touch_ev {
                    drain_fd(tf, &mut drain_buf);
                }
                if pwr_ev {
                    if let Some(f) = pwrkey_file.as_mut() {
                        drain_fd(f, &mut drain_buf);
                    }
                }
                if touch_ev || pwr_ev {
                    if pwr_ev && !is_screen_on() {
                        for _ in 0..8 {
                            if shutdown.load(Ordering::Relaxed) || is_screen_on() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                    if !is_screen_on() {
                        was_screen_on = false;
                        last_state_check = Instant::now() - Duration::from_secs(10);
                        continue;
                    }
                    last_touch = Instant::now();
                    if sf.set_mode(MODE_ACTIVE_120HZ) {
                        let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
                        in_idle_60 = false;
                    }
                }
            }
        } else {
            thread::sleep(Duration::from_millis(500));
            let saw_touch = drain_fd(tf, &mut drain_buf);
            let saw_pwr = pwrkey_file
                .as_mut()
                .map_or(false, |f| drain_fd(f, &mut drain_buf));
            if saw_touch || saw_pwr {
                last_touch = Instant::now();
            } else if last_touch.elapsed() >= settings.effective_timeout(idle_timeout)
                && is_screen_on()
                && !is_gpu_busy()
            {
                if sf.set_mode(MODE_IDLE_60HZ) {
                    in_idle_60 = true;
                }
            }
        }
    }

    if in_idle_60 && is_screen_on() {
        let _ = sf.set_mode(MODE_ACTIVE_120HZ);
        let _ = sf.set_mode(MODE_RELEASE_OVERRIDE);
    }
}

fn open_nonblock(path: &Path) -> Option<File> {
    let file = File::open(path).ok()?;
    let fd = file.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    Some(file)
}

fn wait_while_screen_off(pwrkey: Option<&mut File>, buf: &mut [u8], shutdown: &AtomicBool) {
    if !crate::power_gate::is_screen_on_cached() {
        crate::power_gate::wait_until_screen_on(shutdown);
        if let Some(file) = pwrkey {
            drain_fd(file, buf);
        }
        return;
    }
    if let Some(file) = pwrkey {
        let mut pfd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 5000) };
        if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
            drain_fd(file, buf);
            // Power key pressed: wait briefly (up to 400ms) for screen_state -> 1 so
            // the main loop immediately restores 120Hz on the wake transition.
            for _ in 0..8 {
                if shutdown.load(Ordering::Relaxed) || is_screen_on() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    } else {
        thread::sleep(Duration::from_secs(2));
    }
}

fn drain_fd(file: &mut File, buf: &mut [u8]) -> bool {
    let mut saw_event = false;
    while let Ok(n) = file.read(buf) {
        if n == 0 {
            break;
        }
        saw_event = true;
    }
    saw_event
}

fn find_pwrkey_path() -> Option<PathBuf> {
    let text = fs::read_to_string(INPUT_DEVICES_PATH).ok()?;
    let event = find_pwrkey_event(&text)?;
    let path = PathBuf::from("/dev/input").join(event);
    path.exists().then_some(path)
}

fn find_pwrkey_event(proc_devices: &str) -> Option<String> {
    for block in proc_devices.split("\n\n") {
        let mut is_pwrkey = false;
        let mut event_name: Option<String> = None;
        for line in block.lines() {
            if let Some(name) = line.strip_prefix("N: Name=") {
                let lower = name.to_ascii_lowercase();
                if lower.contains("pwrkey") && !lower.contains("bark") && !lower.contains("resin") {
                    is_pwrkey = true;
                }
            } else if let Some(handlers) = line.strip_prefix("H: Handlers=") {
                for token in handlers.split_whitespace() {
                    if token.starts_with("event") {
                        event_name = Some(token.to_owned());
                    }
                }
            }
        }
        if is_pwrkey && event_name.is_some() {
            return event_name;
        }
    }
    None
}

fn wait_for_touch_device(shutdown: &AtomicBool) -> Option<PathBuf> {
    for attempt in 0..30 {
        if shutdown.load(Ordering::Relaxed) {
            return None;
        }
        if let Ok(text) = fs::read_to_string(INPUT_DEVICES_PATH) {
            if let Some(event) = find_touch_event(&text) {
                let path = PathBuf::from("/dev/input").join(event);
                if path.exists() {
                    return Some(path);
                }
            }
        }
        if attempt == 0 {
            crate::klog("idle-fps: waiting for touchscreen input device");
        }
        thread::sleep(Duration::from_secs(2));
    }
    crate::klog("idle-fps: touchscreen input device not found, stopping");
    None
}

fn find_touch_event(proc_devices: &str) -> Option<String> {
    for block in proc_devices.split("\n\n") {
        let mut is_direct_prop = false;
        let mut is_touch_name = false;
        let mut event_name: Option<String> = None;

        for line in block.lines() {
            if let Some(name) = line.strip_prefix("N: Name=") {
                let lower = name.to_ascii_lowercase();
                if lower.contains("goodix")
                    || lower.contains("fts")
                    || lower.contains("focaltech")
                    || lower.contains("touchscreen")
                    || lower.contains("nt36")
                    || lower.contains("sec_ts")
                {
                    is_touch_name = true;
                }
            } else if let Some(prop) = line.strip_prefix("B: PROP=") {
                if let Ok(mask) = u64::from_str_radix(prop.trim(), 16) {
                    // INPUT_PROP_DIRECT = 0x01 -> bit 1 (0x2) in PROP bitmap
                    if (mask & 0x2) != 0 {
                        is_direct_prop = true;
                    }
                }
            } else if let Some(handlers) = line.strip_prefix("H: Handlers=") {
                for token in handlers.split_whitespace() {
                    if token.starts_with("event") {
                        event_name = Some(token.to_owned());
                    }
                }
            }
        }

        if (is_direct_prop || is_touch_name) && event_name.is_some() {
            return event_name;
        }
    }
    None
}

fn is_screen_on() -> bool {
    match fs::read_to_string(SCREEN_STATE_PATH) {
        Ok(val) => val.trim() == "1",
        Err(_) => true,
    }
}

fn is_gpu_busy() -> bool {
    fs::read_to_string(GPU_BUSY_PATH)
        .ok()
        .and_then(|s| parse_gpu_busy_pct(&s))
        .map(|pct| pct >= GPU_BUSY_THRESHOLD_PCT)
        .unwrap_or(false)
}

fn parse_gpu_busy_pct(raw: &str) -> Option<u64> {
    let mut parts = raw.split_whitespace();
    let busy: u64 = parts.next()?.parse().ok()?;
    let total: u64 = parts.next()?.parse().ok()?;
    if total == 0 {
        return Some(0);
    }
    Some(busy.saturating_mul(100) / total)
}

#[derive(Default)]
struct SurfaceFlingerClient {
    binder: Option<rsbinder::SIBinder>,
}

impl SurfaceFlingerClient {
    fn set_mode(&mut self, mode: i32) -> bool {
        if self.binder.is_none() {
            self.binder = rsbinder::hub::check_service(SF_SERVICE);
        }
        let Some(binder) = self.binder.as_ref() else {
            return false;
        };
        let Some(remote) = binder.as_remote() else {
            self.binder = None;
            return false;
        };
        let Ok(mut data) = remote.prepare_transact(true) else {
            self.binder = None;
            return false;
        };
        if data.write(&mode).is_err() {
            return false;
        }
        match remote.submit_transact(SF_SET_ACTIVE_CONFIG, &data, 0) {
            Ok(_) => true,
            Err(_) => {
                // SurfaceFlinger may have restarted; drop cached binder so next call reconnects.
                self.binder = None;
                false
            }
        }
    }
}

struct DisplaySettingsCache {
    system_xml: PathBuf,
    secure_xml: PathBuf,
    inotify_fd: Option<RawFd>,
    cosmic_inotify_fd: Option<RawFd>,
    initialized: bool,
    last_system_mtime: Option<SystemTime>,
    last_secure_mtime: Option<SystemTime>,
    last_cosmic_mtime: Option<SystemTime>,
    high_perf: bool,
    standard_60_only: bool,
    cosmic_enabled: bool,
    cosmic_timeout_ms: Option<u64>,
    cosmic_locked_mode: Option<i32>,
}

impl Drop for DisplaySettingsCache {
    fn drop(&mut self) {
        if let Some(fd) = self.inotify_fd.take() {
            unsafe {
                libc::close(fd);
            }
        }
        if let Some(fd) = self.cosmic_inotify_fd.take() {
            unsafe {
                libc::close(fd);
            }
        }
    }
}

impl DisplaySettingsCache {
    fn new() -> Self {
        let dir = Path::new("/data/system/users/0");
        let cosmic_dir = Path::new(COSMIC_CONF_DIR);
        Self {
            system_xml: dir.join("settings_system.xml"),
            secure_xml: dir.join("settings_secure.xml"),
            inotify_fd: open_settings_inotify(dir),
            cosmic_inotify_fd: open_settings_inotify(cosmic_dir),
            initialized: false,
            last_system_mtime: None,
            last_secure_mtime: None,
            last_cosmic_mtime: None,
            high_perf: false,
            standard_60_only: false,
            cosmic_enabled: false,
            cosmic_timeout_ms: None,
            cosmic_locked_mode: None,
        }
    }

    fn effective_timeout(&self, default_timeout: Duration) -> Duration {
        self.cosmic_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(default_timeout)
    }

    fn locked_mode(&mut self) -> Option<i32> {
        self.refresh();
        self.cosmic_locked_mode
    }

    fn is_standard_60_only(&mut self) -> bool {
        self.refresh();
        self.standard_60_only || self.cosmic_locked_mode.is_some()
    }

    fn should_idle_drop(&mut self) -> bool {
        self.refresh();
        self.cosmic_enabled
            && self.cosmic_locked_mode.is_none()
            && !self.high_perf
            && !self.standard_60_only
    }

    fn refresh_cosmic(&mut self) {
        if self.cosmic_inotify_fd.is_none() && Path::new(COSMIC_CONF_DIR).exists() {
            self.cosmic_inotify_fd = open_settings_inotify(Path::new(COSMIC_CONF_DIR));
        }
        if self.initialized {
            if let Some(fd) = self.cosmic_inotify_fd {
                if !drain_inotify(fd) {
                    return;
                }
            }
        }
        let conf_path = Path::new(COSMIC_IDLE_FPS_CONF);
        if let Ok(mtime) = fs::metadata(conf_path).and_then(|m| m.modified()) {
            if self.last_cosmic_mtime != Some(mtime) {
                self.last_cosmic_mtime = Some(mtime);
                if let Ok(text) = fs::read_to_string(conf_path) {
                    for line in text.lines() {
                        if let Some((k, v)) = line.split_once('=') {
                            match k.trim() {
                                "enabled" => self.cosmic_enabled = v.trim() != "0",
                                "timeout_ms" => {
                                    self.cosmic_timeout_ms =
                                        v.trim().parse::<u64>().ok().filter(|&ms| ms >= 500);
                                }
                                "refresh_rate" => {
                                    // Only lock SF hardware config for 60/90Hz; 120Hz uses native
                                    // DisplayManager 120Hz (zero Binder 1035 backdoor, matching b88dc9a).
                                    self.cosmic_locked_mode = match v.trim() {
                                        "hz60" => Some(MODE_IDLE_60HZ),
                                        "hz90" => Some(MODE_90HZ),
                                        _ => None,
                                    };
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }

    fn refresh(&mut self) {
        self.refresh_cosmic();
        if self.initialized {
            if let Some(fd) = self.inotify_fd {
                if !drain_inotify(fd) {
                    return;
                }
            }
        }
        self.initialized = true;
        if let Ok(mtime) = fs::metadata(&self.system_xml).and_then(|m| m.modified()) {
            if self.last_system_mtime != Some(mtime) {
                self.last_system_mtime = Some(mtime);
                if let Ok(bytes) = fs::read(&self.system_xml) {
                    let hp =
                        abx_setting_value(&bytes, "high_performance_mode_on").as_deref() == Some("1");
                    let gt =
                        abx_setting_value(&bytes, "gt_mode_state_setting").as_deref() == Some("1");
                    self.high_perf = hp || gt;
                }
            }
        }

        if let Ok(mtime) = fs::metadata(&self.secure_xml).and_then(|m| m.modified()) {
            if self.last_secure_mtime != Some(mtime) {
                self.last_secure_mtime = Some(mtime);
                if let Ok(bytes) = fs::read(&self.secure_xml) {
                    // ColorOS: 2 = Standard 60Hz (no need to override)
                    self.standard_60_only =
                        abx_setting_value(&bytes, "oplus_customize_screen_refresh_rate").as_deref()
                            == Some("2");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_goodix_touch_event() {
        let sample = "\
I: Bus=0019 Vendor=0001 Product=0001 Version=0100
N: Name=\"gpio-keys\"
H: Handlers=event0 cpufreq xiaomitouch
B: PROP=0
B: EV=3

I: Bus=0018 Vendor=0000 Product=0000 Version=0000
N: Name=\"goodix_ts\"
H: Handlers=event7 cpufreq xiaomitouch kgsl sde
B: PROP=2
B: EV=b
";
        assert_eq!(find_touch_event(sample).as_deref(), Some("event7"));
    }

    #[test]
    fn parses_gpu_busy_percentage() {
        assert_eq!(parse_gpu_busy_pct(" 302647 1004619\n"), Some(30));
        assert_eq!(parse_gpu_busy_pct(" 12000 1000000\n"), Some(1));
        assert_eq!(parse_gpu_busy_pct(" 0 0\n"), Some(0));
    }

    #[test]
    fn finds_pmic_pwrkey_event() {
        let sample = "\
N: Name=\"pmic_pwrkey\"
H: Handlers=event2 cpufreq xiaomitouch

N: Name=\"pmic_pwrkey_bark\"
H: Handlers=event5 cpufreq xiaomitouch
";
        assert_eq!(find_pwrkey_event(sample).as_deref(), Some("event2"));
    }
}
