//! Two of these PCs on one machine, as "Sync with other computers" sees them: one dials the other, asks to pair, types
//! the code the other shows (a wrong one first), and then they share the clipboard, a copied picture, and a file.
//! Then one of them says it's a Mac, and uses the other's mouse and keyboard (`remote.*`).

use dysklink::hub::{Hub, HubConfig, HubEvents};
use dysklink::proto::{self, msg, Envelope, RemoteEvent};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Seen {
    texts: Mutex<Vec<String>>,
    images: Mutex<Vec<Vec<u8>>>,
    rings: Mutex<Vec<bool>>,
    /// `remote.*` as the hub passed them on: the type, the event's kind, and the sender.
    remote: Mutex<Vec<(String, Option<String>, String)>>,
    pings: Mutex<u32>,
    gone: Mutex<Vec<String>>,
}

impl HubEvents for Seen {
    fn changed(&self) {}
    fn clipboard(&self, text: &str, _from: &str) -> bool {
        self.texts.lock().unwrap().push(text.to_string());
        true
    }
    fn ring(&self, on: bool, _from: &str) {
        self.rings.lock().unwrap().push(on);
    }
    fn clipboard_image(&self, png: Vec<u8>, _from: &str) {
        self.images.lock().unwrap().push(png);
    }
    fn remote(&self, kind: &str, event: Option<&RemoteEvent>, from: &str) {
        self.remote.lock().unwrap().push((
            kind.to_string(),
            event.map(|e| e.kind.clone()),
            from.to_string(),
        ));
    }
    fn remote_heard(&self, _from: &str, ping: bool) {
        if ping {
            *self.pings.lock().unwrap() += 1;
        }
    }
    fn remote_gone(&self, from: &str) {
        self.gone.lock().unwrap().push(from.to_string());
    }
}

impl Seen {
    fn remote_of(&self, kind: &str) -> Vec<(Option<String>, String)> {
        self.remote
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _, _)| k == kind)
            .map(|(_, e, from)| (e.clone(), from.clone()))
            .collect()
    }
}

fn hub(dir: &std::path::Path, name: &str, seen: Arc<Seen>) -> Arc<Hub> {
    hub_on(dir, name, "linux", seen)
}

