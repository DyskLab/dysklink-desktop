//! Terminals from phones (`pc-terminal`), as on the Mac: a shell on a pseudo terminal, PowerShell (else cmd.exe) on a
//! ConPTY on Windows and the user's login shell on a pty on Linux. Each phone needs its own switch, at most 4 run per
//! phone, each one opened shows a notice here, and a phone's terminals end when it disconnects or its switch goes off.
//! Output goes out as fast as the phone takes it: while a piece waits for the network the shell isn't read, so it
//! waits too instead of filling memory.

use crate::net::Connection;
use crate::proto::{b64_decode, b64_encode, msg, Envelope, TerminalMessage};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MAX_PER_PHONE: usize = 4;
pub const KILL_AFTER: Duration = Duration::from_secs(2);
const OUTPUT_BYTES: usize = 32 * 1024;
/// Typed input waiting for a shell that doesn't read; beyond this it's dropped.
const MAX_PENDING_INPUT: usize = 1 << 20;
const MAX_ID: usize = 64;
pub const ENDED_HERE: &str = "The terminal was ended on the PC.";
pub const TURNED_OFF: &str = "The terminal is turned off on this PC. Turn it on in DyskLink on the PC, on this phone's page.";

struct Session {
    phone: String,
    id: String,
    /// Dropped once the shell ends: on Windows the output only ends when the pseudo console is closed.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    #[cfg_attr(windows, allow(dead_code))]
    pid: Option<u32>,
    input: Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
}

impl Session {
    /// Like closing a terminal window: SIGHUP on Linux; Windows has no hang-up, so the shell is ended. Killed after
    /// [KILL_AFTER] if it's still there.
    fn hang_up(self: &Arc<Self>) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let _ = std::process::Command::new("kill")
                .args(["-HUP", &pid.to_string()])
                .status();
        }
        #[cfg(not(unix))]
        let _ = self.killer.lock().unwrap().kill();
        let session = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(KILL_AFTER);
            let _ = session.killer.lock().unwrap().kill();
        });
    }
}

type Key = (String, String);

/// What the window and notices hear about terminals.
pub trait TerminalEvents: Send + Sync {
    fn opened(&self, phone: &str);
    /// How many are open changed.
    fn changed(&self);
}

pub struct Terminals {
    sessions: Mutex<HashMap<Key, Arc<Session>>>,
    runtime: tokio::runtime::Handle,
    events: Arc<dyn TerminalEvents>,
}

