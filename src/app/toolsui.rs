//! The Tools page (`pc-notch`): Pomodoro, water, Todo, and the note kept on this PC. The page and phones change the
//! same [Notch]; every change goes to the phones. A one-second timer moves the Pomodoro on, gives water reminders, and
//! shows the countdown on the page.

use super::{notify, AppWindow, StepRow, TodoRow, ToolsData, WaterDay};
use chrono::{Local, TimeZone};
use dysklink::hub::Hub;
use dysklink::notch::{self, Notch, PomodoroPhase};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// Wires the page to the hub's tools and starts the timer.
pub fn setup(window: &AppWindow, hub: &Arc<Hub>) {
    let data = window.global::<ToolsData>();

    // Runs a change made here; when anything changed, phones get the new state and the page shows it.
    let change = {
        let (h, w) = (Arc::downgrade(hub), window.as_weak());
        move |f: &dyn Fn(&Notch) -> bool| {
            let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
                return false;
            };
            let changed = f(&hub.notch);
            if changed {
                hub.notch_changed();
                show(&w, &hub.notch);
            }
            changed
        }
    };

    let c = change.clone();
    data.on_action(move |action| {
        c(&|n: &Notch| match action.as_str() {
            "focus.toggle" => n.toggle_pomodoro(),
            "focus.skip" => n.skip_pomodoro(),
            "focus.reset" => n.reset_pomodoro(),
            "water.drink" => n.drink(),
            "water.undo" => n.undo_drink(),
            "todo.clear-done" => n.clear_done(),
            _ => false,
        });
    });
    let c = change.clone();
    data.on_step(move |field, up| {
        c(&|n: &Notch| step(n, &field, up));
    });
    let c = change.clone();
    data.on_reminds_toggled(move |on| {
        c(&|n: &Notch| {
            let mut settings = n.tools().water.settings;
            settings.reminds = on;
            n.set_water(settings)
        });
    });
    let (c, w) = (change.clone(), window.as_weak());
    data.on_todo_add(move || {
        let Some(w) = w.upgrade() else { return };
        let data = w.global::<ToolsData>();
        let text = data.get_todo_draft().to_string();
        if text.trim().is_empty() {
            return;
        }
        if c(&|n: &Notch| n.add_todo(&text)) {
            data.set_todo_draft("".into());
        }
    });
    let c = change.clone();
    data.on_todo_toggle(move |id| {
        c(&|n: &Notch| n.toggle_todo(&id));
    });
    let c = change.clone();
    data.on_todo_delete(move |id| {
        c(&|n: &Notch| n.delete_todo(&id));
    });
    let c = change.clone();
    data.on_todo_rename(move |id, text| {
        c(&|n: &Notch| n.rename_todo(&id, &text));
    });
    let (c, w) = (change, window.as_weak());
    data.on_note_save(move || {
        let Some(w) = w.upgrade() else { return };
        let text = w.global::<ToolsData>().get_note_draft().to_string();
        c(&|n: &Notch| n.set_note(&text));
    });

    show(window, &hub.notch);
    start_timer(Arc::downgrade(hub), window.as_weak());
}

fn start_timer(hub: Weak<Hub>, window: slint::Weak<AppWindow>) {
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            let Some(hub) = hub.upgrade() else { return };
            let notch = &hub.notch;
            let tick = notch.tick();
            if tick.changed {
                hub.notch_changed();
            }
            if let Some(finished) = tick.finished {
                let settings = notch.tools().pomodoro.settings;
                let (title, body) = notch::finished_text(finished, tick.next.as_ref(), &settings);
                notify(&title, &body);
            }
            if tick.remind_water {
                let water = notch.tools().water;
                let today = water.total(notch.now(), notch.calendar());
                notify(
                    "Time to drink water",
                    &format!("{today} of {} ml today.", water.settings.goal_ml),
                );
            }
            if let Some(w) = window.upgrade() {
                if w.window().is_visible() {
                    show(&w, notch);
                }
            }
        },
    );
    std::mem::forget(timer);
}

