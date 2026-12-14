//! One mouse and keyboard with a Mac, in the window (see `dysklink::shared`): "Let paired computers use their mouse
//! and keyboard here" with Command as Ctrl, "Use this PC's mouse and keyboard on a Mac" with the Mac and its side, the
//! banners while either is in use, and the hints for what this PC lacks.

use super::{capitalized, hint_row, notify, phone_name, AppWindow, Hint, Ui};
use dysklink::hints::{self, HintData, SharedHost};
use dysklink::hub::{Hub, PhoneView};
use dysklink::input::os::{capture_backend, OnRemote, PcInput, Remote};
use dysklink::input::Route;
use dysklink::proto::{msg, Envelope, RemoteEvent};
use dysklink::shared::source::{SourceHandle, SourceSettings, SourceTarget};
use dysklink::shared::{limits, source_status, ChosenMac, Edge};
use slint::{ModelRc, SharedString, VecModel};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// The 1.x settings keys, so a PC updated from 1.x keeps its choices.
const TARGET: &str = "remoteInput";
const COMMAND_AS_CTRL: &str = "remoteCommandAsCtrl";
const SOURCE: &str = "remoteSource";
const SOURCE_MAC: &str = "remoteSourceMac";
const SOURCE_EDGE: &str = "remoteSourceEdge";
const CTRL_AS_COMMAND: &str = "remoteCtrlAsCommand";

#[derive(Default)]
pub(super) struct Shared {
    /// The Mac whose mouse and keyboard are on this PC now.
    used_by: Mutex<Option<String>>,
    /// Watches this PC's own input for a Mac; none where it can't (Wayland).
    source: OnceLock<SourceHandle>,
    /// Why there's no [source].
    source_error: OnceLock<String>,
    hints: Mutex<Vec<HintData>>,
}

/// What the window shows, made off the window's thread.
pub(super) struct View {
    used_by: String,
    source_using: String,
    supported: bool,
    macs: Vec<SharedString>,
    mac_index: i32,
    edge_index: i32,
    status: String,
    ready: bool,
    hints: Vec<Hint>,
}

fn win_key() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else {
        "Super"
    }
}

fn macs(hub: &Hub) -> Vec<PhoneView> {
    hub.phones()
        .into_iter()
        .filter(|p| p.paired && p.platform == "macos")
        .collect()
}

fn edge(ui: &Ui) -> Edge {
    ui.settings
        .string(SOURCE_EDGE)
        .and_then(|e| Edge::of(&e))
        .unwrap_or(Edge::Right)
}

fn used_by(ui: &Ui) -> Option<String> {
    ui.shared.used_by.lock().unwrap().clone()
}

fn input(ui: &Ui) -> Option<&PcInput> {
    ui.input.get()
}

/// What [Target](dysklink::shared::Target) on the input thread sends, and the Mac in control after each step.
pub(super) fn on_remote(ui: Weak<Ui>) -> OnRemote {
    Box::new(move |out, controller| {
        let Some(ui) = ui.upgrade() else {
            return;
        };
        if let Some(hub) = ui.hub() {
            for (peer, envelope) in &out {
                hub.send_remote(peer, envelope);
            }
        }
        let changed = {
            let mut current = ui.shared.used_by.lock().unwrap();
            let changed = *current != controller;
            *current = controller.clone();
            changed
        };
        if changed {
            if let (Some(id), Some(hub)) = (&controller, ui.hub()) {
                notify(
                    &format!("{} is using this PC", capitalized(&phone_name(&hub, id))),
                    "Its mouse and keyboard work here. Turn this off in DyskLink, Settings.",
                );
            }
            ui.refresh();
        }
    })
}

/// Starts watching this PC's own input for a Mac, where it can be.
pub(super) fn start(ui: &Arc<Ui>, hub: &Arc<Hub>) {
    match capture_backend() {
        Ok(backend) => {
            hub.set_source_cap(true);
            let (h, u) = (Arc::downgrade(hub), Arc::downgrade(ui));
            let handle = SourceHandle::start(
                backend,
                Box::new(move |id: &str, envelope: Envelope| {
                    h.upgrade()
                        .is_some_and(|hub| hub.send_remote(id, &envelope))
                }),
                Box::new(move |_| {
                    if let Some(u) = u.upgrade() {
                        u.refresh();
                    }
                }),
            );
            let _ = ui.shared.source.set(handle);
        }
        Err(error) => {
            log::info!("REMOTE_SOURCE unavailable: {error}");
            let _ = ui.shared.source_error.set(error);
        }
    }
    sync(ui);
}

