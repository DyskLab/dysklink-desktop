//! Wayland: apps can't reach other apps' windows by themselves, so input goes through the desktop's Remote Desktop
//! portal (org.freedesktop.portal.RemoteDesktop). The desktop asks the user once; its restore token is kept, so later
//! starts usually don't ask again. Until it's allowed, input is dropped. Text goes by keysym, whatever the layout.

use super::x11::char_keysym;
use super::RouteCell;
use crate::input::{Injector, Key, Route};
use anyhow::{anyhow, Result};
use ashpd::desktop::remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;

const NO_PORTAL: &str = "This desktop doesn't offer the Remote Desktop portal, which Wayland needs for control from a phone.";

pub fn is_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

struct Active {
    proxy: RemoteDesktop<'static>,
    session: Session<'static, RemoteDesktop<'static>>,
}

struct Shared {
    active: Mutex<Option<Arc<Active>>>,
    asking: AtomicBool,
    /// The user said no; asked again only from the window's button.
    refused: AtomicBool,
    /// No portal: nothing to ask.
    missing: AtomicBool,
    cell: RouteCell,
    token_file: PathBuf,
}

impl Shared {
    fn waiting(&self, error: Option<String>) {
        self.cell.set(Route::NeedsPermission {
            asking: self.asking.load(Ordering::SeqCst),
            refused: self.refused.load(Ordering::SeqCst),
            error,
        });
    }
}

pub struct Portal {
    runtime: tokio::runtime::Runtime,
    shared: Arc<Shared>,
}

async fn start_session(token: Option<String>) -> ashpd::Result<(Active, Option<String>)> {
    let proxy = RemoteDesktop::new().await?;
    let session = proxy.create_session().await?;
    proxy
        .select_devices(
            &session,
            DeviceType::Keyboard | DeviceType::Pointer,
            token.as_deref(),
            PersistMode::ExplicitlyRevoked,
        )
        .await?
        .response()?;
    let selected = proxy.start(&session, None).await?.response()?;
    let token = selected.restore_token().map(str::to_string);
    if !selected.devices().contains(DeviceType::Pointer)
        && !selected.devices().contains(DeviceType::Keyboard)
    {
        let _ = session.close().await;
        return Err(ashpd::Error::Response(ResponseError::Cancelled));
    }
    Ok((Active { proxy, session }, token))
}

impl Portal {
    pub fn start(cell: RouteCell, token_file: PathBuf) -> Portal {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("dysk-portal")
            .enable_all()
            .build()
            .expect("a runtime for the portal");
        let shared = Arc::new(Shared {
            active: Mutex::new(None),
            asking: AtomicBool::new(false),
            refused: AtomicBool::new(false),
            missing: AtomicBool::new(false),
            cell,
            token_file,
        });
        let mut portal = Portal { runtime, shared };
        let found = portal
            .runtime
            .block_on(async { RemoteDesktop::new().await?.available_device_types().await });
        match found {
            Ok(types)
                if types.contains(DeviceType::Pointer) || types.contains(DeviceType::Keyboard) =>
            {
                portal.shared.waiting(None);
                // Allowed before: the token usually starts it again without asking.
                if portal.shared.token_file.exists() {
                    portal.ask();
                }
            }
            other => {
                if let Err(error) = other {
                    log::warn!("NO_REMOTE_DESKTOP_PORTAL {error}");
                }
                portal.shared.missing.store(true, Ordering::SeqCst);
                portal.shared.cell.set(Route::None(NO_PORTAL.into()));
            }
        }
        portal
    }

    /// Whether the desktop has no Remote Desktop portal, so another way in is needed.
    pub fn missing(&self) -> bool {
        self.shared.missing.load(Ordering::SeqCst)
    }

    /// The session, or None while there's none; the first input without one asks for it.
    fn active(&mut self) -> Option<Arc<Active>> {
        let active = self.shared.active.lock().unwrap().clone();
        if active.is_none() && !self.shared.refused.load(Ordering::SeqCst) {
            self.ask();
        }
        active
    }

    fn check(&self, result: ashpd::Result<()>) -> Result<()> {
        if let Err(error) = result {
            // The desktop ended the session (the user revoked it, or the portal restarted): ask again next time.
            *self.shared.active.lock().unwrap() = None;
            self.shared.waiting(Some(error.to_string()));
            return Err(anyhow!("Remote Desktop portal: {error}"));
        }
        Ok(())
    }

    fn key_code(&mut self, code: i32, down: bool) -> Result<()> {
        let Some(a) = self.active() else {
            return Ok(());
        };
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let result = self
            .runtime
            .block_on(a.proxy.notify_keyboard_keycode(&a.session, code, state));
        self.check(result)
    }
}

impl Injector for Portal {
    fn ask(&mut self) {
        let shared = self.shared.clone();
        if shared.missing.load(Ordering::SeqCst) || shared.asking.swap(true, Ordering::SeqCst) {
            return;
        }
        shared.refused.store(false, Ordering::SeqCst);
        shared.waiting(None);
        self.runtime.spawn(async move {
            let token = std::fs::read_to_string(&shared.token_file)
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            let result = start_session(token).await;
            shared.asking.store(false, Ordering::SeqCst);
            match result {
                Ok((active, token)) => {
                    if let Some(token) = token {
                        if let Err(error) = std::fs::write(&shared.token_file, token) {
                            log::warn!("Can't keep the portal token: {error}");
                        }
                    }
                    *shared.active.lock().unwrap() = Some(Arc::new(active));
                    shared.cell.set(Route::Ready);
                }
                Err(ashpd::Error::Response(ResponseError::Cancelled)) => {
                    shared.refused.store(true, Ordering::SeqCst);
                    shared.waiting(None);
                }
                Err(error) => {
                    log::warn!("REMOTE_DESKTOP_FAILED {error}");
                    // A token the desktop doesn't take anymore is dropped, so the next try asks plainly.
                    let _ = std::fs::remove_file(&shared.token_file);
                    shared.refused.store(true, Ordering::SeqCst);
                    shared.waiting(Some(error.to_string()));
                }
            }
        });
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        let Some(a) = self.active() else {
            return Ok(());
        };
        let result = self.runtime.block_on(
            a.proxy
                .notify_pointer_motion(&a.session, dx as f64, dy as f64),
        );
        self.check(result)
    }

    fn button(&mut self, right: bool, down: bool) -> Result<()> {
        let Some(a) = self.active() else {
            return Ok(());
        };
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let result = self.runtime.block_on(a.proxy.notify_pointer_button(
            &a.session,
            if right { BTN_RIGHT } else { BTN_LEFT },
            state,
        ));
        self.check(result)
    }

    fn wheel(&mut self, notches: i32) -> Result<()> {
        let Some(a) = self.active() else {
            return Ok(());
        };
        let result = self.runtime.block_on(a.proxy.notify_pointer_axis_discrete(
            &a.session,
            Axis::Vertical,
            notches,
        ));
        self.check(result)
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        self.key_code(key.evdev() as i32, down)
    }

    fn text(&mut self, text: &str) -> Result<()> {
        let Some(a) = self.active() else {
            return Ok(());
        };
        let result = self.runtime.block_on(async {
            for c in text.chars() {
                let keysym = char_keysym(c) as i32;
                a.proxy
                    .notify_keyboard_keysym(&a.session, keysym, KeyState::Pressed)
                    .await?;
                a.proxy
                    .notify_keyboard_keysym(&a.session, keysym, KeyState::Released)
                    .await?;
            }
            Ok(())
        });
        self.check(result)
    }
}