/// Copies the tools into the page.
pub fn show(window: &AppWindow, notch: &Notch) {
    let data = window.global::<ToolsData>();
    let now = notch.now();
    let cal = notch.calendar();
    let tools = notch.tools();

    let settings = &tools.pomodoro.settings;
    let state = &tools.pomodoro.state;
    data.set_focus_title(state.title(settings).into());
    data.set_focus_clock(notch::clock(state.remaining(now, settings)).into());
    data.set_focus_progress(state.progress(now, settings));
    data.set_focus_break(state.phase != PomodoroPhase::Focus);
    data.set_focus_running(state.is_running());
    data.set_focus_started(state.is_started());
    data.set_focus_rounds(settings.sessions);
    data.set_focus_done_rounds(state.session - 1 + i32::from(state.phase != PomodoroPhase::Focus));
    let minutes = |m: i32| format!("{m} min");
    sync(
        data.get_focus_steps(),
        vec![
            step_row(
                "focus",
                "Focus",
                &notch::FOCUS_CHOICES,
                settings.focus_minutes,
                minutes,
            ),
            step_row(
                "short",
                "Short break",
                &notch::SHORT_CHOICES,
                settings.short_break_minutes,
                minutes,
            ),
            step_row(
                "long",
                "Long break",
                &notch::LONG_CHOICES,
                settings.long_break_minutes,
                minutes,
            ),
            step_row(
                "rounds",
                "Rounds",
                &notch::SESSION_CHOICES,
                settings.sessions,
                |n| n.to_string(),
            ),
        ],
        |m| data.set_focus_steps(m),
    );

    let water = &tools.water;
    let ws = &water.settings;
    let total = water.total(now, cal);
    data.set_water_total(notch::amount(total).into());
    data.set_water_goal(notch::amount(ws.goal_ml).into());
    data.set_water_fraction(water.fraction(now, cal));
    let week = water.week(now, cal);
    let top = week
        .iter()
        .map(|d| d.1)
        .max()
        .unwrap_or(0)
        .max(ws.goal_ml)
        .max(1);
    let days = week
        .iter()
        .enumerate()
        .map(|(i, (label, ml))| WaterDay {
            label: if i == week.len() - 1 { "Today" } else { label }.into(),
            fraction: *ml as f32 / top as f32,
            met: *ml >= ws.goal_ml,
            today: i == week.len() - 1,
        })
        .collect();
    sync(data.get_water_week(), days, |m| data.set_water_week(m));
    data.set_water_glass(ws.glass_ml);
    data.set_water_reminds(ws.reminds);
    data.set_water_every(ws.remind_every_minutes);
    data.set_water_can_undo(total > 0);
    let hour = |h: i32| format!("{h:02}:00");
    let from: Vec<i32> = (0..ws.to_hour).collect();
    let until: Vec<i32> = (ws.from_hour + 1..=24).collect();
    sync(
        data.get_water_steps(),
        vec![
            step_row(
                "goal",
                "Daily goal",
                &notch::GOAL_CHOICES,
                ws.goal_ml,
                notch::amount,
            ),
            step_row("glass", "Glass", &notch::GLASS_CHOICES, ws.glass_ml, |ml| {
                format!("{ml} ml")
            }),
            step_row(
                "every",
                "Remind every",
                &notch::INTERVAL_CHOICES,
                ws.remind_every_minutes,
                minutes,
            ),
            step_row("from", "From", &from, ws.from_hour, hour),
            step_row("until", "Until", &until, ws.to_hour, hour),
        ],
        |m| data.set_water_steps(m),
    );

    let rows = tools
        .todos
        .visible(now, cal)
        .into_iter()
        .map(|t| TodoRow {
            done: t.is_done(),
            id: t.id.into(),
            title: t.title.into(),
        })
        .collect();
    sync(data.get_todos(), rows, |m| data.set_todos(m));
    let done = tools.todos.done_today(now, cal);
    data.set_todos_done(done as i32);
    data.set_todos_full(tools.todos.items.len() >= notch::MAX_TODOS);

    // A note changed on a phone replaces what's in the box, unless something new is being typed there.
    let saved = tools.note.clone().unwrap_or_default();
    if data.get_note_draft() == data.get_note_saved() {
        data.set_note_draft(saved.clone().into());
    }
    data.set_note_saved(saved.into());
    data.set_note_time(
        tools
            .note_time
            .map(|t| saved_at(t, now))
            .unwrap_or_default()
            .into(),
    );

    let open = tools.todos.items.iter().filter(|t| !t.is_done()).count();
    let summary = notch.tray_text().unwrap_or_else(|| match (open, done) {
        (0, 0) => "Focus, water, and tasks".into(),
        (0, _) => "All done today".into(),
        (1, _) => "1 task left".into(),
        (n, _) => format!("{n} tasks left"),
    });
    data.set_summary(summary.into());
}

