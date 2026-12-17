use crate::sensors::Reading;
use std::sync::{Arc, Mutex, RwLock};

pub mod aidl_bindings {
    include!(concat!(env!("OUT_DIR"), "/thermal_aidl.rs"));
}

use aidl_bindings::android::hardware::thermal::CoolingDevice::CoolingDevice;
use aidl_bindings::android::hardware::thermal::CoolingType::CoolingType;
use aidl_bindings::android::hardware::thermal::ICoolingDeviceChangedCallback::ICoolingDeviceChangedCallback;
use aidl_bindings::android::hardware::thermal::IThermal::IThermal;
use aidl_bindings::android::hardware::thermal::IThermalChangedCallback::IThermalChangedCallback;
use aidl_bindings::android::hardware::thermal::Temperature::Temperature;
use aidl_bindings::android::hardware::thermal::TemperatureThreshold::TemperatureThreshold;
use aidl_bindings::android::hardware::thermal::TemperatureType::TemperatureType;
use aidl_bindings::android::hardware::thermal::ThrottlingSeverity::ThrottlingSeverity;

pub const INSTANCE: &str = "android.hardware.thermal.IThermal/default";

struct CallbackEntry {
    cb: Strong<dyn IThermalChangedCallback>,
    filter: Option<i32>,
}

struct CoolingCallbackEntry {
    cb: Strong<dyn ICoolingDeviceChangedCallback>,
    filter: CoolingType,
}

type Strong<T> = rsbinder::Strong<T>;

#[derive(Default)]
pub(crate) struct CallbackRegistry {
    entries: Mutex<Vec<CallbackEntry>>,
}

#[derive(Default)]
struct CoolingCallbackRegistry {
    entries: Mutex<Vec<CoolingCallbackEntry>>,
}

pub struct SharedState {
    pub temperatures: RwLock<Vec<Temperature>>,
    pub thresholds: Vec<TemperatureThreshold>,
    pub cooling_devices: RwLock<Vec<CoolingDevice>>,
    pub(crate) callbacks: CallbackRegistry,
    cooling_callbacks: CoolingCallbackRegistry,
}

impl SharedState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            temperatures: RwLock::new(Vec::new()),
            thresholds: build_thresholds(),
            cooling_devices: RwLock::new(build_cooling_devices()),
            callbacks: CallbackRegistry {
                entries: Mutex::new(Vec::new()),
            },
            cooling_callbacks: CoolingCallbackRegistry {
                entries: Mutex::new(Vec::new()),
            },
        })
    }
}

fn sev_to_int(s: &ThrottlingSeverity) -> i32 {
    match *s {
        ThrottlingSeverity::LIGHT => 1,
        ThrottlingSeverity::MODERATE => 2,
        ThrottlingSeverity::SEVERE => 3,
        ThrottlingSeverity::CRITICAL => 4,
        ThrottlingSeverity::EMERGENCY => 5,
        ThrottlingSeverity::SHUTDOWN => 6,
        _ => 0,
    }
}

fn ttype_to_int(t: &TemperatureType) -> i32 {
    match *t {
        TemperatureType::CPU => 0,
        TemperatureType::GPU => 1,
        TemperatureType::BATTERY => 2,
        TemperatureType::SKIN => 3,
        TemperatureType::USB_PORT => 4,
        TemperatureType::POWER_AMPLIFIER => 5,
        TemperatureType::BCL_VOLTAGE => 6,
        TemperatureType::BCL_CURRENT => 7,
        TemperatureType::BCL_PERCENTAGE => 8,
        TemperatureType::NPU => 9,
        TemperatureType::TPU => 10,
        TemperatureType::DISPLAY => 11,
        TemperatureType::MODEM => 12,
        TemperatureType::SOC => 13,
        TemperatureType::WIFI => 14,
        TemperatureType::CAMERA => 15,
        TemperatureType::FLASHLIGHT => 16,
        TemperatureType::SPEAKER => 17,
        TemperatureType::AMBIENT => 18,
        TemperatureType::POGO => 19,
        _ => -1,
    }
}

fn sev_enum(v: i32) -> ThrottlingSeverity {
    match v {
        1 => ThrottlingSeverity::LIGHT,
        2 => ThrottlingSeverity::MODERATE,
        3 => ThrottlingSeverity::SEVERE,
        4 => ThrottlingSeverity::CRITICAL,
        5 => ThrottlingSeverity::EMERGENCY,
        6 => ThrottlingSeverity::SHUTDOWN,
        _ => ThrottlingSeverity::NONE,
    }
}

