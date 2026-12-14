//! The Clipboard page: what was copied on this PC, searchable, with pin, copy back, delete, and clear. The rules are in
//! `dysklink::cliphistory`; this shows them.

use super::{AppWindow, ClipData, ClipRow, Ui};
use dysklink::cliphistory::{self as history, History};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::{Arc, Mutex};

/// The longest preview, in characters; the rest is cut.
const PREVIEW: usize = 200;
/// The most rows drawn at once.
const SHOWN: usize = 300;

/// "Just now", "5 min ago", "3 h ago", "2 days ago".
fn ago(then_ms: u64, now_ms: u64) -> String {
    let seconds = now_ms.saturating_sub(then_ms) / 1000;
    match seconds {
        0..=44 => "Just now".into(),
        45..=3599 => format!("{} min ago", (seconds / 60).max(1)),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => {
            let days = seconds / 86_400;
            format!("{days} {} ago", if days == 1 { "day" } else { "days" })
        }
    }
}

fn preview(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > PREVIEW {
        let cut: String = flat.chars().take(PREVIEW).collect();
        format!("{cut}...")
    } else {
        flat
    }
}

pub fn load(data_dir: &std::path::Path, settings: &dysklink::settings::Settings) -> Mutex<History> {
    let max = settings
        .string("clipHistoryMax")
        .and_then(|v| v.parse().ok())
        .filter(|m| history::CHOICES.contains(m))
        .unwrap_or(history::DEFAULT_MAX);
    Mutex::new(History::load(data_dir.join("clipboard-history.json"), max))
}

/// The line a copy has in the tray's menu.
pub(super) fn short(text: &str) -> String {
    let line = preview(text);
    if line.chars().count() > 40 {
        format!("{}…", line.chars().take(40).collect::<String>())
    } else {
        line
    }
}

/// Shows the history in the window, filtered by what's typed in the search field.
pub fn show(window: &AppWindow, ui: &Ui) {
    let data = window.global::<ClipData>();
    let query = data.get_query().to_string();
    let history = ui.history.lock().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let found = history.search(&query);
    let total = history.entries().len();
    let rows: Vec<ClipRow> = found
        .iter()
        .take(SHOWN)
        .map(|e| ClipRow {
            id: e.id.to_string().into(),
            preview: preview(&e.text).into(),
            when: ago(e.at, now).into(),
            pinned: e.pinned,
        })
        .collect();
    let line = if query.trim().is_empty() {
        format!("{total} saved")
    } else {
        format!("{} of {total} match", found.len())
    };
    let summary = match total {
        0 => "Copy history".to_string(),
        n => format!("{n} copied"),
    };
    drop(history);
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    data.set_count_text(line.into());
    data.set_summary(summary.into());
}

/// A new copy, from the clipboard watcher's thread.
pub fn record(ui: &Arc<Ui>, text: &str) {
    if !ui.history.lock().unwrap().add(text) {
        return;
    }
    let ui = ui.clone();
    let _ = ui.window.clone().upgrade_in_event_loop(move |w| show(&w, &ui));
}

pub fn setup(window: &AppWindow, ui: &Arc<Ui>) {
    let data = window.global::<ClipData>();
    data.set_on(ui.settings.bool("clipHistory", true));
    show(window, ui);

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_changed(move || {
        if let Some(w) = w.upgrade() {
            show(&w, &u);
        }
    });

    let u = ui.clone();
    data.on_toggled(move |on| u.settings.set_bool("clipHistory", on));

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_copy(move |id| {
        let Some(w) = w.upgrade() else { return };
        let text = id.parse::<u64>().ok().and_then(|id| u.history.lock().unwrap().text(id).map(str::to_string));
        let said = match text {
            Some(text) if u.set_clipboard(&text) => "Copied.",
            Some(_) => "Couldn't reach the clipboard.",
            None => "That entry is gone.",
        };
        w.global::<ClipData>().set_message(said.into());
    });

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_pin(move |id| {
        let Some(w) = w.upgrade() else { return };
        if let Ok(id) = id.parse::<u64>() {
            u.history.lock().unwrap().toggle_pin(id);
        }
        show(&w, &u);
    });

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_remove(move |id| {
        let Some(w) = w.upgrade() else { return };
        if let Ok(id) = id.parse::<u64>() {
            u.history.lock().unwrap().remove(id);
        }
        w.global::<ClipData>().set_message("".into());
        show(&w, &u);
    });

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_clear(move |keep_pinned| {
        let Some(w) = w.upgrade() else { return };
        u.history.lock().unwrap().clear(keep_pinned);
        w.global::<ClipData>().set_message("Cleared.".into());
        show(&w, &u);
    });

    let (u, w) = (ui.clone(), window.as_weak());
    data.on_clean_passwords(move || {
        let Some(w) = w.upgrade() else { return };
        let removed = u.history.lock().unwrap().remove_password_like();
        let said = match removed {
            0 => "Nothing saved looks like a password.".to_string(),
            n => format!("Removed {n} that look like passwords."),
        };
        w.global::<ClipData>().set_message(said.into());
        show(&w, &u);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_told_in_the_nearest_unit() {
        let now = 10_000_000_000;
        assert_eq!(ago(now - 5_000, now), "Just now");
        assert_eq!(ago(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3 h ago");
        assert_eq!(ago(now - 86_400_000, now), "1 day ago");
        assert_eq!(ago(now - 3 * 86_400_000, now), "3 days ago");
    }

    #[test]
    fn previews_are_one_line_and_cut() {
        assert_eq!(preview("a\n  b\tc"), "a b c");
        let long = "x".repeat(500);
        assert_eq!(preview(&long).chars().count(), PREVIEW + 3);
    }
}
