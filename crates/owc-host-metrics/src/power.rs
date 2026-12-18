use std::path::Path;

use sysinfo::Components;

use crate::types::{
    AvailabilityClass, BatteryBand, ClockSyncState, HardwareProfile, HostState, PowerSource,
    ThermalState,
};

#[derive(Debug, Clone)]
pub(crate) struct PowerSample {
    pub power: PowerSource,
    pub battery_band: Option<BatteryBand>,
    pub has_battery: bool,
    pub low_power_mode: Option<bool>,
    pub thermal: ThermalState,
    pub clock_sync: ClockSyncState,
}

pub(crate) struct PowerCollector {
    components: Option<Components>,
}

impl PowerCollector {
    pub(crate) fn new() -> Self {
        let components = Components::new_with_refreshed_list().ok();
        Self { components }
    }

    pub(crate) fn sample(&mut self) -> PowerSample {
        let (power, battery_band, has_battery) = read_power_supply();
        let low_power_mode = read_low_power_mode();
        let thermal = self.read_thermal_state();
        let clock_sync = read_clock_sync();

        PowerSample {
            power,
            battery_band,
            has_battery,
            low_power_mode,
            thermal,
            clock_sync,
        }
    }

    fn read_thermal_state(&mut self) -> ThermalState {
        let mut max_temp_c: Option<f64> = None;

        if let Some(components) = self.components.as_mut() {
            components.refresh(false);
            for component in components.iter() {
                if let Some(temp) = component.temperature() {
                    let temp_c = f64::from(temp);
                    if temp_c > 0.0 && temp_c < 150.0 {
                        max_temp_c = Some(max_temp_c.map_or(temp_c, |cur| cur.max(temp_c)));
                    }
                }
            }
        }

        if max_temp_c.is_none()
            && cfg!(target_os = "linux")
            && let Some(temp_c) = read_linux_thermal_zones_max_c()
        {
            max_temp_c = Some(temp_c);
        }

        match max_temp_c {
            Some(temp) => classify_thermal_c(temp),
            None => ThermalState::Unavailable,
        }
    }
}

pub(crate) fn classify_thermal_c(temp_c: f64) -> ThermalState {
    if temp_c >= 92.0 {
        ThermalState::Critical
    } else if temp_c >= 82.0 {
        ThermalState::Serious
    } else if temp_c >= 70.0 {
        ThermalState::Fair
    } else {
        ThermalState::Nominal
    }
}

pub(crate) fn classify_battery_band(percent: u8) -> BatteryBand {
    match percent {
        0..=10 => BatteryBand::Critical,
        11..=25 => BatteryBand::Low,
        26..=60 => BatteryBand::Medium,
        61..=95 => BatteryBand::High,
        _ => BatteryBand::Full,
    }
}

pub(crate) fn derive_host_state(
    sample: &PowerSample,
    hardware: &HardwareProfile,
    metered_network: Option<bool>,
) -> HostState {
    let availability_class = if sample.has_battery || sample.power == PowerSource::Battery {
        AvailabilityClass::Laptop
    } else if sample.low_power_mode == Some(true)
        || hardware.logical_cores <= 1
        || hardware.effective_ram_mb <= 1024
    {
        AvailabilityClass::Constrained
    } else if hardware.gpu {
        AvailabilityClass::Desktop
    } else if matches!(sample.power, PowerSource::Ac | PowerSource::Ups)
        || (hardware.logical_cores >= 2 && hardware.effective_ram_mb >= 2048)
    {
        AvailabilityClass::AlwaysOn
    } else {
        AvailabilityClass::Unknown
    };

    HostState {
        power: sample.power,
        battery_band: sample.battery_band,
        low_power_mode: sample.low_power_mode,
        metered_network,
        thermal: sample.thermal,
        clock_sync: sample.clock_sync,
        availability_class,
    }
}

fn read_power_supply() -> (PowerSource, Option<BatteryBand>, bool) {
    if !cfg!(target_os = "linux") {
        return (PowerSource::Unknown, None, false);
    }
    let dir = Path::new("/sys/class/power_supply");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (PowerSource::Unknown, None, false);
    };

    let mut has_mains_online = false;
    let mut has_mains_entry = false;
    let mut has_ups = false;
    let mut has_battery = false;
    let mut discharging = false;
    let mut battery_capacities: Vec<u8> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let supply_type = read_trimmed(&path.join("type")).unwrap_or_default();
        let scope = read_trimmed(&path.join("scope")).unwrap_or_default();
        if scope.eq_ignore_ascii_case("device") {
            continue;
        }
        match supply_type.as_str() {
            "Battery" => {
                has_battery = true;
                if let Some(status) = read_trimmed(&path.join("status"))
                    && status.eq_ignore_ascii_case("discharging")
                {
                    discharging = true;
                }
                if let Some(cap) = read_trimmed(&path.join("capacity"))
                    && let Ok(pct) = cap.parse::<u8>()
                {
                    battery_capacities.push(pct.min(100));
                }
            }
            "Mains" | "USB" => {
                has_mains_entry = true;
                if read_trimmed(&path.join("online")).as_deref() == Some("1") {
                    has_mains_online = true;
                }
            }
            "UPS" => {
                has_ups = true;
            }
            _ => {}
        }
    }

    let battery_band = if battery_capacities.is_empty() {
        None
    } else {
        let avg = battery_capacities
            .iter()
            .map(|&v| u32::from(v))
            .sum::<u32>()
            / (battery_capacities.len() as u32);
        Some(classify_battery_band(avg as u8))
    };

    let power = if has_ups {
        PowerSource::Ups
    } else if has_battery && (discharging || (has_mains_entry && !has_mains_online)) {
        PowerSource::Battery
    } else if has_mains_online || has_battery {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    };

    (power, battery_band, has_battery)
}

fn read_low_power_mode() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if let Some(profile) = read_trimmed(Path::new("/sys/firmware/acpi/platform_profile")) {
        return match profile.as_str() {
            "low-power" | "quiet" => Some(true),
            "balanced" | "balanced-performance" | "performance" => Some(false),
            _ => None,
        };
    }
    if let Some(epp) = read_trimmed(Path::new(
        "/sys/devices/system/cpu/cpufreq/policy0/energy_performance_preference",
    )) {
        return match epp.as_str() {
            "power" | "balance_power" => Some(true),
            "default" | "balance_performance" | "performance" => Some(false),
            _ => None,
        };
    }
    None
}

fn read_linux_thermal_zones_max_c() -> Option<f64> {
    let dir = Path::new("/sys/class/thermal");
    let entries = std::fs::read_dir(dir).ok()?;
    let mut max_c: Option<f64> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("thermal_zone") {
            continue;
        }
        if let Some(raw) = read_trimmed(&entry.path().join("temp"))
            && let Ok(millideg) = raw.parse::<i64>()
        {
            let temp_c = (millideg as f64) / 1000.0;
            if temp_c > 0.0 && temp_c < 150.0 {
                max_c = Some(max_c.map_or(temp_c, |cur| cur.max(temp_c)));
            }
        }
    }
    max_c
}

fn read_clock_sync() -> ClockSyncState {
    if !cfg!(target_os = "linux") {
        return ClockSyncState::Unavailable;
    }
    if Path::new("/run/systemd/timesync/synchronized").exists() {
        return ClockSyncState::Synced;
    }
    if Path::new("/var/lib/chrony/drift").exists() || Path::new("/run/chrony/chronyd.pid").exists()
    {
        return ClockSyncState::Synced;
    }
    ClockSyncState::Unavailable
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}
