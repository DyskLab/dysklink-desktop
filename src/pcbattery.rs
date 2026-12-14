//! This PC's battery for the Tools page: charge, power going in or out, time left, and health (what it holds now
//! against what it held new). Linux reads sysfs; on Windows the charge comes from the system and the rest from WMI.

use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: i32,
    pub charging: bool,
    /// Plugged in and not filling up (full, or held).
    pub plugged: bool,
    pub watts: Option<f32>,
    pub health: Option<i32>,
    pub cycles: Option<i32>,
    pub minutes_left: Option<i32>,
}

impl Battery {
    /// "Charging", "Plugged in", or "On battery".
    pub fn state(&self) -> &'static str {
        if self.charging {
            "Charging"
        } else if self.plugged {
            "Plugged in"
        } else {
            "On battery"
        }
    }

    /// The label and value pairs under the charge. What the system doesn't say is left out.
    pub fn details(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(w) = self.watts.filter(|w| *w >= 0.1) {
            out.push((if self.charging { "Power going in" } else { "Power used" }, format!("{w:.1} W")));
        }
        if let Some(m) = self.minutes_left.filter(|m| *m > 0) {
            let text = if m >= 60 { format!("{} h {} min", m / 60, m % 60) } else { format!("{m} min") };
            out.push((if self.charging { "Full in" } else { "Time left" }, text));
        }
        if let Some(h) = self.health {
            out.push(("Health", format!("{h}% of new capacity")));
        }
        if let Some(c) = self.cycles {
            out.push(("Charge cycles", c.to_string()));
        }
        out
    }
}

/// What's left of [full] against [design], as a percent. None when either is missing or zero.
pub fn health(full: Option<f64>, design: Option<f64>) -> Option<i32> {
    let (full, design) = (full.filter(|v| *v > 0.0)?, design.filter(|v| *v > 0.0)?);
    Some(((full / design * 100.0).round() as i32).min(100))
}

/// The first battery under a `power_supply` directory of sysfs.
pub fn read_sysfs(dir: &Path) -> Option<Battery> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    let read = |path: &Path, name: &str| std::fs::read_to_string(path.join(name)).ok().map(|s| s.trim().to_string());
    // Mice and keyboards are batteries too, with a scope of "Device".
    let path = entries
        .into_iter()
        .find(|p| read(p, "type").as_deref() == Some("Battery") && read(p, "scope").as_deref() != Some("Device"))?;
    let number = |name: &str| read(&path, name).and_then(|v| v.parse::<f64>().ok());
    let percent = number("capacity")?.clamp(0.0, 100.0) as i32;
    let status = read(&path, "status").unwrap_or_default();
    let charging = status == "Charging";
    // Energy (µWh) and power (µW) where the driver has them, else charge (µAh) and current (µA).
    let energy = number("energy_now").is_some() || number("energy_full").is_some();
    let (now, full, design, rate) = if energy {
        (number("energy_now"), number("energy_full"), number("energy_full_design"), number("power_now"))
    } else {
        (number("charge_now"), number("charge_full"), number("charge_full_design"), number("current_now"))
    };
    let rate = rate.map(f64::abs).filter(|r| *r > 0.0);
    let watts = match (energy, rate) {
        (true, Some(r)) => Some((r / 1e6) as f32),
        (false, Some(amps)) => number("voltage_now").map(|v| ((amps / 1e6) * (v / 1e6)) as f32),
        _ => None,
    };
    let left = match (charging, now, full) {
        (true, Some(n), Some(f)) => Some((f - n).max(0.0)),
        (false, Some(n), _) if status == "Discharging" => Some(n),
        _ => None,
    };
    Some(Battery {
        percent,
        charging,
        plugged: matches!(status.as_str(), "Full" | "Not charging"),
        watts,
        health: health(full, design),
        cycles: number("cycle_count").map(|c| c as i32).filter(|c| *c > 0),
        minutes_left: left.zip(rate).map(|(l, r)| (l / r * 60.0) as i32),
    })
}

