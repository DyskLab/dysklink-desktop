//! The phone's cards on its Overview: network, storage, and last call; media buttons; and today's screen time.

use super::{current_phone, AppUsageRow, AppWindow, PhoneInfoData, PhoneInfoRow};
use crate::phonepage::size_text;
use base64::Engine as _;
use dysklink::hub::{Hub, PhoneOverview};
use dysklink::phoneinfo;
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::sync::Arc;

/// App icons are small; a larger one is skipped.
const MAX_ICON: usize = 256;

fn icon(base64: &str) -> Option<Image> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(base64.trim()).ok()?;
    let rgba = crate::clipimage::from_png(&bytes)?;
    if rgba.width > MAX_ICON || rgba.height > MAX_ICON {
        return None;
    }
    let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba.bytes, rgba.width as u32, rgba.height as u32);
    Some(Image::from_rgba8(pixels))
}

fn row(label: &str, value: String, fraction: Option<f32>) -> PhoneInfoRow {
    PhoneInfoRow { label: label.into(), value: value.into(), fraction: fraction.unwrap_or(-1.0) }
}

fn fill(window: &AppWindow, phone: &PhoneOverview) {
    let data = window.global::<PhoneInfoData>();
    let mut rows = Vec::new();
    if let Some(info) = &phone.info {
        if let Some(text) = phoneinfo::network_text(info) {
            rows.push(row("Network", text, None));
        }
        if let Some(text) = phoneinfo::mobile_text(info) {
            rows.push(row("Mobile", text, None));
        }
        if let (Some(free), Some(total)) = (info.storage_free_bytes, info.storage_total_bytes) {
            let text = format!("{} free of {}", size_text(free), size_text(total));
            rows.push(row("Storage", text, phoneinfo::storage_used(info)));
        }
        if let Some(version) = info.os_version.clone().filter(|v| !v.is_empty()) {
            rows.push(row("System", version, None));
        }
    }
    let shares = |f: &str| phone.features.iter().any(|x| x == f);
    let call = match &phone.last_call {
        _ if !shares("calls") => "Turned off on the phone".into(),
        None => "None since it connected".into(),
        Some(call) => {
            let who = phone.caller.clone().or_else(|| call.number.clone()).filter(|n| !n.is_empty());
            format!("{}: {}", phoneinfo::call_label(&call.state), who.as_deref().unwrap_or("Unknown number"))
        }
    };
    if phone.connected {
        rows.push(row("Last call", call, None));
    }
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    data.set_media(phone.connected);
    let shared = shares("screentime");
    data.set_screen_time(shared || phone.connected);
    data.set_can_refresh(shared && phone.connected);
    if !shared && phone.connected {
        data.set_total("".into());
        data.set_note("To see it here, turn on Screen time under Sharing in DyskLink on the phone.".into());
        data.set_apps(ModelRc::default());
        return;
    }

    let Some((report, at)) = &phone.usage else {
        data.set_total("".into());
        data.set_note(
            if phone.connected { "Asking the phone…" } else { "Connect the phone to see today's screen time." }.into(),
        );
        data.set_apps(ModelRc::default());
        return;
    };
    data.set_total(phoneinfo::duration(report.total_ms).into());
    let updated = chrono::DateTime::from_timestamp_millis(*at)
        .map(|t| format!("Updated {}", t.with_timezone(&chrono::Local).format("%H:%M")));
    let unlocks = report.unlocks.filter(|u| *u >= 0).map(|u| format!("{u} unlocks"));
    let note = [unlocks, updated].into_iter().flatten().collect::<Vec<_>>().join(", ");
    data.set_note(note.into());
    let longest = report.apps.iter().map(|a| a.ms).max().unwrap_or(0).max(1);
    let apps: Vec<AppUsageRow> = report
        .apps
        .iter()
        .map(|app| {
            let picture = app.icon.as_deref().and_then(icon);
            AppUsageRow {
                name: app.name.as_str().into(),
                time: phoneinfo::duration(app.ms).into(),
                fraction: app.ms as f32 / longest as f32,
                has_icon: picture.is_some(),
                icon: picture.unwrap_or_default(),
            }
        })
        .collect();
    data.set_apps(ModelRc::new(VecModel::from(apps)));
}

/// Fills the cards for the phone shown, and asks it for screen time while its Overview is open.
pub fn show(window: &AppWindow, hub: &Hub) {
    let Some(id) = current_phone(window) else {
        window.global::<PhoneInfoData>().set_present(false);
        return;
    };
    if window.get_tab() == 0 {
        hub.request_screen_time(&id, false);
    }
    fill(window, &hub.phone_overview(&id));
    window.global::<PhoneInfoData>().set_present(true);
}

pub fn setup(window: &AppWindow, hub: &Arc<Hub>) {
    let data = window.global::<PhoneInfoData>();
    let (w, h) = (window.as_weak(), Arc::downgrade(hub));
    data.on_media_pressed(move |action| {
        if let (Some(w), Some(hub)) = (w.upgrade(), h.upgrade()) {
            if let Some(id) = current_phone(&w) {
                hub.phone_media(&id, &action);
            }
        }
    });
    let (w, h) = (window.as_weak(), Arc::downgrade(hub));
    data.on_refresh(move || {
        if let (Some(w), Some(hub)) = (w.upgrade(), h.upgrade()) {
            if let Some(id) = current_phone(&w) {
                hub.request_screen_time(&id, true);
            }
        }
    });
}

pub fn sample(window: &AppWindow) {
    use dysklink::proto::{CallEvent, DeviceInfo, UsageApp, UsageReport};
    let app = |name: &str, minutes: i64| UsageApp { pkg: name.into(), name: name.into(), ms: minutes * 60_000, icon: None };
    fill(
        window,
        &PhoneOverview {
            connected: true,
            features: vec!["calls".into(), "screentime".into()],
            info: Some(DeviceInfo {
                network: Some("Home Wi-Fi".into()),
                wifi_level: Some(4),
                carrier: Some("Telkomsel".into()),
                cell_type: Some("5G".into()),
                signal_level: Some(3),
                storage_free_bytes: Some(41_000_000_000),
                storage_total_bytes: Some(128_000_000_000),
                os_version: Some("Android 16".into()),
                ..Default::default()
            }),
            last_call: Some(CallEvent { state: "missed".into(), number: Some("+62 812 0000 1234".into()), time: 0 }),
            caller: Some("Rina".into()),
            usage: Some((
                UsageReport {
                    since: 0,
                    total_ms: 194 * 60_000,
                    apps: vec![app("WhatsApp", 72), app("YouTube", 48), app("Chrome", 31)],
                    unlocks: Some(46),
                },
                1_767_000_000_000,
            )),
        },
    );
    window.global::<PhoneInfoData>().set_present(true);
}
