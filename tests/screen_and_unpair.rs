//! Two hubs over TLS on this machine, one as the phone: unpairing while something runs, and the phone as a second
//! display. The events read the hub back when something changes, as the window does.

use dysklink::hub::{Hub, HubConfig, HubEvents};
use dysklink::proto::{msg, Envelope, ScreenInfo, TerminalMessage};
use dysklink::screenout::{Display, Picture, ScreenSource};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Default)]
struct Window {
    hub: OnceLock<Weak<Hub>>,
    /// Monitors opened and closed, and which display each picture came from.
    log: Log,
}

struct Source {
    displays: Vec<Display>,
    log: Log,
    added: Option<String>,
}

impl ScreenSource for Source {
    fn displays(&mut self) -> Vec<Display> {
        self.displays.clone()
    }
    fn grab(&mut self, display: &Display, _max: u32) -> Option<Picture> {
        self.log.lock().unwrap().push(format!("show {}", display.name));
        Some(Picture { width: 16, height: 16, rgb: vec![0; 768] })
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(name) = &self.added {
            // A driver takes a moment to take its monitor off.
            std::thread::sleep(Duration::from_millis(300));
            self.log.lock().unwrap().push(format!("close {name}"));
        }
    }
}

fn display(id: i64, name: &str, main: bool, width: i32, height: i32) -> Display {
    Display { id, name: name.into(), main, x: 0, y: 0, width, height }
}

impl HubEvents for Window {
    fn changed(&self) {
        if let Some(hub) = self.hub.get().and_then(|h| h.upgrade()) {
            let _ = hub.phones();
        }
    }
    fn clipboard(&self, _text: &str, _from: &str) -> bool {
        true
    }
    fn ring(&self, _on: bool, _from: &str) {}
    fn phone_sound_play(&self, _queue: dysklink::phonesound::Queue) -> Option<String> {
        None
    }
    fn screen_refusal(&self) -> Option<String> {
        None
    }
    fn extend_available(&self) -> bool {
        true
    }
    fn extend_source(&self, width: i32, height: i32) -> Result<Box<dyn ScreenSource>, String> {
        let name = format!("{width}x{height}");
        self.log.lock().unwrap().push(format!("open {name}"));
        let displays = vec![display(7, &name, false, width, height)];
        Ok(Box::new(Source { displays, log: self.log.clone(), added: Some(name) }))
    }
    fn screen_source(&self) -> Result<Box<dyn ScreenSource>, String> {
        let displays = vec![display(1, "main", true, 1920, 1080)];
        Ok(Box::new(Source { displays, log: self.log.clone(), added: None }))
    }
}

struct Pair {
    phone: Arc<Hub>,
    pc: Arc<Hub>,
    log: Log,
    dir: std::path::PathBuf,
}

impl Drop for Pair {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn hub(dir: std::path::PathBuf, platform: &str) -> (Arc<Hub>, Arc<Window>) {
    std::fs::create_dir_all(&dir).unwrap();
    let window = Arc::new(Window::default());
    let (downloads, scans) = (dir.clone(), dir.clone());
    let config = HubConfig {
        data_dir: dir,
        downloads: Box::new(move || downloads.clone()),
        scans: Box::new(move || scans.clone()),
        port: 0,
        name: platform.into(),
        model: "Test".into(),
        platform: platform.into(),
        fixed_code: None,
        totp_vault: None,
    };
    let hub = Hub::new(config, window.clone()).unwrap();
    let _ = window.hub.set(Arc::downgrade(&hub));
    (hub, window)
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn pair() -> Pair {
    let dir = std::env::temp_dir().join(format!("dysklink-screen-{}", uuid::Uuid::new_v4()));
    let (phone, _) = hub(dir.join("phone"), "android");
    let (pc, window) = hub(dir.join("pc"), "linux");
    phone.start().await.unwrap();
    pc.start().await.unwrap();
    phone.set_computers_enabled(true);
    phone.dial_computer("127.0.0.1", pc.bound().unwrap().port(), Some(pc.device_id.clone()));
    until("connected", || {
        pc.phones().iter().any(|p| p.connected) && phone.phones().iter().any(|p| p.connected)
    })
    .await;
    phone.request_pairing(&pc.device_id);
    until("a code", || pc.pairing().is_some_and(|p| p.code.len() == 6)).await;
    phone.submit_code(&pc.pairing().unwrap().code);
    let sees = |hub: &Hub, id: &str| hub.phones().iter().any(|p| p.id == id && p.connected && p.paired);
    until("paired", || sees(&phone, &pc.device_id) && sees(&pc, &phone.device_id)).await;
    Pair { phone, pc, log: window.log.clone(), dir }
}

impl Pair {
    fn send(&self, envelope: &Envelope) {
        self.phone.send_remote(&self.pc.device_id, envelope);
    }

