//! The Windows page: lists the open windows, sends the picked one to a layout, puts all of them in a grid, and keeps
//! layouts. The rules are in `dysklink::tidy`; finding and moving windows is in `winctl.rs`.

use super::{AppWindow, TidyChoice, TidyData, TidyRow};
use crate::winctl;
use dysklink::tidy::{self, Saved, SavedWindow, Win};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::sync::{Arc, Mutex};

struct State {
    windows: Vec<Win>,
    selected: Option<String>,
    saved: Saved,
}

fn choices(items: impl Iterator<Item = (String, String)>) -> ModelRc<TidyChoice> {
    ModelRc::new(VecModel::from(
        items.map(|(id, label)| TidyChoice { id: id.into(), label: label.into() }).collect::<Vec<_>>(),
    ))
}

fn set_layouts(data: &TidyData<'_>) {
    let part = |from: usize| choices(tidy::LAYOUTS.iter().skip(from).take(5).map(|(id, label)| (id.to_string(), label.to_string())));
    data.set_layouts_1(part(0));
    data.set_layouts_2(part(5));
    data.set_layouts_3(part(10));
}

fn show(window: &AppWindow, state: &State, message: &str) {
    let data = window.global::<TidyData>();
    let rows: Vec<TidyRow> = state
        .windows
        .iter()
        .map(|w| TidyRow {
            id: w.id.as_str().into(),
            title: w.title.as_str().into(),
            app: w.app.as_str().into(),
            selected: state.selected.as_deref() == Some(w.id.as_str()),
        })
        .collect();
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    set_layouts(&data);
    data.set_saved(choices(state.saved.layouts.iter().map(|l| (l.name.clone(), format!("{} ({} windows)", l.name, l.windows.len())))));
    data.set_message(message.into());
}

fn reload(window: &AppWindow, state: &mut State, message: &str) {
    let data = window.global::<TidyData>();
    if let Some(why) = winctl::refusal() {
        data.set_problem(why.into());
        state.windows.clear();
    } else {
        data.set_problem(SharedString::new());
        state.windows = winctl::list();
        if state.selected.as_ref().is_some_and(|id| !state.windows.iter().any(|w| &w.id == id)) {
            state.selected = None;
        }
    }
    data.set_summary(format!("{} windows", state.windows.len()).into());
    show(window, state, message);
}

fn with<F: Fn(&AppWindow, &mut State) + 'static>(
    window: &AppWindow,
    state: &Arc<Mutex<State>>,
    f: F,
) -> impl Fn() + 'static {
    let (w, s) = (window.as_weak(), state.clone());
    move || {
        if let Some(w) = w.upgrade() {
            f(&w, &mut s.lock().unwrap());
        }
    }
}

pub fn setup(window: &AppWindow, data_dir: &std::path::Path) {
    let state = Arc::new(Mutex::new(State {
        windows: Vec::new(),
        selected: None,
        saved: Saved::load(data_dir),
    }));
    let data = window.global::<TidyData>();
    {
        let f = with(window, &state, |w, s| reload(w, s, ""));
        data.on_refresh(f);
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_select(move |id| {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            let id = id.to_string();
            s.selected = if s.selected.as_deref() == Some(id.as_str()) { None } else { Some(id) };
            show(&w, &s, "");
        });
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_apply(move |layout| {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            let Some(win) = s.windows.iter().find(|x| Some(&x.id) == s.selected.as_ref()).cloned() else {
                return show(&w, &s, "Pick a window in the list first.");
            };
            let areas = winctl::areas();
            let Some(area) = areas.get(tidy::display_of(win.rect, &areas)).copied() else {
                return show(&w, &s, "Can't tell where the screens are.");
            };
            let Some(to) = tidy::place(&layout, area) else { return };
            let moved = winctl::place(&win, to);
            if moved {
                winctl::raise(&win);
            }
            reload(&w, &mut s, if moved { "Moved." } else { "That window can't be moved." });
        });
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_tidy_all(move || {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            let areas = winctl::areas();
            if areas.is_empty() {
                return show(&w, &s, "Can't tell where the screens are.");
            }
            let mut moved = 0;
            for (index, area) in areas.iter().enumerate() {
                let here: Vec<&Win> = s.windows.iter().filter(|x| tidy::display_of(x.rect, &areas) == index).collect();
                for (win, to) in here.iter().zip(tidy::grid(here.len(), *area)) {
                    moved += usize::from(winctl::place(win, to));
                }
            }
            reload(&w, &mut s, &format!("Put {moved} windows in a grid."));
        });
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_save(move || {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            let name = w.global::<TidyData>().get_name_draft().to_string();
            let areas = winctl::areas();
            let windows: Vec<SavedWindow> =
                s.windows.iter().filter_map(|x| SavedWindow::of(&x.app, x.rect, &areas)).collect();
            if name.trim().is_empty() {
                return show(&w, &s, "Type a name first.");
            }
            let message = if s.saved.add(&name, windows) {
                w.global::<TidyData>().set_name_draft(SharedString::new());
                format!("Saved {}.", name.trim())
            } else {
                "There are no windows to save.".into()
            };
            show(&w, &s, &message);
        });
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_restore(move |name| {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            let Some(layout) = s.saved.get(&name).cloned() else { return };
            let areas = winctl::areas();
            let apps: Vec<String> = s.windows.iter().map(|x| x.app.clone()).collect();
            let mut moved = 0;
            for (saved, found) in layout.windows.iter().zip(tidy::match_windows(&layout.windows, &apps)) {
                if let (Some(i), Some(to)) = (found, saved.rect(&areas)) {
                    moved += usize::from(winctl::place(&s.windows[i], to));
                }
            }
            let missing = layout.windows.len() - moved.min(layout.windows.len());
            let note = if missing > 0 { format!(" {missing} not open.") } else { String::new() };
            reload(&w, &mut s, &format!("Restored {moved} windows.{note}"));
        });
    }
    {
        let (w, s) = (window.as_weak(), state.clone());
        data.on_remove(move |name| {
            let (Some(w), mut s) = (w.upgrade(), s.lock().unwrap()) else { return };
            s.saved.remove(&name);
            show(&w, &s, "");
        });
    }
    // Windows come and go: look again when the page is opened (the sidebar calls refresh) and now, once.
    let mut s = state.lock().unwrap();
    reload(window, &mut s, "");
}

/// For `--snapshot`: the page with windows made up.
pub fn sample(w: &AppWindow) {
    let rows = [
        ("1", "main.rs - dysklink - Visual Studio Code", "code", true),
        ("2", "Inbox (3) - Mozilla Firefox", "firefox", false),
        ("3", "Terminal", "gnome-terminal", false),
    ]
    .map(|(id, title, app, selected)| TidyRow { id: id.into(), title: title.into(), app: app.into(), selected });
    let data = w.global::<TidyData>();
    data.set_problem(SharedString::new());
    data.set_rows(ModelRc::new(VecModel::from(rows.to_vec())));
    set_layouts(&data);
    data.set_saved(choices([("Work".to_string(), "Work (3 windows)".to_string())].into_iter()));
    data.set_message("Moved.".into());
    w.set_tools_open(false);
    w.set_auth_open(false);
    w.set_clip_open(false);
    w.set_launcher_open(false);
    w.set_tidy_open(true);
}
