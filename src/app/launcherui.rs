//! The Launcher page: one search box for apps, DyskLink pages, sums, units, emoji, the web, and what was copied. The
//! rules are in `dysklink::launcher`; this shows the results and runs the one chosen.

use super::{AppWindow, LauncherData, LauncherRow, Ui};
use dysklink::launcher::{self as launcher, Action, App, Item, Run};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::{Arc, Mutex};

/// The apps, found once on a thread of their own; empty until then.
#[derive(Default)]
struct State {
    apps: Vec<App>,
    shown: Vec<Item>,
}

fn run_app(run: &Run) {
    match run {
        Run::Open(path) => dysklink::platform::open(path),
        Run::Exec(args) => {
            let Some((program, rest)) = args.split_first() else { return };
            if let Err(error) = std::process::Command::new(program).args(rest).spawn() {
                log::warn!("Can't start {program}: {error}");
            }
        }
    }
}

pub fn setup(window: &AppWindow, ui: &Arc<Ui>) {
    let state = Arc::new(Mutex::new(State::default()));
    {
        let state = state.clone();
        let _ = std::thread::Builder::new().name("dysk-apps".into()).spawn(move || {
            let apps = launcher::find_apps();
            log::info!("LAUNCHER_APPS {}", apps.len());
            state.lock().unwrap().apps = apps;
        });
    }
    let data = window.global::<LauncherData>();

    let (u, w, s) = (ui.clone(), window.as_weak(), state.clone());
    data.on_changed(move || {
        let Some(w) = w.upgrade() else { return };
        let data = w.global::<LauncherData>();
        let history: Vec<(u64, String)> =
            u.history.lock().unwrap().entries().iter().map(|e| (e.id, e.text.clone())).collect();
        let mut state = s.lock().unwrap();
        let items = launcher::search(&data.get_query(), &state.apps, &history);
        let rows: Vec<LauncherRow> = items
            .iter()
            .map(|i| LauncherRow { kind: i.kind.into(), title: i.title.as_str().into(), subtitle: i.subtitle.as_str().into() })
            .collect();
        state.shown = items;
        drop(state);
        data.set_rows(ModelRc::new(VecModel::from(rows)));
        data.set_selection(0);
    });

    let (u, w, s) = (ui.clone(), window.as_weak(), state);
    data.on_run(move |index| {
        let Some(w) = w.upgrade() else { return };
        let Some(item) = usize::try_from(index).ok().and_then(|i| s.lock().unwrap().shown.get(i).cloned()) else {
            return;
        };
        match item.action {
            Action::Copy(text) => {
                u.set_clipboard(&text);
            }
            Action::Url(url) => dysklink::platform::open(std::path::Path::new(&url)),
            Action::Launch(run) => run_app(&run),
            Action::Page(page) => {
                w.set_launcher_open(false);
                w.set_tidy_open(false);
                w.set_care_open(page == "care");
                if page == "care" {
                    w.global::<super::CareData>().invoke_changed();
                }
                w.set_tools_open(page == "tools" || page == "lock-keyboard");
                w.set_auth_open(page == "authenticator");
                w.set_clip_open(page == "clipboard");
                if page == "lock-keyboard" {
                    w.global::<super::KeyLockData>().invoke_lock();
                }
                if page == "clipboard" {
                    w.global::<super::ClipData>().invoke_changed();
                }
            }
            Action::History(id) => {
                let text = u.history.lock().unwrap().text(id).map(str::to_string);
                if let Some(text) = text {
                    u.set_clipboard(&text);
                }
            }
        }
        let data = w.global::<LauncherData>();
        if matches!(item.kind, "Answer" | "Emoji" | "Clipboard") {
            data.set_query("".into());
            data.invoke_changed();
        }
    });
}
