//! `dysklink --headless`: the hub without a window, for servers and for the interop test (scripts/interop-test.sh).
//! Clipboard text from phones is printed instead of set, and ringing is only logged. With `computers=true` in
//! settings.properties (or DYSKLINK_COMPUTERS=1) it also syncs with other computers on the network.

use crate::hub::{Hub, HubConfig, HubEvents, VideoKind};
use crate::platform;
use std::sync::{Arc, OnceLock};

struct Printer {
    hub: OnceLock<std::sync::Weak<Hub>>,
    /// Debug builds only: a file sent to each phone as soon as it's paired and connected, for the interop test.
    send_on_connect: Option<std::path::PathBuf>,
    sent: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Debug builds only, for scripts/mac-sync-test.sh: pair with each computer that connects by typing this code,
    /// and send this picture to computers once paired.
    type_code: Option<String>,
    send_image: Option<std::path::PathBuf>,
    asked: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Debug builds only, for the interop test: read SMS and contacts from each phone once it's ready, and send an SMS.
    phone_data: bool,
    /// What was logged already, so each line shows once.
    logged: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Printer {
    /// True the first time.
    fn log_once(&self, line: String) -> bool {
        let first = self.logged.lock().unwrap().insert(line.clone());
        if first {
            log::info!("{line}");
        }
        first
    }

    fn log_phone_data(&self, hub: &Hub, phone_id: &str) {
        let overview = hub.phone_overview(phone_id);
        if let Some((report, _)) = &overview.usage {
            let line = format!("USAGE {} min, {} apps", report.total_ms / 60_000, report.apps.len());
            if self.log_once(line) {
                hub.phone_media(phone_id, "play_pause");
                hub.phone_media(phone_id, "mute");
            }
        }
        if let Some(call) = &overview.last_call {
            self.log_once(format!("LAST_CALL {} {}", call.state, call.number.clone().unwrap_or_default()));
        }
        let sms = hub.sms(phone_id);
        if sms.loaded && !sms.loading {
            let contacts = hub.contacts(phone_id).list;
            let names = crate::phonedata::names_by_number(&contacts);
            let threads = crate::phonedata::threads(&sms.messages);
            let top = threads.first().map(|t| {
                crate::phonedata::name_for(&names, &t.address).unwrap_or_else(|| t.address.clone())
            });
            self.log_once(format!(
                "SMS_LOADED {} in {} threads, newest with {}",
                sms.messages.len(),
                threads.len(),
                top.unwrap_or_default()
            ));
        }
        for sent in &sms.sent {
            if let Some(ok) = sent.ok {
                self.log_once(format!(
                    "SMS_SENT {} to {} {}",
                    ok,
                    sent.address,
                    sent.error.clone().unwrap_or_default()
                ));
            }
        }
        let contacts = hub.contacts(phone_id);
        if contacts.loaded && !contacts.loading {
            let found = crate::phonedata::search(&contacts.list, "0812")
                .first()
                .map(|c| c.name.clone())
                .unwrap_or_default();
            self.log_once(format!(
                "CONTACTS_LOADED {}, 0812 finds {}",
                contacts.list.len(),
                found
            ));
        }
        let gallery = hub.gallery(phone_id);
        if !gallery.loading && !gallery.items.is_empty() {
            let line = format!(
                "GALLERY_LOADED {}, end {}, newest {}",
                gallery.items.len(),
                gallery.end,
                gallery.items[0].name
            );
            if self.log_once(line) {
                hub.download_gallery(phone_id, &[gallery.items[0].id]);
            }
        }
        let folder = hub.phone_folder(phone_id);
        if !folder.loading && !folder.entries.is_empty() {
            let names: Vec<&str> = folder.entries.iter().map(|e| e.name.as_str()).collect();
            if self.log_once(format!(
                "FOLDER_LOADED /{} {}",
                folder.folder,
                names.join(",")
            )) {
                hub.download_phone_files(phone_id, &["Download/catatan.txt".to_string()]);
            }
        }
        if let Some(error) = folder.error {
            self.log_once(format!("FOLDER_ERROR {error}"));
        }
        if let Some(error) = hub.video(phone_id, VideoKind::Camera).and_then(|v| v.error) {
            self.log_once(format!("CAMERA_ERROR {error}"));
        }
    }
}

impl HubEvents for Printer {
    fn changed(&self) {
        let Some(hub) = self.hub.get().and_then(|w| w.upgrade()) else {
            return;
        };
        if let Some(pairing) = hub.pairing() {
            if !pairing.code.is_empty() {
                log::info!("PAIRING_CODE {} for {}", pairing.code, pairing.phone_name);
            }
        }
        if let Some(code) = &self.type_code {
            match hub.pairing() {
                Some(pairing) if pairing.typing && !pairing.sent && !pairing.outdated => {
                    hub.submit_code(code)
                }
                Some(_) => {}
                None => {
                    let waiting = hub
                        .phones()
                        .into_iter()
                        .find(|p| p.is_computer() && p.connected && !p.paired);
                    if let Some(computer) =
                        waiting.filter(|c| self.asked.lock().unwrap().insert(c.id.clone()))
                    {
                        hub.request_pairing(&computer.id);
                    }
                }
            }
        }
        for phone in hub.phones().into_iter().filter(|p| p.paired && p.connected) {
            let first = self.sent.lock().unwrap().insert(phone.id.clone());
            if first {
                log::info!(
                    "{} {}",
                    if phone.is_computer() {
                        "COMPUTER_READY"
                    } else {
                        "PHONE_READY"
                    },
                    phone.name
                );
                if let Some(path) = &self.send_on_connect {
                    hub.send_file(&phone.id, path.clone());
                    hub.send_clipboard("dari-pc-rust");
                }
                if self.phone_data && !phone.is_computer() {
                    hub.load_sms(&phone.id);
                    hub.load_contacts(&phone.id);
                    hub.send_sms(&phone.id, "081234567890", "halo dari pc");
                    hub.load_gallery(&phone.id, true);
                    hub.open_phone_folder(&phone.id, "", None);
                    hub.request_video(&phone.id, VideoKind::Screen);
                    hub.request_video(&phone.id, VideoKind::Camera);
                    if hub.commands.list().is_empty() {
                        let _ = hub.commands.add("Halo", "echo halo-perintah");
                    }
                    hub.allow_commands(&phone.id, true);
                    hub.allow_terminal(&phone.id, true);
                }
                if let Some(png) = self
                    .send_image
                    .as_ref()
                    .filter(|_| phone.is_computer())
                    .and_then(|p| std::fs::read(p).ok())
                {
                    hub.send_clipboard_image(png);
                    hub.ring(&phone.id, true);
                }
            }
        }
        if self.phone_data {
            for phone in hub
                .phones()
                .into_iter()
                .filter(|p| p.paired && !p.is_computer())
            {
                self.log_phone_data(&hub, &phone.id);
            }
        }
        for transfer in hub
            .transfers
            .list()
            .into_iter()
            .filter(|t| t.status != crate::transfers::Status::Active)
            .take(1)
        {
            log::debug!(
                "TRANSFER {} {:?} {}",
                transfer.name,
                transfer.status,
                transfer.detail.unwrap_or_default()
            );
        }
    }