    async fn play_sound(&self) {
        self.send(&Envelope::new(msg::AUDIO_STARTED));
        until("the phone's sound", || self.pc.phone_sound_from().is_some()).await;
    }

    /// Unpairs on the PC. A lock taken twice would hang for good, so this gives up instead, without waiting.
    async fn unpair_on_the_pc(&self) {
        let (done, returned) = std::sync::mpsc::channel();
        let (pc, id) = (self.pc.clone(), self.phone.device_id.clone());
        std::thread::spawn(move || {
            pc.unpair(&id);
            let _ = done.send(());
        });
        let returned = tokio::task::spawn_blocking(move || returned.recv_timeout(Duration::from_secs(5)).is_ok());
        if !returned.await.unwrap() {
            eprintln!("unpairing never returned");
            std::process::exit(1);
        }
        assert!(self.pc.phones().iter().all(|p| !p.paired));
    }

    fn extend(&self, width: i32, height: i32) {
        let mut start = Envelope::new(msg::MACSCREEN_START);
        start.text = Some("extend".into());
        start.screen = Some(ScreenInfo { width, height });
        self.send(&start);
    }

    async fn logged(&self, line: &str) {
        until(line, || self.log.lock().unwrap().iter().any(|l| l == line)).await;
    }

    fn opened_and_closed(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().filter(|l| !l.starts_with("show")).cloned().collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpairing_while_the_phones_sound_plays_ends_it() {
    let p = pair().await;
    p.play_sound().await;
    p.unpair_on_the_pc().await;
    assert!(p.pc.phone_sound_from().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpairing_on_the_phone_while_its_sound_plays_ends_it() {
    let p = pair().await;
    p.play_sound().await;
    p.phone.unpair(&p.pc.device_id);
    let (pc, (done, returned)) = (p.pc.clone(), std::sync::mpsc::channel());
    // Asked from a thread of its own: were the PC stuck, so would this be.
    std::thread::spawn(move || {
        while pc.phones().iter().any(|p| p.paired) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = done.send(());
    });
    let gone = tokio::task::spawn_blocking(move || returned.recv_timeout(Duration::from_secs(5)).is_ok());
    if !gone.await.unwrap() {
        eprintln!("the PC got stuck unpairing");
        std::process::exit(1);
    }
    until("silence", || p.pc.phone_sound_from().is_none()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpairing_while_a_terminal_is_open_ends_it() {
    let p = pair().await;
    p.pc.allow_terminal(&p.phone.device_id, true);
    let mut open = Envelope::new(msg::TERMINAL_OPEN);
    open.terminal = Some(TerminalMessage { id: "t1".into(), ..Default::default() });
    p.send(&open);
    until("a terminal", || p.pc.terminal_count(&p.phone.device_id) == 1).await;
    p.unpair_on_the_pc().await;
    assert_eq!(p.pc.terminal_count(&p.phone.device_id), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_display_asked_again_turned_and_left() {
    let p = pair().await;
    p.pc.set_screen_out(true);
    p.extend(1000, 450);
    p.logged("show 1000x450").await;
    // The same size again: the same monitor, and never the main display.
    p.extend(1000, 450);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(p.opened_and_closed(), ["open 1000x450"]);
    assert!(!p.log.lock().unwrap().contains(&"show main".to_string()));
    // Turned: the old monitor is off before the new one goes on.
    p.extend(450, 1000);
    p.logged("show 448x1000").await;
    assert_eq!(p.opened_and_closed(), ["open 1000x450", "close 1000x450", "open 448x1000"]);
    // Viewing this PC instead: the monitor goes, the main display shows.
    p.send(&Envelope::new(msg::MACSCREEN_START));
    p.logged("show main").await;
    assert_eq!(p.opened_and_closed().last().unwrap(), "close 448x1000");
}
