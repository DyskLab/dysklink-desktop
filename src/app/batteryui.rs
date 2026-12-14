//! This PC's battery on the Tools page, read every half minute on a thread of its own.

use super::{AppWindow, BatteryData, BatteryRow};
use dysklink::pcbattery::{self, Battery};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::time::Duration;

fn show(window: &AppWindow, battery: Option<&Battery>) {
    let data = window.global::<BatteryData>();
    let Some(b) = battery else {
        data.set_present(false);
        return;
    };
    data.set_charge(format!("{}%", b.percent).into());
    data.set_state(b.state().into());
    data.set_fraction(b.percent as f32 / 100.0);
    data.set_low(b.percent <= 20 && !b.charging && !b.plugged);
    let rows: Vec<BatteryRow> = b
        .details()
        .into_iter()
        .map(|(label, value)| BatteryRow { label: label.into(), value: value.into() })
        .collect();
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    data.set_present(true);
}

pub fn setup(window: &AppWindow) {
    let weak = window.as_weak();
    let _ = std::thread::Builder::new().name("dysk-battery".into()).spawn(move || loop {
        let battery = pcbattery::read();
        // A PC without a battery won't grow one: stop looking.
        let none = battery.is_none();
        let w = weak.clone();
        if slint::invoke_from_event_loop(move || {
            if let Some(window) = w.upgrade() {
                show(&window, battery.as_ref());
            }
        })
        .is_err()
            || none
        {
            return;
        }
        std::thread::sleep(Duration::from_secs(30));
    });
}

/// For `--snapshot`.
pub fn sample(window: &AppWindow) {
    show(
        window,
        Some(&Battery {
            percent: 64,
            watts: Some(11.4),
            health: Some(91),
            cycles: Some(212),
            minutes_left: Some(195),
            ..Default::default()
        }),
    );
}