/// On quit: a Mac using this PC is told, and this PC's pointer comes home with everything let go.
pub(super) fn stop(ui: &Ui) {
    if let Some(input) = input(ui) {
        input.remote(Remote::Release { notify: true });
    }
    if let Some(source) = ui.shared.source.get() {
        source.shutdown();
    }
}

/// Passes the settings and the Macs' state on to the hub and the source, and works out the hints. Called with every
/// refresh, so the window getting focus checks again.
pub(super) fn sync(ui: &Arc<Ui>) {
    let Some(hub) = ui.hub() else {
        return;
    };
    let wayland = hints::wayland_session();
    let route = input(ui).map(PcInput::route);
    let target_on = ui.settings.bool(TARGET, false);
    let can_post = !wayland && matches!(route, Some(Route::Ready));
    hub.set_remote(target_on && can_post);
    if !(target_on && can_post) && used_by(ui).is_some() {
        if let Some(input) = input(ui) {
            input.remote(Remote::Release { notify: true });
        }
    }

    let source_on = ui.settings.bool(SOURCE, false);
    if let Some(source) = ui.shared.source.get() {
        // Never while a Mac is using this PC: a PC refuses `remote.enter` while its own pointer is on a Mac, and
        // the other way round.
        let target = if source_on && hub.computers_enabled() && used_by(ui).is_none() {
            ui.settings.string(SOURCE_MAC).and_then(|id| {
                macs(&hub)
                    .into_iter()
                    .find(|m| {
                        m.id == id
                            && m.connected
                            && m.info.as_ref().and_then(|i| i.remote_control) == Some(true)
                    })
                    .map(|m| SourceTarget {
                        peer: m.id,
                        edge: edge(ui),
                    })
            })
        } else {
            None
        };
        source.set(SourceSettings {
            target,
            ctrl_as_command: ui.settings.bool(CTRL_AS_COMMAND, true),
        });
    }

    let target_error = match &route {
        Some(Route::None(reason)) if target_on && !wayland => Some(reason.clone()),
        _ => None,
    };
    let found = if hub.computers_enabled() {
        hints::shared_input(&SharedHost {
            wayland,
            target_on,
            target_error,
            source_on,
            source_error: ui
                .shared
                .source_error
                .get()
                .filter(|e| *e != "Wayland")
                .cloned(),
        })
    } else {
        Vec::new()
    };
    *ui.shared.hints.lock().unwrap() = found;
}

pub(super) fn view(ui: &Arc<Ui>, hub: &Hub) -> View {
    let macs = macs(hub);
    let chosen_id = ui.settings.string(SOURCE_MAC);
    let mac_index = chosen_id
        .as_deref()
        .and_then(|id| macs.iter().position(|m| m.id == id))
        .map_or(-1, |i| i as i32);
    let chosen = usize::try_from(mac_index).ok().and_then(|i| macs.get(i));
    let edge = edge(ui);
    let (status, ready) = source_status(
        chosen.map(|m| ChosenMac {
            name: &m.name,
            connected: m.connected,
            allows: m.info.as_ref().and_then(|i| i.remote_control) == Some(true),
        }),
        !macs.is_empty(),
        edge,
        win_key(),
    );
    let source_using = ui
        .shared
        .source
        .get()
        .and_then(SourceHandle::crossed_to)
        .map(|id| phone_name(hub, &id))
        .unwrap_or_default();
    View {
        used_by: used_by(ui)
            .map(|id| phone_name(hub, &id))
            .unwrap_or_default(),
        source_using,
        supported: ui.shared.source.get().is_some(),
        macs: macs.iter().map(|m| m.name.as_str().into()).collect(),
        mac_index,
        edge_index: Edge::ALL.iter().position(|e| *e == edge).unwrap_or(1) as i32,
        status,
        ready,
        hints: ui
            .shared
            .hints
            .lock()
            .unwrap()
            .iter()
            .map(hint_row)
            .collect(),
    }
}

pub(super) fn show(w: &AppWindow, view: View) {
    w.set_remote_used_by(view.used_by.into());
    w.set_source_using(view.source_using.into());
    w.set_source_supported(view.supported);
    w.set_source_macs(ModelRc::new(VecModel::from(view.macs)));
    w.set_source_mac_index(view.mac_index);
    w.set_source_edge_index(view.edge_index);
    w.set_source_status(view.status.into());
    w.set_source_ready(view.ready);
    w.set_shared_hints(ModelRc::new(VecModel::from(view.hints)));
}