    fn clipboard(&self, text: &str, from: &str) -> bool {
        log::info!("CLIPBOARD {} from {}", text, crate::net::short(from));
        true
    }

    fn ring(&self, on: bool, from: &str) {
        log::info!("RING {} from {}", on, crate::net::short(from));
    }

    fn notification(&self, item: &crate::proto::NotificationItem, _from: &str) {
        log::info!(
            "NOTIFICATION {}: {}",
            item.app,
            item.title.as_deref().unwrap_or("")
        );
    }

    fn call(&self, call: &crate::proto::CallEvent, _from: &str) {
        log::info!(
            "CALL {} {}",
            call.state,
            call.number.as_deref().unwrap_or("?")
        );
    }

    fn clipboard_image(&self, png: Vec<u8>, from: &str) {
        log::info!(
            "CLIPBOARD_IMAGE_SET {} from {}",
            png.len(),
            crate::net::short(from)
        );
    }

    fn video_frame(&self, phone: &str, kind: VideoKind) {
        let Some(hub) = self.hub.get().and_then(|w| w.upgrade()) else {
            return;
        };
        let Some(video) = hub.video(phone, kind) else {
            return;
        };
        let bytes = video.frame.as_ref().map_or(0, |f| f.len());
        // The first picture of the screen: tap it, press Back, type, and stop.
        if self.log_once(
            format!(
                "{kind:?}_FRAME {}x{} {} bytes",
                video.width, video.height, bytes
            )
            .to_uppercase(),
        ) && self.phone_data
            && kind == VideoKind::Screen
        {
            let event = |kind: &str| crate::proto::ControlEvent {
                kind: kind.into(),
                x: Some(0.25),
                y: Some(1.5),
                ..Default::default()
            };
            hub.control(phone, &event("down"));
            hub.control(phone, &event("up"));
            hub.control(
                phone,
                &crate::proto::ControlEvent {
                    kind: "key".into(),
                    key: Some("back".into()),
                    ..Default::default()
                },
            );
            hub.control(
                phone,
                &crate::proto::ControlEvent {
                    kind: "key".into(),
                    key: Some("power".into()),
                    ..Default::default()
                },
            );
            hub.control(
                phone,
                &crate::proto::ControlEvent {
                    kind: "text".into(),
                    text: Some("halo".into()),
                    ..Default::default()
                },
            );
            // Game keys: a finger down, moved, and up; a finger that isn't 0 to 9 isn't sent.
            let finger = |kind: &str, x: f32, y: f32, key: &str| crate::proto::ControlEvent {
                kind: kind.into(),
                x: Some(x),
                y: Some(y),
                key: Some(key.into()),
                text: None,
            };
            hub.control(phone, &finger("tdown", 0.3, 0.6, "x"));
            hub.control(phone, &finger("tdown", 0.3, 0.6, "0"));
            hub.control(phone, &finger("tmove", 0.35, 0.55, "0"));
            hub.control(phone, &finger("tup", 0.35, 0.55, "0"));
            hub.stop_video(phone, kind);
        }
    }

