//! What the Overview says about a phone: its network, storage, last call, and screen time, as text.

use crate::proto::{DeviceInfo, UsageReport};

/// The most apps of a screen time report kept and shown.
pub const MAX_APPS: usize = 12;
/// The media buttons a phone answers to.
pub const MEDIA_ACTIONS: [&str; 3] = ["previous", "play_pause", "next"];

fn joined(parts: Vec<String>) -> Option<String> {
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub fn network_text(info: &DeviceInfo) -> Option<String> {
    let network = info.network.clone().filter(|n| !n.is_empty())?;
    let signal = info.wifi_level.map(|l| format!("signal {l}/4"));
    joined([Some(network), signal].into_iter().flatten().collect())
}

pub fn mobile_text(info: &DeviceInfo) -> Option<String> {
    let parts = [
        info.carrier.clone(),
        info.cell_type.clone(),
        info.signal_level.map(|l| format!("signal {l}/4")),
    ];
    joined(parts.into_iter().flatten().filter(|p| !p.is_empty()).collect())
}

/// Storage in use as a fraction, when the phone says how much it has.
pub fn storage_used(info: &DeviceInfo) -> Option<f32> {
    let (free, total) = (info.storage_free_bytes?, info.storage_total_bytes?);
    (total > 0).then(|| (1.0 - free.max(0) as f64 / total as f64).clamp(0.0, 1.0) as f32)
}

pub fn call_label(state: &str) -> &'static str {
    match state {
        "ringing" => "Ringing",
        "answered" => "Answered",
        "outgoing" => "Outgoing",
        "missed" => "Missed",
        _ => "Call ended",
    }
}

/// "2 h 5 min", "12 min", or "Under a minute".
pub fn duration(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "Under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A report as kept: no negative times, and only the first [MAX_APPS].
pub fn tidy(mut report: UsageReport) -> UsageReport {
    report.total_ms = report.total_ms.max(0);
    report.apps.truncate(MAX_APPS);
    for app in &mut report.apps {
        app.ms = app.ms.max(0);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::UsageApp;

    #[test]
    fn network_and_mobile_leave_out_what_is_unknown() {
        let mut info = DeviceInfo::default();
        assert_eq!((network_text(&info), mobile_text(&info), storage_used(&info)), (None, None, None));
        info.network = Some("Home".into());
        assert_eq!(network_text(&info).as_deref(), Some("Home"));
        info.wifi_level = Some(3);
        assert_eq!(network_text(&info).as_deref(), Some("Home, signal 3/4"));
        info.carrier = Some("Telco".into());
        info.signal_level = Some(2);
        assert_eq!(mobile_text(&info).as_deref(), Some("Telco, signal 2/4"));
        info.storage_free_bytes = Some(25);
        info.storage_total_bytes = Some(100);
        assert_eq!(storage_used(&info), Some(0.75));
    }

    #[test]
    fn durations_and_reports() {
        assert_eq!(duration(59_000), "Under a minute");
        assert_eq!(duration(12 * 60_000), "12 min");
        assert_eq!(duration(125 * 60_000), "2 h 5 min");
        let app = |ms| UsageApp { pkg: "a".into(), name: "A".into(), ms, icon: None };
        let kept = tidy(UsageReport { since: 0, total_ms: -1, apps: (0..20).map(|_| app(-5)).collect(), unlocks: None });
        assert_eq!((kept.total_ms, kept.apps.len(), kept.apps[0].ms), (0, MAX_APPS, 0));
    }
}