struct SensorSpec {
    name: &'static str,
    ty: TemperatureType,
    kind: SensorKind,
    hot: [Option<i32>; 6],
    cold: [Option<i32>; 6],
}

const NO_THRESHOLDS: [Option<i32>; 6] = [None; 6];

const fn hot_thresholds(severe: i32, shutdown: i32) -> [Option<i32>; 6] {
    [None, None, Some(severe), None, None, Some(shutdown)]
}

const fn cold_thresholds(severe: i32, shutdown: i32) -> [Option<i32>; 6] {
    [None, None, Some(severe), None, None, Some(shutdown)]
}

#[derive(Clone, Copy)]
enum SensorKind {
    Zone(&'static str),
    VirtualSkin,
    BatteryPs,
    Ibat,
    Socd,
    Vbat,
}

static SPECS: &[SensorSpec] = &[
    SensorSpec {
        name: "CPU0",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-0-0"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU1",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-0-1"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU2",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-0-2"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU3",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-0-3"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU4",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-1-0"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU5",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-1-2"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU6",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-1-4"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "CPU7",
        ty: TemperatureType::CPU,
        kind: SensorKind::Zone("cpu-1-6"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "GPU0",
        ty: TemperatureType::GPU,
        kind: SensorKind::Zone("gpuss-0"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "GPU1",
        ty: TemperatureType::GPU,
        kind: SensorKind::Zone("gpuss-1"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "nsp0",
        ty: TemperatureType::NPU,
        kind: SensorKind::Zone("nspss-0"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "nsp1",
        ty: TemperatureType::NPU,
        kind: SensorKind::Zone("nspss-1"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "nsp2",
        ty: TemperatureType::NPU,
        kind: SensorKind::Zone("nspss-2"),
        hot: hot_thresholds(95000, 115000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "ibat",
        ty: TemperatureType::BCL_CURRENT,
        kind: SensorKind::Ibat,
        hot: hot_thresholds(6000, 7500),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "skin",
        ty: TemperatureType::SKIN,
        kind: SensorKind::VirtualSkin,
        hot: hot_thresholds(55000, 95000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "battery",
        ty: TemperatureType::BATTERY,
        kind: SensorKind::BatteryPs,
        hot: hot_thresholds(80000, 90000),
        cold: NO_THRESHOLDS,
    },
    SensorSpec {
        name: "vbat",
        ty: TemperatureType::BCL_VOLTAGE,
        kind: SensorKind::Vbat,
        hot: NO_THRESHOLDS,
        cold: cold_thresholds(3200, 3000),
    },
    SensorSpec {
        name: "socd",
        ty: TemperatureType::BCL_PERCENTAGE,
        kind: SensorKind::Socd,
        hot: hot_thresholds(90, 99),
        cold: NO_THRESHOLDS,
    },
];

fn threshold_divisor(spec: &SensorSpec) -> i32 {
    if matches!(spec.kind, SensorKind::Socd) {
        1
    } else {
        1000
    }
}

fn compute_severity(raw: i32, spec: &SensorSpec) -> i32 {
    let mut s = 0;
    if spec.hot.iter().any(Option::is_some) {
        for (i, th) in spec.hot.iter().enumerate() {
            if let Some(th) = th {
                if raw >= *th {
                    s = i as i32 + 1;
                }
            }
        }
    } else {
        for (i, th) in spec.cold.iter().enumerate() {
            if let Some(th) = th {
                if raw <= *th {
                    s = i as i32 + 1;
                }
            }
        }
    }
    s
}

fn build_temperatures() -> Vec<Temperature> {
    SPECS
        .iter()
        .map(|spec| Temperature {
            r#type: spec.ty,
            name: spec.name.to_string(),
            value: 0.0,
            throttlingStatus: ThrottlingSeverity::NONE,
        })
        .collect()
}

pub fn update_from_reading(
    shared: &Arc<SharedState>,
    r: &Reading,
    zone_reader: &mut dyn FnMut(&str) -> Option<f32>,
) -> Vec<String> {
    let events = Vec::new();
    let mut temps = shared.temperatures.write().unwrap();
    let mut changed = temps.len() != SPECS.len();

    if changed {
        temps.clear();
        temps.extend(build_temperatures());
    }

    for (spec, temperature) in SPECS.iter().zip(temps.iter_mut()) {
        let (raw, value): (i32, f32) = match spec.kind {
            SensorKind::Zone(z) => {
                let v = zone_reader(z).unwrap_or(25000.0) as i32;
                (v, v as f32 / 1000.0)
            }
            SensorKind::VirtualSkin => (r.virtual_temp, r.virtual_temp as f32 / 1000.0),
            SensorKind::BatteryPs => (r.battery_temp, r.battery_temp as f32 / 1000.0),
            SensorKind::Ibat => {
                let v = zone_reader("pm8350b-ibat-lvl0").unwrap_or(0.0) as i32;
                (v, v as f32 / 1000.0)
            }
            SensorKind::Socd => {
                let v = zone_reader("socd").unwrap_or(0.0) as i32;
                (v, v as f32)
            }
            SensorKind::Vbat => {
                let v = zone_reader("vbat").unwrap_or(3800.0) as i32;
                let mv = if v > 10000 { v / 1000 } else { v };
                (mv, mv as f32 / 1000.0)
            }
        };
        let severity = sev_enum(compute_severity(raw, spec));
        let old_severity = sev_to_int(&temperature.throttlingStatus);
        let new_severity = sev_to_int(&severity);
        temperature.value = value;
        temperature.throttlingStatus = severity;
        if old_severity != new_severity {
            changed = true;
        }
    }
    drop(temps);

    if !changed {
        return events;
    }

    let snapshot: Vec<Temperature> = shared
        .temperatures
        .read()
        .unwrap()
        .iter()
        .map(|t| Temperature {
            r#type: t.r#type,
            name: t.name.clone(),
            value: t.value,
            throttlingStatus: t.throttlingStatus,
        })
        .collect();
    let mut entries = shared.callbacks.entries.lock().unwrap();
    entries.retain_mut(|entry| {
        for spec in SPECS.iter() {
            if let Some(f) = entry.filter {
                if ttype_to_int(&spec.ty) != f {
                    continue;
                }
            }
            if let Some(t) = snapshot.iter().find(|t| t.name == spec.name) {
                if entry.cb.notifyThrottling(t).is_err() {
                    return false;
                }
            }
        }
        true
    });

    events
}
fn build_thresholds() -> Vec<TemperatureThreshold> {
    SPECS
        .iter()
        .map(|s| {
            let divisor = threshold_divisor(s) as f32;
            let hot: Vec<f32> = s
                .hot
                .iter()
                .map(|value| value.map_or(f32::NAN, |v| v as f32 / divisor))
                .collect();
            let cold: Vec<f32> = if s.cold.iter().any(Option::is_some) {
                s.cold
                    .iter()
                    .map(|value| value.map_or(f32::NAN, |v| v as f32 / divisor))
                    .collect()
            } else {
                Vec::new()
            };
            TemperatureThreshold {
                coldThrottlingThresholds: cold,
                hotThrottlingThresholds: if s.hot.iter().any(Option::is_some) {
                    hot
                } else {
                    Vec::new()
                },
                name: s.name.to_string(),
                r#type: s.ty,
            }
        })
        .collect()
}
fn build_cooling_devices() -> Vec<CoolingDevice> {
    [
        ("thermal-cpufreq-0", CoolingType::CPU),
        ("thermal-cpufreq-1", CoolingType::CPU),
        ("thermal-cpufreq-2", CoolingType::CPU),
        ("thermal-devfreq-0", CoolingType::GPU),
        ("cdsp_hw", CoolingType::NPU),
        ("cdsp", CoolingType::NPU),
        ("battery", CoolingType::BATTERY),
    ]
    .into_iter()
    .map(|(name, ty)| CoolingDevice {
        name: name.to_string(),
        r#type: ty,
        value: 0,
        powerLimitMw: 0,
        powerMw: 0,
        timeWindowMs: 0,
    })
    .collect()
}
pub fn refresh_cooling_devices(shared: &Arc<SharedState>, states: &[(&str, i64)]) {
    let mut changed = Vec::new();
    {
        let mut list = shared.cooling_devices.write().unwrap();
        for (device, (_, value)) in list.iter_mut().zip(states) {
            if device.value != *value {
                device.value = *value;
                changed.push(CoolingDevice {
                    r#type: device.r#type,
                    name: device.name.clone(),
                    value: *value,
                    powerLimitMw: device.powerLimitMw,
                    powerMw: device.powerMw,
                    timeWindowMs: device.timeWindowMs,
                });
            }
        }
    }
    if changed.is_empty() {
        return;
    }
    let mut entries = shared.cooling_callbacks.entries.lock().unwrap();
    entries.retain_mut(|entry| {
        for device in &changed {
            if entry.filter == device.r#type && entry.cb.notifyCoolingDeviceChanged(device).is_err()
            {
                return false;
            }
        }
        true
    });
}

pub struct ThermalServiceImpl {
    pub shared: Arc<SharedState>,
}

impl rsbinder::Interface for ThermalServiceImpl {}

impl IThermal for ThermalServiceImpl {
    fn getCoolingDevices(&self) -> rsbinder::BinderResult<Vec<CoolingDevice>> {
        Ok(self
            .shared
            .cooling_devices
            .read()
            .unwrap()
            .iter()
            .map(|c| CoolingDevice {
                r#type: c.r#type,
                name: c.name.clone(),
                value: c.value,
                powerLimitMw: c.powerLimitMw,
                powerMw: c.powerMw,
                timeWindowMs: c.timeWindowMs,
            })
            .collect())
    }

    fn getCoolingDevicesWithType(
        &self,
        arg_type: CoolingType,
    ) -> rsbinder::BinderResult<Vec<CoolingDevice>> {
        Ok(self
            .shared
            .cooling_devices
            .read()
            .unwrap()
            .iter()
            .filter(|c| c.r#type == arg_type)
            .map(|c| CoolingDevice {
                r#type: c.r#type,
                name: c.name.clone(),
                value: c.value,
                powerLimitMw: c.powerLimitMw,
                powerMw: c.powerMw,
                timeWindowMs: c.timeWindowMs,
            })
            .collect())
    }

    fn getTemperatures(&self) -> rsbinder::BinderResult<Vec<Temperature>> {
        Ok(self
            .shared
            .temperatures
            .read()
            .unwrap()
            .iter()
            .map(|t| Temperature {
                r#type: t.r#type,
                name: t.name.clone(),
                value: t.value,
                throttlingStatus: t.throttlingStatus,
            })
            .collect())
    }

    fn getTemperaturesWithType(
        &self,
        arg_type: TemperatureType,
    ) -> rsbinder::BinderResult<Vec<Temperature>> {
        Ok(self
            .shared
            .temperatures
            .read()
            .unwrap()
            .iter()
            .filter(|t| t.r#type == arg_type)
            .map(|t| Temperature {
                r#type: t.r#type,
                name: t.name.clone(),
                value: t.value,
                throttlingStatus: t.throttlingStatus,
            })
            .collect())
    }

    fn getTemperatureThresholds(&self) -> rsbinder::BinderResult<Vec<TemperatureThreshold>> {
        Ok(self
            .shared
            .thresholds
            .iter()
            .map(|t| TemperatureThreshold {
                r#type: t.r#type,
                name: t.name.clone(),
                hotThrottlingThresholds: t.hotThrottlingThresholds.clone(),
                coldThrottlingThresholds: t.coldThrottlingThresholds.clone(),
            })
            .collect())
    }

    fn getTemperatureThresholdsWithType(
        &self,
        arg_type: TemperatureType,
    ) -> rsbinder::BinderResult<Vec<TemperatureThreshold>> {
        Ok(self
            .shared
            .thresholds
            .iter()
            .filter(|t| t.r#type == arg_type)
            .map(|t| TemperatureThreshold {
                r#type: t.r#type,
                name: t.name.clone(),
                hotThrottlingThresholds: t.hotThrottlingThresholds.clone(),
                coldThrottlingThresholds: t.coldThrottlingThresholds.clone(),
            })
            .collect())
    }

    fn registerThermalChangedCallback(
        &self,
        arg_callback: &Strong<dyn IThermalChangedCallback>,
    ) -> rsbinder::BinderResult<()> {
        self.registerThermalChangedCallbackWithType(arg_callback, TemperatureType::UNKNOWN)
    }

    fn registerThermalChangedCallbackWithType(
        &self,
        arg_callback: &Strong<dyn IThermalChangedCallback>,
        arg_type: TemperatureType,
    ) -> rsbinder::BinderResult<()> {
        let mut entries = self.shared.callbacks.entries.lock().unwrap();
        if entries
            .iter()
            .any(|e| e.cb.as_binder() == arg_callback.as_binder())
        {
            return Err(rsbinder::StatusCode::BadValue.into());
        }
        let filter = match arg_type {
            TemperatureType::UNKNOWN => None,
            _ => Some(ttype_to_int(&arg_type)),
        };
        entries.push(CallbackEntry {
            cb: arg_callback.clone(),
            filter,
        });
        Ok(())
    }

    fn unregisterThermalChangedCallback(
        &self,
        arg_callback: &Strong<dyn IThermalChangedCallback>,
    ) -> rsbinder::BinderResult<()> {
        let mut entries = self.shared.callbacks.entries.lock().unwrap();
        entries.retain(|e| e.cb.as_binder() != arg_callback.as_binder());
        Ok(())
    }

    fn registerCoolingDeviceChangedCallbackWithType(
        &self,
        arg_callback: &Strong<dyn ICoolingDeviceChangedCallback>,
        arg_type: CoolingType,
    ) -> rsbinder::BinderResult<()> {
        let mut entries = self.shared.cooling_callbacks.entries.lock().unwrap();
        if entries
            .iter()
            .any(|e| e.cb.as_binder() == arg_callback.as_binder())
        {
            return Err(rsbinder::StatusCode::BadValue.into());
        }
        entries.push(CoolingCallbackEntry {
            cb: arg_callback.clone(),
            filter: arg_type,
        });
        Ok(())
    }

    fn unregisterCoolingDeviceChangedCallback(
        &self,
        arg_callback: &Strong<dyn ICoolingDeviceChangedCallback>,
    ) -> rsbinder::BinderResult<()> {
        let mut entries = self.shared.cooling_callbacks.entries.lock().unwrap();
        entries.retain(|e| e.cb.as_binder() != arg_callback.as_binder());
        Ok(())
    }

    fn forecastSkinTemperature(&self, forecast_seconds: i32) -> rsbinder::BinderResult<f32> {
        if forecast_seconds < 0 {
            return Err(rsbinder::StatusCode::BadValue.into());
        }
        Ok(f32::NAN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> &'static SensorSpec {
        SPECS.iter().find(|spec| spec.name == name).unwrap()
    }

    #[test]
    fn marble_sensor_thresholds_match_stock_config() {
        let cpu = build_thresholds();
        let cpu0 = cpu.iter().find(|t| t.name == "CPU0").unwrap();
        assert_eq!(cpu0.hotThrottlingThresholds[2], 95.0);
        assert_eq!(cpu0.hotThrottlingThresholds[5], 115.0);
        assert!(cpu0.hotThrottlingThresholds[0].is_nan());

        let battery = cpu.iter().find(|t| t.name == "battery").unwrap();
        assert_eq!(battery.hotThrottlingThresholds[2], 80.0);
        assert_eq!(battery.hotThrottlingThresholds[5], 90.0);

        let vbat = cpu.iter().find(|t| t.name == "vbat").unwrap();
        assert!(vbat.hotThrottlingThresholds.is_empty());
        assert_eq!(vbat.coldThrottlingThresholds[2], 3.2);
        assert_eq!(vbat.coldThrottlingThresholds[5], 3.0);

        let socd = cpu.iter().find(|t| t.name == "socd").unwrap();
        assert_eq!(socd.hotThrottlingThresholds[2], 90.0);
        assert_eq!(socd.hotThrottlingThresholds[5], 99.0);
    }

    #[test]
    fn severity_respects_hot_and_cold_thresholds() {
        assert_eq!(compute_severity(94999, spec("CPU0")), 0);
        assert_eq!(compute_severity(95000, spec("CPU0")), 3);
        assert_eq!(compute_severity(115000, spec("CPU0")), 6);
        assert_eq!(compute_severity(3999, spec("vbat")), 0);
        assert_eq!(compute_severity(3200, spec("vbat")), 3);
        assert_eq!(compute_severity(3000, spec("vbat")), 6);
        assert_eq!(compute_severity(90, spec("socd")), 3);
        assert_eq!(compute_severity(99, spec("socd")), 6);
        assert_eq!(compute_severity(6000, spec("ibat")), 3);
        assert_eq!(compute_severity(7500, spec("ibat")), 6);
    }
}