/// This PC's battery now, or None without one. On Windows this runs PowerShell for the health and power, which
/// takes a second: call it off the window's thread.
pub fn read() -> Option<Battery> {
    #[cfg(target_os = "linux")]
    {
        read_sysfs(Path::new("/sys/class/power_supply"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let (percent, plugged) = crate::hub::battery()?;
        let mut battery = Battery { percent, charging: plugged && percent < 100, plugged, ..Default::default() };
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", WMI_SCRIPT])
            .creation_flags(0x0800_0000)
            .output();
        if let Ok(out) = out {
            add_wmi(&mut battery, &String::from_utf8_lossy(&out.stdout));
        }
        Some(battery)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// The PowerShell that asks WMI about the battery; prints `name=value` lines.
pub const WMI_SCRIPT: &str = "$n='root/wmi'; \
$s=Get-CimInstance -Namespace $n BatteryStatus -ErrorAction SilentlyContinue | Select-Object -First 1; \
$f=Get-CimInstance -Namespace $n BatteryFullChargedCapacity -ErrorAction SilentlyContinue | Select-Object -First 1; \
$d=Get-CimInstance -Namespace $n BatteryStaticData -ErrorAction SilentlyContinue | Select-Object -First 1; \
$c=Get-CimInstance -Namespace $n BatteryCycleCount -ErrorAction SilentlyContinue | Select-Object -First 1; \
\"charge=$($s.ChargeRate)\"; \"discharge=$($s.DischargeRate)\"; \"remaining=$($s.RemainingCapacity)\"; \
\"full=$($f.FullChargedCapacity)\"; \"design=$($d.DesignedCapacity)\"; \"cycles=$($c.CycleCount)\"";

/// Fills in what WMI printed (mW and mWh) into a battery whose charge is already known.
pub fn add_wmi(battery: &mut Battery, output: &str) {
    let number = |name: &str| {
        output
            .lines()
            .filter_map(|l| l.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .and_then(|(_, v)| v.parse::<f64>().ok())
            .filter(|v| *v > 0.0)
    };
    let (full, design) = (number("full"), number("design"));
    let rate = if battery.charging { number("charge") } else { number("discharge") };
    battery.watts = rate.map(|r| (r / 1000.0) as f32);
    battery.health = health(full, design);
    battery.cycles = number("cycles").map(|c| c as i32);
    let left = match (battery.charging, number("remaining"), full) {
        (true, Some(n), Some(f)) => Some((f - n).max(0.0)),
        (false, Some(n), _) if !battery.plugged => Some(n),
        _ => None,
    };
    battery.minutes_left = left.zip(rate).map(|(l, r)| (l / r * 60.0) as i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for (f, v) in files {
            std::fs::write(d.join(f), format!("{v}\n")).unwrap();
        }
    }

    #[test]
    fn a_laptop_battery_is_read_and_a_mouse_is_not() {
        let dir = std::env::temp_dir().join(format!("dysk-batt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        supply(&dir, "AC", &[("type", "Mains")]);
        supply(&dir, "A-mouse", &[("type", "Battery"), ("scope", "Device"), ("capacity", "10")]);
        supply(
            &dir,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "50"),
                ("status", "Discharging"),
                ("energy_now", "25000000"),
                ("energy_full", "45000000"),
                ("energy_full_design", "50000000"),
                ("power_now", "10000000"),
                ("cycle_count", "212"),
            ],
        );
        let b = read_sysfs(&dir).unwrap();
        assert_eq!((b.percent, b.charging, b.health, b.cycles), (50, false, Some(90), Some(212)));
        assert_eq!(b.minutes_left, Some(150));
        assert_eq!(b.watts, Some(10.0));
        assert_eq!(b.details()[1], ("Time left", "2 h 30 min".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn charge_units_work_too() {
        let dir = std::env::temp_dir().join(format!("dysk-batt-c-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        supply(
            &dir,
            "BAT1",
            &[
                ("type", "Battery"),
                ("capacity", "80"),
                ("status", "Charging"),
                ("charge_now", "4000000"),
                ("charge_full", "5000000"),
                ("charge_full_design", "5000000"),
                ("current_now", "-2000000"),
                ("voltage_now", "12000000"),
                ("cycle_count", "0"),
            ],
        );
        let b = read_sysfs(&dir).unwrap();
        assert_eq!((b.state(), b.watts, b.minutes_left, b.cycles), ("Charging", Some(24.0), Some(30), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pc_without_a_battery_has_none() {
        assert_eq!(read_sysfs(Path::new("/nonexistent")), None);
    }

    #[test]
    fn wmi_lines_fill_the_rest() {
        let mut b = Battery { percent: 50, ..Default::default() };
        add_wmi(&mut b, "charge=0\r\ndischarge=15000\r\nremaining=30000\r\nfull=48000\r\ndesign=60000\r\ncycles=\r\n");
        assert_eq!((b.watts, b.health, b.cycles, b.minutes_left), (Some(15.0), Some(80), None, Some(120)));
    }

    #[test]
    fn health_needs_both_numbers() {
        assert_eq!(health(Some(1.0), None), None);
        assert_eq!(health(Some(52.0), Some(50.0)), Some(100));
    }
}
