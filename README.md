# kave-thermalized (`hoshikv-thermal`)

Rust implementation of the `android.hardware.thermal.IThermal/default` AIDL HAL and embedded Xiaomi `mi_thermald` policy engine for **Redmi Note 12 Turbo / POCO F5 (`marble`, SM7475)** running ColorOS.

Replaces both `android.hardware.thermal-service.qti` and stock `/vendor/bin/mi_thermald` with a single native binary (`/vendor/bin/hoshikv-thermal`).

---

## Features

- **Unified AIDL Thermal HAL + Policy Engine**: Runs `android.hardware.thermal.IThermal/default` and the `mi_thermald` policy worker pool in one process (no external `mi_thermald` daemon).
- **Stock Xiaomi Encrypted Policy Support**: Decrypts and parses stock `/odm/etc/thermal-*.conf`, `/vendor/etc/thermal-map.conf`, and `/vendor/etc/thermald-devices.conf` (AES-128-CBC with PKCS#7 or legacy NUL padding, plus plaintext INI).
- **`mi_thermald` Worker Types**: Implements `monitor`, `ss` (stepped), and `sic` (PID) algorithms with multi-device arbitration (`select_higher` / `select_lower`).
- **Dynamic `sconfig` Profile Switching**: Watches `/sys/class/thermal/thermal_message/sconfig` every 500 ms and hot-reloads the matching profile from `thermal-map.conf` while preserving sensor history and resetting unused cooling limits.
- **ColorOS Power Mode Sync**: Watches ColorOS battery/performance settings directly via `mtime`-cached Android Binary XML (ABX) reads and syncs them to `sconfig`:
  - **Power Saving** (`low_power=1`, `POWER_SAVE_MODE_OPEN=1`, or non-zero `low_power_level_state`) → `sconfig = 8` (`thermal-phone.conf`)
  - **GT / Pro Gamer** (`gt_mode_state_setting=1`) → `sconfig = 10` (`thermal-nolimits.conf`)
  - **High Performance** (`high_performance_mode_on=1` or non-zero `speed_mode`) → `sconfig = 520` (`thermal-hp-mgame.conf`)
  - **Balanced** (fallback) → `sconfig = 0` (`thermal-normal.conf`)
  - Manual `sconfig` overrides are preserved until the user switches modes in Settings.
- **Late-Registering Sensor Recovery**: Lazily re-probes thermal zones (`battery`, `/sys/class/power_supply/battery/temp`, etc.) and cooling devices every 5 s if they were not ready during early boot, and normalizes decidegree battery readings (`375` → `37500` m°C).
- **Optional Idle 60 Hz**: The existing `idle-fps` thread only activates when `/data/vendor/kave_cosmic/idle_fps.conf` is present; disable regardless with `HOSHIKV_IDLE_FPS=0`.
- **Stock `VIRTUAL-SENSOR0` Skin Model**: Computes virtual skin temperature using the marble stock weights (`cpu=186`, `batt=177`, `chg=160`, `wifi=-210`, `pa0=-35`, `pa1=125`, `quiet=529`, `weight_sum=1000`, `compensation=1045`) plus `board_sensor_temp_comp`. The engine publishes the result to `thermal_message/board_sensor_temp`.

---

## Architecture

One process (`/vendor/bin/hoshikv-thermal`) with three runtime roles:

1. **Main loop (`hoshikv-thermal`)** — Runs every 1000 ms, reads thermal zones + cooling device states, updates `SharedState`, and dispatches AIDL `IThermalChangedCallback` notifications when throttling severity changes.
2. **Binder pool (`binder-pool`)** — Registers and serves `android.hardware.thermal.IThermal/default` via `rsbinder`.
3. **Policy engine (`mi-thermald`)** — Loads the active vendor INI policy, spawns algorithm worker threads, initializes `sconfig` from the current ColorOS mode, polls `sconfig` + ColorOS settings every 500 ms, and publishes `board_sensor_temp`.

Logs go to stdout and `/dev/kmsg` with the `hoshikv-thermal:` prefix.

---

## AIDL HAL Interface

### Exposed Temperatures

| Type | Names | Kernel Zones / Source |
|---|---|---|
| `CPU` | `CPU0`–`CPU7` | `cpu-0-0`–`cpu-0-3`, `cpu-1-0`, `cpu-1-2`, `cpu-1-4`, `cpu-1-6` |
| `GPU` | `GPU0`–`GPU1` | `gpuss-0`, `gpuss-1` |
| `NPU` | `nsp0`–`nsp2` | `nspss-0`, `nspss-1`, `nspss-2` |
| `BCL_CURRENT` | `ibat` | `pm8350b-ibat-lvl0` |
| `SKIN` | `skin` | Weighted `VIRTUAL-SENSOR0` model |
| `BATTERY` | `battery` | `/sys/class/power_supply/battery/temp` (fallback: `battery` zone) |
| `BCL_VOLTAGE` | `vbat` | `vbat` |
| `BCL_PERCENTAGE` | `socd` | `socd` |

### Configured Throttling Thresholds

Only severities present in the marble stock config are populated; unspecified slots are reported as `NaN`.

| Sensor | Hot (°C) | Cold (°C) |
|---|---|---|
| CPU0–CPU7, GPU0–GPU1, nsp0–nsp2 | SEVERE `95`, SHUTDOWN `115` | — |
| `skin` | SEVERE `55`, SHUTDOWN `95` | — |
| `battery` | SEVERE `80`, SHUTDOWN `90` | — |
| `ibat` | SEVERE `6.0`, SHUTDOWN `7.5` | — |
| `socd` | SEVERE `90`, SHUTDOWN `99` | — |
| `vbat` | — | SEVERE `3.2`, SHUTDOWN `3.0` |

### Exposed Cooling Devices

`thermal-cpufreq-0`, `thermal-cpufreq-1`, `thermal-cpufreq-2`, `thermal-devfreq-0`, `cdsp_hw`, `cdsp`, `battery`.

---

## Policy Loading & `sconfig` Profiles

### Initial Profile Resolution

1. `MI_THERMALD_CONFIG` (if explicitly set).
2. Charger boot mode (`ro.bootmode=charger` or `MI_THERMALD_BOOTMODE`): `thermal-chg-only.conf`.
3. Region map (`thermal-region-map.conf`) matched against `ro.boot.hwversion`.
4. `/data/vendor/thermal/thermal-global-mode` mapped through `thermal-map.conf`.
5. Fallback: `thermal-normal.conf` (searched in `/data/vendor/thermal/config/`, `MI_THERMALD_CONFIG_DIR`, `/odm/etc/`, `/vendor/etc/`).

Profile IDs are resolved directly from the stock marble `thermal-map.conf`. Key modes used by ColorOS sync:

| `sconfig` | Profile |
|---:|---|
| `0` | `thermal-normal.conf` |
| `8` | `thermal-phone.conf` |
| `10` | `thermal-nolimits.conf` |
| `500` | `thermal-hp-normal.conf` |
| `520` | `thermal-hp-mgame.conf` |

### Environment Overrides (Testing / Debugging)

| Variable | Purpose |
|---|---|
| `MI_THERMALD_CONFIG_DIR` | Override config search directory |
| `MI_THERMALD_CONFIG` | Force a specific INI config file |
| `MI_THERMALD_MAP` | Override `thermal-map.conf` path |
| `MI_THERMALD_REGION_MAP` | Override `thermal-region-map.conf` path |
| `MI_THERMALD_DEVICES` | Override `thermald-devices.conf` path |
| `MI_THERMALD_SYSFS_ROOT` | Prefix for sysfs/settings paths (useful for host tests) |
| `MI_THERMALD_HWVERSION` | Override `ro.boot.hwversion` |
| `MI_THERMALD_BOOTMODE` | Override `ro.bootmode` |
| `MI_THERMALD_DRY_RUN` | Log writes without touching sysfs (`1`/`true`) |
| `MI_THERMALD_VERBOSE` | Enable verbose worker and switch logging (`1`/`true`) |

---

## Project Structure

```text
.
├── aidl/android/hardware/thermal/  # AOSP Thermal AIDL definitions
├── src/
│   ├── main.rs                     # Process entry, binder thread, 1s HAL tick
│   ├── hal.rs                      # IThermal AIDL service, thresholds, callbacks
│   ├── idle_fps.rs                 # Optional touch-driven idle FPS control
│   ├── sensors.rs                  # HAL sensor probing, lazy re-probe, VIRTUAL-SENSOR0
│   ├── sysfs.rs                    # Cached sysfs & cooling-device helpers
│   ├── mi_thermald.rs              # Policy loader, sconfig watcher, ColorOS ABX mode sync
│   ├── algos.rs                    # monitor / ss / sic policy workers
│   ├── config.rs                   # INI, device, thermal-map, and region-map parsers
│   ├── crypto.rs                   # AES-128-CBC decryptor for vendor thermal configs
│   ├── devices.rs                  # Multi-algo cooling-device arbitration & sysfs writes
│   └── thermal_sensors.rs          # Engine sensor store & virtual sensor evaluation
├── build.rs                        # Generates Rust AIDL bindings via rsbinder-aidl
├── Cargo.toml
└── Cargo.lock
```

---

## Build & Test

`.cargo/config.toml` defaults to `aarch64-linux-android` using `/opt/android-ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android28-clang`.

```bash
# Host unit tests (26 tests)
cargo test --target x86_64-unknown-linux-gnu

# Android release binary -> target/aarch64-linux-android/release/hoshikv-thermal
cargo build --release --target aarch64-linux-android

# Optional verbose/debug logging build
cargo build --release --features debug-log --target aarch64-linux-android
```

---

## Deployment

Install the binary to `/vendor/bin/hoshikv-thermal` (`0755`, `u:object_r:mi_thermald_exec:s0`) and start it from `/vendor/etc/init/hw/init.mi_thermald.rc`:

```rc
on charger
    wait /sys/class/power_supply/usb/type
    start mi_thermald

on boot
    wait /sys/class/power_supply/usb/type
    start mi_thermald

service mi_thermald /system/vendor/bin/hoshikv-thermal
    class hal
    user root
    group system
    interface aidl android.hardware.thermal.IThermal/default
    seclabel u:r:mi_thermald:s0
```

Required SELinux rules in `odm_sepolicy.cil` for Enforcing mode (ColorOS settings ABX read + kmsg logging):

```cil
(allow mi_thermald system_data_file_34_0 (dir (search getattr)))
(allow mi_thermald system_data_file_34_0 (file (read open getattr)))
(allow mi_thermald kmsg_device_34_0 (chr_file (write append open)))
```

### Verification on Device

```bash
adb shell dmesg | grep hoshikv-thermal
adb shell cat /sys/class/thermal/thermal_message/sconfig
adb shell dumpsys thermalservice
```

---

## Licensing

The AIDL interface files under `aidl/android/hardware/thermal/` are derived from AOSP and retain their original Apache-2.0 headers.