/// The switches as saved, and what they do.
pub(super) fn setup(w: &AppWindow, ui: &Arc<Ui>) {
    let settings = &ui.settings;
    w.set_remote_input(settings.bool(TARGET, false));
    w.set_remote_command_as_ctrl(settings.bool(COMMAND_AS_CTRL, true));
    w.set_remote_source(settings.bool(SOURCE, false));
    w.set_remote_ctrl_as_command(settings.bool(CTRL_AS_COMMAND, true));
    w.set_win_key(win_key().into());

    let u = ui.clone();
    w.on_remote_input_toggled(move |on| {
        u.settings.set_bool(TARGET, on);
        // Off: the Mac in control is told, and its pointer goes home.
        if !on {
            if let Some(input) = input(&u) {
                input.remote(Remote::Release { notify: true });
            }
        }
        u.refresh();
    });
    let u = ui.clone();
    w.on_remote_command_as_ctrl_toggled(move |on| u.settings.set_bool(COMMAND_AS_CTRL, on));
    let u = ui.clone();
    w.on_remote_source_toggled(move |on| {
        u.settings.set_bool(SOURCE, on);
        // The only Mac is picked, so turning it on is enough.
        if on && u.settings.string(SOURCE_MAC).is_none() {
            if let Some(hub) = u.hub() {
                if let [mac] = macs(&hub).as_slice() {
                    u.settings.set(SOURCE_MAC, &mac.id);
                }
            }
        }
        if !on {
            if let Some(source) = u.shared.source.get() {
                source.stop();
            }
        }
        u.refresh();
    });
    let u = ui.clone();
    w.on_source_mac_chosen(move |i| {
        let Some(hub) = u.hub() else { return };
        if let Some(mac) = usize::try_from(i)
            .ok()
            .and_then(|i| macs(&hub).into_iter().nth(i))
        {
            u.settings.set(SOURCE_MAC, &mac.id);
        }
        u.refresh();
    });
    let u = ui.clone();
    w.on_source_edge_chosen(move |i| {
        if let Some(edge) = usize::try_from(i).ok().and_then(|i| Edge::ALL.get(i)) {
            u.settings.set(SOURCE_EDGE, edge.wire());
        }
        u.refresh();
    });
    let u = ui.clone();
    w.on_remote_ctrl_as_command_toggled(move |on| {
        u.settings.set_bool(CTRL_AS_COMMAND, on);
        u.refresh();
    });
    let u = ui.clone();
    w.on_stop_remote(move || {
        if let Some(input) = input(&u) {
            input.remote(Remote::Release { notify: true });
        }
    });
    let u = ui.clone();
    w.on_stop_source(move || {
        if let Some(source) = u.shared.source.get() {
            source.stop();
        }
    });
}

// From the hub.

pub(super) fn remote(ui: &Arc<Ui>, kind: &str, event: Option<&RemoteEvent>, from: &str) {
    let source = ui.shared.source.get();
    match kind {
        msg::REMOTE_ENTER => {
            // This PC's own pointer is on a Mac: no loop between the two.
            if source.and_then(SourceHandle::crossed_to).is_some() {
                if let Some(hub) = ui.hub() {
                    hub.send_remote(from, &Envelope::new(msg::REMOTE_EXIT));
                }
                return;
            }
            let Some(input) = input(ui) else { return };
            input.remote(Remote::Enter {
                peer: from.into(),
                edge: event
                    .and_then(|e| e.edge.as_deref())
                    .and_then(Edge::of)
                    .unwrap_or(Edge::Left),
                at: limits::fraction(event.and_then(|e| e.at)),
            });
        }
        msg::REMOTE_INPUT => {
            if let (Some(input), Some(event)) = (input(ui), event) {
                input.remote(Remote::Input {
                    event: event.clone(),
                    peer: from.into(),
                    command_as_ctrl: ui.settings.bool(COMMAND_AS_CTRL, true),
                });
            }
        }
        msg::REMOTE_LEAVE => {
            if let Some(source) = source {
                source.remote(kind, event.cloned(), from);
            }
        }
        msg::REMOTE_EXIT => {
            if let Some(source) = source {
                source.remote(kind, None, from);
            }
            if let Some(input) = input(ui) {
                input.remote(Remote::Gone(from.into()));
            }
        }
        _ => {}
    }
}

pub(super) fn heard(ui: &Arc<Ui>, from: &str, ping: bool) {
    if let Some(input) = input(ui) {
        input.remote(Remote::Heard {
            peer: from.into(),
            ping,
        });
    }
    if let Some(source) = ui.shared.source.get() {
        source.heard(from);
    }
}

pub(super) fn gone(ui: &Arc<Ui>, from: &str) {
    if let Some(input) = input(ui) {
        input.remote(Remote::Gone(from.into()));
    }
    if let Some(source) = ui.shared.source.get() {
        source.gone(from);
    }
}