    fn input(&self, event: &crate::input::InputEvent, _from: &str) {
        let what = match event.kind.as_str() {
            "text" => event.text.clone().unwrap_or_default(),
            "key" => event.key.clone().unwrap_or_default(),
            "shortcut" => {
                let key = event.key.clone().unwrap_or_default();
                let pc = crate::input::pc_shortcut(&key, cfg!(windows))
                    .unwrap_or_else(|| "nothing".into());
                format!("{key} as {pc}")
            }
            "click" => event.button.clone().unwrap_or_default(),
            _ => format!("{:?} {:?}", event.dx, event.dy),
        };
        log::info!("INPUT {} {what}", event.kind);
    }

    fn terminal_opened(&self, from: &str) {
        log::info!("TERMINAL_NOTICE {}", crate::net::short(from));
    }

    fn scan_saved(&self, path: &std::path::Path, _from: &str) {
        log::info!(
            "SCAN_SAVED {}",
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        );
    }

    fn media(&self, media: crate::input::Media, _from: &str) {
        log::info!("MEDIA {media:?}");
    }

    fn screen_refusal(&self) -> Option<String> {
        (!self.phone_data).then(|| crate::screenout::NO_SCREEN.into())
    }

    fn screen_source(&self) -> Result<Box<dyn crate::screenout::ScreenSource>, String> {
        if self.phone_data {
            Ok(Box::new(TestScreen {
                start: std::time::Instant::now(),
            }))
        } else {
            Err(crate::screenout::NO_SCREEN.into())
        }
    }

    fn screen_pointer(&self, kind: &str, x: i32, y: i32, _from: &str) {
        log::info!("SCREEN_POINTER {kind} {x} {y}");
    }

    fn sound_refusal(&self) -> Option<String> {
        (!self.phone_data).then(|| crate::soundout::NO_SOUND.into())
    }

    fn sound_source(&self) -> Result<Box<dyn crate::soundout::SoundSource>, String> {
        if self.phone_data {
            Ok(Box::new(TestTone::default()))
        } else {
            Err(crate::soundout::NO_SOUND.into())
        }
    }

    fn sound_heard(&self, from: &str) {
        log::info!("SOUND_HEARD {}", crate::net::short(from));
    }

    fn screen_viewed(&self, from: &str) {
        log::info!("SCREEN_VIEWED {}", crate::net::short(from));
    }