fn hub_on(dir: &std::path::Path, name: &str, platform: &str, seen: Arc<Seen>) -> Arc<Hub> {
    let data = dir.join(name);
    std::fs::create_dir_all(&data).unwrap();
    let downloads = data.join("downloads");
    let config = HubConfig {
        data_dir: data,
        downloads: Box::new({
            let downloads = downloads.clone();
            move || downloads.clone()
        }),
        scans: Box::new(move || downloads.clone()),
        port: 0,
        name: name.into(),
        model: "Test PC".into(),
        platform: platform.into(),
        fixed_code: None,
        totp_vault: None,
    };
    Hub::new(config, seen).unwrap()
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn sees(hub: &Hub, id: &str, paired: bool) -> bool {
    hub.phones()
        .iter()
        .any(|p| p.id == id && p.connected && p.paired == paired && p.is_computer())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_computers_pair_and_share() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("dysklink-computers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (seen_a, seen_b) = (Arc::new(Seen::default()), Arc::new(Seen::default()));
    let a = hub(&dir, "PC A", seen_a.clone());
    let b = hub(&dir, "PC B", seen_b.clone());
    a.start().await.unwrap();
    b.start().await.unwrap();

    // With syncing off on B, a computer that dials it is hung up on.
    a.set_computers_enabled(true);
    let port_b = b.bound().unwrap().port();
    a.dial_computer("127.0.0.1", port_b, Some(b.device_id.clone()));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        !sees(&b, &a.device_id, false),
        "B doesn't take computers while syncing is off"
    );

    b.set_computers_enabled(true);
    until("the dial is over", || {
        a.phones()
            .iter()
            .all(|p| p.id != b.device_id || !p.connected)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    a.dial_computer("127.0.0.1", port_b, Some(b.device_id.clone()));
    until("both see each other", || {
        sees(&a, &b.device_id, false) && sees(&b, &a.device_id, false)
    })
    .await;
    assert!(
        !a.phones()[0].via_usb,
        "a computer on this machine isn't a phone on USB"
    );

    // A asks; B shows the code; A types it.
    a.request_pairing(&b.device_id);
    until("B shows a code", || {
        b.pairing().is_some_and(|p| p.code.len() == 6)
    })
    .await;
    assert!(a.pairing().unwrap().typing);
    let code = b.pairing().unwrap().code;
    let wrong = if code == "000000" { "111111" } else { "000000" };
    a.submit_code(wrong);
    until("A hears the code was wrong", || {
        a.pairing().is_some_and(|p| p.attempts == 1 && !p.sent)
    })
    .await;
    assert!(a.pairing().unwrap().error.unwrap().contains("wrong"));
    assert_eq!(b.pairing().unwrap().attempts, 1);
    a.submit_code(&code);
    until("both paired", || {
        sees(&a, &b.device_id, true) && sees(&b, &a.device_id, true)
    })
    .await;
    assert!(a.pairing().is_none() && b.pairing().is_none());

    // Text, a picture, a ring, and a file.
    a.send_clipboard("from A");
    until("B gets the text", || {
        seen_b.texts.lock().unwrap().contains(&"from A".to_string())
    })
    .await;
    let picture: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
    b.send_clipboard_image(picture.clone());
    until("A gets the picture", || {
        !seen_a.images.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(seen_a.images.lock().unwrap()[0], picture);
    assert!(
        a.transfers.list().is_empty(),
        "a picture for the clipboard isn't listed as a transfer"
    );
    a.ring(&b.device_id, true);
    until("B rings", || seen_b.rings.lock().unwrap().contains(&true)).await;
    let file = dir.join("note.txt");
    std::fs::write(&file, b"hello from B").unwrap();
    assert!(b.send_file(&a.device_id, file));
    until("A saved the file", || {
        a.transfers
            .list()
            .iter()
            .any(|t| !t.outgoing && t.status == dysklink::transfers::Status::Done)
    })
    .await;

    // Turning syncing off hangs up on computers.
    b.set_computers_enabled(false);
    until("A sees B go", || !sees(&a, &b.device_id, true)).await;
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dials B, asks to pair, and types the code B shows.
async fn pair(a: &Arc<Hub>, b: &Arc<Hub>) {
    a.set_computers_enabled(true);
    b.set_computers_enabled(true);
    a.dial_computer(
        "127.0.0.1",
        b.bound().unwrap().port(),
        Some(b.device_id.clone()),
    );
    until("both see each other", || {
        sees(a, &b.device_id, false) && sees(b, &a.device_id, false)
    })
    .await;
    a.request_pairing(&b.device_id);
    until("B shows a code", || {
        b.pairing().is_some_and(|p| p.code.len() == 6)
    })
    .await;
    let code = b.pairing().unwrap().code;
    a.submit_code(&code);
    until("both paired", || {
        sees(a, &b.device_id, true) && sees(b, &a.device_id, true)
    })
    .await;
}

fn remote(kind: &str, event: Option<&str>) -> Envelope {
    let mut envelope = Envelope::new(kind);
    envelope.remote = event.map(RemoteEvent::new);
    envelope
}

fn allows(hub: &Hub, id: &str) -> Option<bool> {
    hub.phones()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.info)
        .and_then(|i| i.remote_control)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mac_uses_this_pcs_mouse_and_keyboard() {
    let dir: PathBuf = std::env::temp_dir().join(format!("dysklink-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (seen_mac, seen_pc) = (Arc::new(Seen::default()), Arc::new(Seen::default()));
    let mac = hub_on(&dir, "Mac", "macos", seen_mac.clone());
    let pc = hub(&dir, "PC", seen_pc.clone());
    pc.set_source_cap(true);
    pc.set_remote(true);
    mac.start().await.unwrap();
    pc.start().await.unwrap();
    pair(&mac, &pc).await;

    // The Mac sees what the PC serves: its caps, and that it allows it now.
    let view = mac
        .phones()
        .into_iter()
        .find(|p| p.id == pc.device_id)
        .unwrap();
    assert!(view.caps.iter().any(|c| c == proto::CAP_PC_SHARED_INPUT));
    assert!(view
        .caps
        .iter()
        .any(|c| c == proto::CAP_PC_SHARED_INPUT_SOURCE));
    until("the Mac hears the PC allows it", || {
        allows(&mac, &pc.device_id) == Some(true)
    })
    .await;

    // Enter and input from a Mac reach the PC's app; a ping counts as hearing from it.
    assert!(mac.send_remote(&pc.device_id, &remote(msg::REMOTE_ENTER, Some("enter"))));
    assert!(mac.send_remote(&pc.device_id, &remote(msg::REMOTE_INPUT, Some("move"))));
    assert!(mac.send_remote(&pc.device_id, &Envelope::new(msg::PING)));
    until("the PC takes enter and input", || {
        !seen_pc.remote_of(msg::REMOTE_INPUT).is_empty() && *seen_pc.pings.lock().unwrap() > 0
    })
    .await;
    assert_eq!(
        seen_pc.remote_of(msg::REMOTE_ENTER),
        vec![(Some("enter".into()), mac.device_id.clone())]
    );
    // Leave from a Mac goes to the source; exit is taken from any computer.
    mac.send_remote(&pc.device_id, &remote(msg::REMOTE_LEAVE, Some("leave")));
    mac.send_remote(&pc.device_id, &Envelope::new(msg::REMOTE_EXIT));
    until("the PC takes leave and exit", || {
        !seen_pc.remote_of(msg::REMOTE_EXIT).is_empty()
    })
    .await;
    assert_eq!(seen_pc.remote_of(msg::REMOTE_LEAVE).len(), 1);

    // A PC isn't a Mac: the Mac side here (a PC hub saying it's a Mac) refuses its enter with exit, and drops its
    // input and leave.
    pc.send_remote(&mac.device_id, &remote(msg::REMOTE_ENTER, Some("enter")));
    pc.send_remote(&mac.device_id, &remote(msg::REMOTE_INPUT, Some("move")));
    pc.send_remote(&mac.device_id, &remote(msg::REMOTE_LEAVE, Some("leave")));
    until("the PC hears it was refused", || {
        seen_pc.remote_of(msg::REMOTE_EXIT).len() == 2
    })
    .await;
    assert!(seen_mac.remote_of(msg::REMOTE_ENTER).is_empty());
    assert!(seen_mac.remote_of(msg::REMOTE_INPUT).is_empty());
    assert!(seen_mac.remote_of(msg::REMOTE_LEAVE).is_empty());

    // The switch off: the Mac is told, and a later enter is refused with exit.
    pc.set_remote(false);
    until("the Mac hears it's off", || {
        allows(&mac, &pc.device_id) == Some(false)
    })
    .await;
    let entered = seen_pc.remote_of(msg::REMOTE_ENTER).len();
    mac.send_remote(&pc.device_id, &remote(msg::REMOTE_ENTER, Some("enter")));
    until("the Mac is refused", || {
        !seen_mac.remote_of(msg::REMOTE_EXIT).is_empty()
    })
    .await;
    assert_eq!(seen_pc.remote_of(msg::REMOTE_ENTER).len(), entered);

    // The disconnect lets go of whatever the Mac held.
    mac.set_computers_enabled(false);
    until("the PC sees the Mac go", || {
        seen_pc.gone.lock().unwrap().contains(&mac.device_id)
    })
    .await;
    mac.shutdown();
    pc.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two PCs with the authenticator on share their accounts over the link; a removed one wipes its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticators_sync_and_a_removed_device_is_wiped() {
    use dysklink::authenticator::Entry;
    let dir: PathBuf = std::env::temp_dir().join(format!("dysklink-totp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (a, b) = (
        hub(&dir, "PC A", Arc::new(Seen::default())),
        hub(&dir, "PC B", Arc::new(Seen::default())),
    );
    a.start().await.unwrap();
    b.start().await.unwrap();
    pair(&a, &b).await;

    // Off by default: nothing moves.
    a.totp_send(
        a.totp
            .add(&[Entry::new("GitHub", "me", "JBSWY3DPEHPK3PXP")])
            .1,
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(b.totp.state().accounts.is_empty());

    a.totp_send(a.totp.set_on(true).1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(b.totp.state().accounts.is_empty(), "B still has it off");
    b.totp_send(b.totp.set_on(true).1);
    until("B has the account", || b.totp.state().live().len() == 1).await;
    b.totp_send(b.totp.add(&[Entry::new("Bank", "", "KRSXG5CTMVRXEZLU")]).1);
    until("A has both", || a.totp.state().live().len() == 2).await;
    let github = a
        .totp
        .state()
        .live()
        .into_iter()
        .find(|x| x.title() == "GitHub")
        .unwrap();
    a.totp_send(a.totp.delete(&github.id));
    until("B drops it", || b.totp.state().live().len() == 1).await;

    // A removes B: B wipes its codes and can't turn sync back on.
    a.totp_send(a.totp.set_removed(&b.device_id, "PC B", true));
    until("B is wiped", || {
        b.totp.removed() && b.totp.state().accounts.is_empty()
    })
    .await;
    assert!(!b.totp.state().on);
    assert!(!b.totp.set_on(true).0);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