/// "Saved 14:05" today, else "Saved 8 Dec, 14:05".
fn saved_at(ms: i64, now: i64) -> String {
    let (Some(at), Some(today)) = (
        Local.timestamp_millis_opt(ms).single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return String::new();
    };
    if at.date_naive() == today.date_naive() {
        format!("Saved {}", at.format("%H:%M"))
    } else {
        format!("Saved {}", at.format("%-d %b, %H:%M"))
    }
}

fn step_row(
    field: &str,
    title: &str,
    choices: &[i32],
    value: i32,
    label: impl Fn(i32) -> String,
) -> StepRow {
    let index = choices.iter().position(|c| *c == value);
    StepRow {
        field: field.into(),
        title: title.into(),
        value: label(value).into(),
        can_down: index.is_some_and(|i| i > 0),
        can_up: index.is_some_and(|i| i + 1 < choices.len()),
    }
}

/// The choice next to [value], up or down, staying on the list.
fn next(choices: &[i32], value: i32, up: bool) -> i32 {
    let Some(index) = choices.iter().position(|c| *c == value) else {
        return value;
    };
    let index = if up {
        (index + 1).min(choices.len() - 1)
    } else {
        index.saturating_sub(1)
    };
    choices[index]
}

fn step(n: &Notch, field: &str, up: bool) -> bool {
    let tools = n.tools();
    let mut water = tools.water.settings;
    let mut focus = tools.pomodoro.settings;
    match field {
        "goal" => water.goal_ml = next(&notch::GOAL_CHOICES, water.goal_ml, up),
        "glass" => water.glass_ml = next(&notch::GLASS_CHOICES, water.glass_ml, up),
        "every" => {
            water.remind_every_minutes =
                next(&notch::INTERVAL_CHOICES, water.remind_every_minutes, up)
        }
        "from" => {
            let hours: Vec<i32> = (0..water.to_hour).collect();
            water.from_hour = next(&hours, water.from_hour, up);
        }
        "until" => {
            let hours: Vec<i32> = (water.from_hour + 1..=24).collect();
            water.to_hour = next(&hours, water.to_hour, up);
        }
        "focus" => focus.focus_minutes = next(&notch::FOCUS_CHOICES, focus.focus_minutes, up),
        "short" => {
            focus.short_break_minutes = next(&notch::SHORT_CHOICES, focus.short_break_minutes, up)
        }
        "long" => {
            focus.long_break_minutes = next(&notch::LONG_CHOICES, focus.long_break_minutes, up)
        }
        "rounds" => focus.sessions = next(&notch::SESSION_CHOICES, focus.sessions, up),
        _ => return false,
    }
    n.set_water(water) | n.set_pomodoro(focus)
}

/// Puts [rows] in the page's model in place, so rows that didn't change keep their state (a task being renamed, a
/// field with focus). A model that isn't a VecModel yet is replaced.
fn sync<T: Clone + PartialEq + 'static>(
    model: ModelRc<T>,
    rows: Vec<T>,
    set: impl FnOnce(ModelRc<T>),
) {
    let Some(vec) = model.as_any().downcast_ref::<VecModel<T>>() else {
        set(ModelRc::new(VecModel::from(rows)));
        return;
    };
    for (i, row) in rows.iter().enumerate() {
        if i >= vec.row_count() {
            vec.push(row.clone());
        } else if vec.row_data(i).as_ref() != Some(row) {
            vec.set_row_data(i, row.clone());
        }
    }
    while vec.row_count() > rows.len() {
        vec.remove(vec.row_count() - 1);
    }
}