fn closed(connection: &Connection, id: &str, error: Option<&str>, exit_code: Option<i32>) {
    let mut envelope = Envelope::new(msg::TERMINAL_CLOSED);
    envelope.terminal = Some(TerminalMessage {
        id: id.into(),
        error: error.map(str::to_string),
        exit_code,
        ..Default::default()
    });
    connection.post(&envelope);
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// PowerShell on Windows, else cmd.exe; the user's own shell as a login shell elsewhere.
pub fn shell(windows: bool) -> Vec<String> {
    if windows {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let powershell = PathBuf::from(&root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if powershell.is_file() {
            return vec![powershell.to_string_lossy().into(), "-NoLogo".into()];
        }
        return vec![std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into())];
    }
    let own = std::env::var("SHELL")
        .ok()
        .filter(|s| executable(Path::new(s)));
    let shell = own.or_else(|| {
        ["/bin/bash", "/bin/zsh", "/bin/sh"]
            .iter()
            .find(|s| executable(Path::new(s)))
            .map(|s| s.to_string())
    });
    vec![shell.unwrap_or_else(|| "/bin/sh".into()), "-l".into()]
}

fn size(cols: Option<i32>, rows: Option<i32>) -> PtySize {
    PtySize {
        cols: cols.unwrap_or(80).clamp(10, 500) as u16,
        rows: rows.unwrap_or(24).clamp(2, 300) as u16,
        pixel_width: 0,
        pixel_height: 0,
    }
}

impl Terminals {
    pub fn new(runtime: tokio::runtime::Handle, events: Arc<dyn TerminalEvents>) -> Terminals {
        Terminals {
            sessions: Mutex::new(HashMap::new()),
            runtime,
            events,
        }
    }

    pub fn count(&self, phone: &str) -> usize {
        self.sessions
            .lock()
            .unwrap()
            .keys()
            .filter(|(p, _)| p == phone)
            .count()
    }

    /// A `terminal.*` message from a paired phone on [connection]. [allowed]: its "open a terminal" switch is on.
    pub fn handle(
        self: &Arc<Self>,
        connection: &Arc<Connection>,
        kind: &str,
        message: TerminalMessage,
        allowed: bool,
    ) {
        if message.id.is_empty() || message.id.len() > MAX_ID {
            return;
        }
        let key = (connection.peer_id.clone(), message.id.clone());
        match kind {
            msg::TERMINAL_OPEN => self.open(connection, message, allowed),
            msg::TERMINAL_INPUT => {
                let Some(session) = self.sessions.lock().unwrap().get(&key).cloned() else {
                    return;
                };
                let Some(bytes) = message.data.as_deref().and_then(b64_decode) else {
                    return;
                };
                if session.queued.load(Ordering::SeqCst) + bytes.len() > MAX_PENDING_INPUT {
                    return;
                }
                session.queued.fetch_add(bytes.len(), Ordering::SeqCst);
                let _ = session.input.send(bytes);
            }
            msg::TERMINAL_RESIZE => {
                let Some(session) = self.sessions.lock().unwrap().get(&key).cloned() else {
                    return;
                };
                if message.cols.is_some() && message.rows.is_some() {
                    if let Some(master) = session.master.lock().unwrap().as_ref() {
                        let _ = master.resize(size(message.cols, message.rows));
                    }
                }
            }
            msg::TERMINAL_CLOSE => {
                if let Some(session) = self.sessions.lock().unwrap().get(&key).cloned() {
                    session.hang_up();
                }
            }
            _ => {}
        }
    }

    fn open(
        self: &Arc<Self>,
        connection: &Arc<Connection>,
        message: TerminalMessage,
        allowed: bool,
    ) {
        let phone = connection.peer_id.clone();
        let id = message.id.clone();
        if !allowed {
            return closed(connection, &id, Some(TURNED_OFF), None);
        }
        let mut sessions = self.sessions.lock().unwrap();
        let key = (phone.clone(), id.clone());
        if sessions.contains_key(&key) {
            return;
        }
        if sessions.keys().filter(|(p, _)| *p == phone).count() >= MAX_PER_PHONE {
            return closed(
                connection,
                &id,
                Some(&format!(
                    "Close a terminal first. Up to {MAX_PER_PHONE} can be open."
                )),
                None,
            );
        }
        let started = (|| -> anyhow::Result<_> {
            let pair = native_pty_system().openpty(size(message.cols, message.rows))?;
            let argv = shell(cfg!(windows));
            let mut command = CommandBuilder::new(&argv[0]);
            command.args(&argv[1..]);
            command.env("TERM", "xterm-256color");
            command.env("COLORTERM", "truecolor");
            command.env("TERM_PROGRAM", "DyskLink");
            if std::env::var_os("LANG").is_none() {
                command.env("LANG", "en_US.UTF-8");
            }
            if let Some(home) = crate::platform::home_dir().filter(|h| h.is_dir()) {
                command.cwd(home);
            }
            let child = pair.slave.spawn_command(command)?;
            // The shell holds the other end; this side's copy would keep the output open after it ends.
            drop(pair.slave);
            let reader = pair.master.try_clone_reader()?;
            let writer = pair.master.take_writer()?;
            Ok((pair.master, child, reader, writer))
        })();
        let (master, child, reader, writer) = match started {
            Ok(parts) => parts,
            Err(error) => {
                log::warn!("TERMINAL_START_FAILED {error:#}");
                let text = format!(
                    "The shell couldn't start on the PC ({}).",
                    error.to_string().chars().take(120).collect::<String>()
                );
                return closed(connection, &id, Some(&text), None);
            }
        };
        let (input, inbox) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let session = Arc::new(Session {
            phone: phone.clone(),
            id: id.clone(),
            master: Mutex::new(Some(master)),
            killer: Mutex::new(child.clone_killer()),
            pid: child.process_id(),
            input,
            queued: queued.clone(),
        });
        sessions.insert(key.clone(), session.clone());
        drop(sessions);
        log::info!("TERMINAL_OPENED {} for {}", id, crate::net::short(&phone));
        let mut opened = Envelope::new(msg::TERMINAL_OPENED);
        opened.terminal = Some(TerminalMessage {
            id: id.clone(),
            ..Default::default()
        });
        connection.post(&opened);
        self.events.opened(&phone);
        self.events.changed();

        std::thread::Builder::new()
            .name("dysk-term-in".into())
            .spawn(move || {
                let mut writer = writer;
                for bytes in inbox {
                    queued.fetch_sub(bytes.len(), Ordering::SeqCst);
                    if writer
                        .write_all(&bytes)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        let (ended, exit_code) = mpsc::channel::<i32>();
        let waiting = session.clone();
        std::thread::Builder::new()
            .name("dysk-term-wait".into())
            .spawn(move || {
                let mut child = child;
                let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
                waiting.master.lock().unwrap().take();
                let _ = ended.send(code);
            })
            .ok();
        let terminals = self.clone();
        let link = connection.clone();
        std::thread::Builder::new()
            .name("dysk-term-out".into())
            .spawn(move || terminals.read_loop(key, session, link, reader, exit_code))
            .ok();
    }

    fn read_loop(
        &self,
        key: Key,
        session: Arc<Session>,
        link: Arc<Connection>,
        mut reader: Box<dyn Read + Send>,
        exit_code: mpsc::Receiver<i32>,
    ) {
        let mut buffer = vec![0u8; OUTPUT_BYTES];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            if !self
                .sessions
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(|s| Arc::ptr_eq(s, &session))
            {
                break;
            }
            let mut envelope = Envelope::new(msg::TERMINAL_OUTPUT);
            envelope.terminal = Some(TerminalMessage {
                id: session.id.clone(),
                data: Some(b64_encode(&buffer[..count])),
                ..Default::default()
            });
            if !self.runtime.block_on(link.send(&envelope)) {
                // The phone stopped reading: the shell goes, rather than running on for nobody.
                session.hang_up();
                break;
            }
        }
        let code = exit_code.recv_timeout(KILL_AFTER * 3).unwrap_or(-1);
        // Ended here or from the phone: the phone hears once.
        let removed = {
            let mut sessions = self.sessions.lock().unwrap();
            let current = sessions.get(&key).is_some_and(|s| Arc::ptr_eq(s, &session));
            if current {
                sessions.remove(&key);
            }
            current
        };
        if removed {
            log::info!("TERMINAL_CLOSED {} exit {code}", session.id);
            closed(&link, &session.id, None, Some(code));
            self.events.changed();
        }
    }

    /// Ends [phone]'s terminals, or all with None. With [reason] the phone is told why (it's still connected);
    /// without, it's gone and hears nothing.
    pub fn end(&self, phone: Option<&str>, reason: Option<&str>, connection: Option<&Connection>) {
        let ending: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().unwrap();
            let keys: Vec<Key> = sessions
                .keys()
                .filter(|(p, _)| phone.is_none_or(|ph| ph == p))
                .cloned()
                .collect();
            keys.iter().filter_map(|k| sessions.remove(k)).collect()
        };
        for session in &ending {
            session.hang_up();
            if let (Some(reason), Some(link)) =
                (reason, connection.filter(|c| c.peer_id == session.phone))
            {
                closed(link, &session.id, Some(reason), None);
            }
        }
        if !ending.is_empty() {
            self.events.changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_and_sizes() {
        assert_eq!(shell(false).last().map(String::as_str), Some("-l"));
        assert!(shell(true)[0].ends_with(".exe"));
        let s = size(Some(5), Some(9999));
        assert_eq!((s.cols, s.rows), (10, 300));
        let s = size(None, None);
        assert_eq!((s.cols, s.rows), (80, 24));
    }
}