    fn sms(&self, items: &[crate::proto::SmsItem], _from: &str) {
        for item in items {
            log::info!("SMS_NEW from {}: {}", item.address, item.body);
        }
    }
}

/// Debug builds' interop test: a 440 Hz tone, 40 ms at a time, as a recording would come.
#[derive(Default)]
struct TestTone {
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl crate::soundout::SoundSource for TestTone {
    fn start(&mut self, sink: crate::soundout::PcmSink) -> Result<(), String> {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.stop = Some(stop.clone());
        std::thread::spawn(move || {
            let mut converter = crate::soundout::Converter::new(48_000, 1).expect("rate");
            let mut at = 0u64;
            let mut pcm = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let tone: Vec<f32> = (0..1920)
                    .map(|i| {
                        ((at + i) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3
                    })
                    .collect();
                at += 1920;
                pcm.clear();
                converter.feed(&tone, &mut pcm);
                sink.pcm(&pcm);
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
        });
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Debug builds' interop test: two made-up displays whose picture changes four times a second.
struct TestScreen {
    start: std::time::Instant,
}

impl crate::screenout::ScreenSource for TestScreen {
    fn displays(&mut self) -> Vec<crate::screenout::Display> {
        let display = |name: &str, main, x, width, height| crate::screenout::Display {
            id: crate::screenout::display_id(name),
            name: format!("{name} ({width}×{height})"),
            main,
            x,
            y: 0,
            width,
            height,
        };
        vec![
            display("Test 1", true, 0, 1280, 720),
            display("Test 2", false, 1280, 800, 600),
        ]
    }

    fn grab(
        &mut self,
        display: &crate::screenout::Display,
        max_long: u32,
    ) -> Option<crate::screenout::Picture> {
        let (width, height) =
            crate::screenout::fit(display.width as u32, display.height as u32, max_long);
        let shade = (self.start.elapsed().as_millis() / 250 % 200) as u8;
        let mut picture = crate::screenout::Picture {
            width,
            height,
            rgb: vec![shade; width as usize * height as usize * 3],
        };
        crate::screenout::draw_pointer(&mut picture, width as f64 / 2.0, height as f64 / 2.0);
        Some(picture)
    }
}

pub fn run() -> anyhow::Result<()> {
    let data_dir = platform::data_dir();
    crate::logging::init(Some(data_dir.join("dysklink.log")));
    let test = cfg!(debug_assertions);
    let events = Arc::new(Printer {
        hub: OnceLock::new(),
        send_on_connect: std::env::var("DYSKLINK_TEST_SEND_FILE")
            .ok()
            .filter(|_| test)
            .map(Into::into),
        sent: Default::default(),
        type_code: std::env::var("DYSKLINK_TEST_TYPE_CODE")
            .ok()
            .filter(|_| test),
        send_image: std::env::var("DYSKLINK_TEST_SEND_IMAGE")
            .ok()
            .filter(|_| test)
            .map(Into::into),
        asked: Default::default(),
        phone_data: test && std::env::var("DYSKLINK_TEST_PHONE_DATA").as_deref() == Ok("1"),
        logged: Default::default(),
    });
    let settings = crate::settings::Settings::load(data_dir.join("settings.properties"));
    let computers = settings.bool("computers", false)
        || std::env::var("DYSKLINK_COMPUTERS").as_deref() == Ok("1");
    let config = HubConfig {
        data_dir: data_dir.clone(),
        downloads: Box::new(platform::downloads_dir),
        scans: Box::new(platform::scans_dir),
        port: platform::port(),
        name: platform::device_name(),
        model: platform::model(),
        platform: platform::protocol_name(),
        fixed_code: std::env::var("DYSKLINK_TEST_CODE").ok().filter(|_| test),
        totp_vault: Some(if test {
            crate::authenticator::test_vault(&data_dir)
        } else {
            crate::authenticator::default_vault(&data_dir)
        }),
    };
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let hub = Hub::new(config, events.clone())?;
        let _ = events.hub.set(Arc::downgrade(&hub));
        // Nothing is pressed here; the interop test checks that input from a paired phone comes through.
        if events.phone_data {
            hub.set_control(true, true);
            hub.set_screen_out(true);
            hub.set_sound_out(true);
        }
        hub.start().await?;
        log::info!(
            "DyskLink {} headless, ID {}, data in {}",
            platform::VERSION,
            hub.device_id,
            data_dir.display()
        );
        let advertiser = if std::env::var("DYSKLINK_NO_MDNS").is_ok() {
            None
        } else {
            crate::mdns::Advertiser::start(
                &hub.name,
                hub.bound().map_or(platform::port(), |a| a.port()),
                &hub.device_id,
                &hub.platform,
            )
            .map_err(|e| log::warn!("Can't announce on the network: {e}"))
            .ok()
        };
        if computers {
            hub.set_computers_enabled(true);
            if let Some(advertiser) = &advertiser {
                let (found, lost) = (Arc::downgrade(&hub), Arc::downgrade(&hub));
                let browsing = advertiser.browse(
                    &hub.device_id,
                    move |id, host, port| {
                        if let Some(hub) = found.upgrade() {
                            hub.computer_found(id, host, port);
                        }
                    },
                    move |id| {
                        if let Some(hub) = lost.upgrade() {
                            hub.computer_lost(id);
                        }
                    },
                );
                if let Err(error) = browsing {
                    log::warn!("Can't look for other computers: {error}");
                }
            }
            // Debug builds only: a computer at a fixed address, as the sync test runs one on this machine.
            if let Some((host, port)) = std::env::var("DYSKLINK_TEST_DIAL")
                .ok()
                .filter(|_| test)
                .and_then(|a| {
                    let (host, port) = a.rsplit_once(':')?;
                    Some((host.to_string(), port.parse::<u16>().ok()?))
                })
            {
                hub.dial_computer(&host, port, None);
            }
        }
        tokio::signal::ctrl_c().await?;
        if let Some(advertiser) = advertiser {
            advertiser.stop();
        }
        hub.shutdown();
        Ok(())
    })
}
