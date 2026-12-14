//! The Authenticator page: accounts and their codes, adding by link, secret, or QR picture, syncing with the paired
//! phones, Macs, and PCs that turned it on, removing a lost device, and password-protected backups.
//!
//! The rules are in `dysklink::authenticator`; this only shows them and answers the page.

use super::{AppWindow, AuthData, AuthDevice, AuthRow, Ui};
use dysklink::authenticator::{self as auth, Book, Entry};
use dysklink::hub::Hub;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The codes of a 6 or 8 digit account in two halves, as authenticators show them.
fn grouped(code: &str) -> String {
    let half = code.len() / 2;
    if code.len() < 6 {
        return code.to_string();
    }
    format!("{} {}", &code[..half], &code[half..])
}

fn kind(platform: &str) -> &'static str {
    match platform {
        "macos" => "Mac",
        "windows" => "Windows PC",
        "linux" => "Linux PC",
        _ => "Phone",
    }
}

/// What to do when the keyring can't keep the key: a line the user can act on.
fn vault_hint(error: &str) -> String {
    let fix = if cfg!(windows) {
        "Sign in to Windows with your account (the codes are protected by it), then try again."
    } else {
        "Install and unlock a Secret Service such as GNOME Keyring or KeePassXC (for example: sudo apt install gnome-keyring), sign in again, and restart DyskLink."
    };
    format!("{error} {fix}")
}

/// Copies the authenticator into the page.
pub fn show(window: &AppWindow, hub: &Hub) {
    let data = window.global::<AuthData>();
    let book = &hub.totp;
    let state = book.state();
    let now = auth::now_ms();

    let rows: Vec<AuthRow> = state
        .live()
        .iter()
        .map(|a| {
            let left = auth::seconds_left(a.period, now);
            let code = auth::account_code(a, now);
            AuthRow {
                id: a.id.clone().into(),
                title: a.title().into(),
                name: if a.issuer.is_empty() {
                    "".into()
                } else {
                    a.name.clone().into()
                },
                code: grouped(&code).into(),
                left: left as i32,
                fraction: left as f32 / a.period as f32,
            }
        })
        .collect();
    data.set_summary(
        match rows.len() {
            0 => "Two-factor codes".to_string(),
            1 => "1 account".to_string(),
            n => format!("{n} accounts"),
        }
        .into(),
    );
    data.set_rows(ModelRc::new(VecModel::from(rows)));

    let connected = book.connected();
    let mut devices: Vec<AuthDevice> = Vec::new();
    for (id, peer) in &state.peers {
        let removed = state.devices.iter().any(|d| &d.id == id && d.removed);
        let status = if removed {
            "Removed"
        } else if !connected.contains(id) {
            "Not connected"
        } else if !peer.on {
            "Sync is off there"
        } else if !state.on {
            "Waiting for you to turn sync on"
        } else {
            "Syncing"
        };
        devices.push(AuthDevice {
            id: id.clone().into(),
            name: peer.name.clone().into(),
            kind: kind(&peer.platform).into(),
            connected: connected.contains(id),
            status: status.into(),
            removed,
        });
    }
    // A device that was removed and has since been unpaired still shows, so it can be allowed again.
    for record in state
        .devices
        .iter()
        .filter(|d| d.removed && !state.peers.contains_key(&d.id))
    {
        devices.push(AuthDevice {
            id: record.id.clone().into(),
            name: if record.name.is_empty() {
                "Unknown device".into()
            } else {
                record.name.clone().into()
            },
            kind: "Device".into(),
            connected: false,
            status: "Removed".into(),
            removed: true,
        });
    }
    devices.sort_by_key(|d| d.name.to_lowercase());
    data.set_devices(ModelRc::new(VecModel::from(devices)));

    data.set_sync_on(state.on);
    data.set_removed(book.removed());
    let removed_by = state.removed_by.as_deref().map(|by| {
        state
            .peers
            .get(by)
            .map(|p| p.name.clone())
            .or_else(|| {
                state
                    .devices
                    .iter()
                    .find(|d| d.id == by)
                    .map(|d| d.name.clone())
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Another device".to_string())
    });
    data.set_removed_by(removed_by.unwrap_or_default().into());
    data.set_vault_error(
        book.vault_error()
            .map(|e| vault_hint(&e))
            .unwrap_or_default()
            .into(),
    );
}

fn say(window: &AppWindow, text: &str, error: bool) {
    let data = window.global::<AuthData>();
    data.set_message(text.into());
    data.set_message_is_error(error);
}

fn say_backup(window: &AppWindow, text: &str, error: bool) {
    let data = window.global::<AuthData>();
    data.set_backup_message(text.into());
    data.set_backup_is_error(error);
}

/// Wires the page to the hub's authenticator and starts the one-second timer for the codes.
pub fn setup(window: &AppWindow, hub: &Arc<Hub>, ui: &Arc<Ui>) {
    let data = window.global::<AuthData>();

    // Every change, from here or from a device that synced, shows on the page. Queued: it may be called while the
    // hub holds its lock.
    {
        let (h, w) = (Arc::downgrade(hub), window.as_weak());
        hub.totp.set_on_change(move || {
            let (h, w) = (h.clone(), w.clone());
            let _ = slint::invoke_from_event_loop(move || {
                if let (Some(h), Some(w)) = (h.upgrade(), w.upgrade()) {
                    show(&w, &h);
                }
            });
        });
    }

    // Runs a change made here: what it decides to send goes out, and the page shows the result.
    let send = {
        let (h, w) = (Arc::downgrade(hub), window.as_weak());
        move |f: &dyn Fn(&Book) -> auth::Outgoing| {
            let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
                return;
            };
            let out = f(&hub.totp);
            hub.totp_send(out);
            show(&w, &hub);
        }
    };

    // Saves entries read from somewhere and says how it went.
    let add_entries = {
        let (h, w) = (Arc::downgrade(hub), window.as_weak());
        move |parsed: auth::Parsed| {
            let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
                return false;
            };
            if let Some(error) = &parsed.error {
                say(&w, error, true);
                return false;
            }
            let (added, out) = hub.totp.add(&parsed.entries);
            hub.totp_send(out);
            let mut text = match (added, parsed.entries.len()) {
                (0, _) => "Those accounts are already here.".to_string(),
                (1, _) => "Added 1 account.".to_string(),
                (n, _) => format!("Added {n} accounts."),
            };
            if parsed.skipped > 0 {
                text.push_str(&format!(
                    " {} couldn't be used (counter-based or unsupported).",
                    parsed.skipped
                ));
            }
            say(&w, &text, false);
            show(&w, &hub);
            added > 0
        }
    };

    let (a, w) = (add_entries.clone(), window.as_weak());
    data.on_add(move || {
        let Some(w) = w.upgrade() else { return };
        let d = w.global::<AuthData>();
        let parsed = auth::parse(&d.get_add_text(), &d.get_add_issuer(), &d.get_add_name());
        if a(parsed) {
            d.set_add_text("".into());
            d.set_add_issuer("".into());
            d.set_add_name("".into());
        }
    });

    let (a, w) = (add_entries.clone(), window.as_weak());
    data.on_add_from_picture(move || {
        let (a, w) = (a.clone(), w.clone());
        std::thread::spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .set_title("Choose a picture with a QR code")
                .add_filter("Picture", &["png", "jpg", "jpeg"])
                .pick_file()
            else {
                return;
            };
            let result = match std::fs::metadata(&path) {
                Ok(m) if m.len() > 20_000_000 => Err("That picture is too big.".to_string()),
                _ => std::fs::read(&path)
                    .map_err(|e| format!("Couldn't read the picture: {e}"))
                    .and_then(|bytes| qr_text(&bytes)),
            };
            let _ = slint::invoke_from_event_loop(move || match result {
                Ok(text) => {
                    a(auth::parse(&text, "", ""));
                }
                Err(error) => {
                    if let Some(w) = w.upgrade() {
                        say(&w, &error, true);
                    }
                }
            });
        });
    });

    let (a, w) = (add_entries, window.as_weak());
    data.on_add_from_clipboard(move || {
        let Some(w) = w.upgrade() else { return };
        let image = arboard::Clipboard::new().and_then(|mut board| board.get_image());
        match image {
            Ok(image) => match qr_in_rgba(image.width, image.height, &image.bytes) {
                Some(text) => {
                    a(auth::parse(&text, "", ""));
                }
                None => say(&w, "No QR code found in the picture on the clipboard.", true),
            },
            Err(_) => say(&w, "There's no picture on the clipboard. Take a screenshot of the QR code, then try again.", true),
        }
    });

    let (h, u, w) = (Arc::downgrade(hub), Arc::downgrade(ui), window.as_weak());
    data.on_copy(move |id| {
        let (Some(hub), Some(ui), Some(w)) = (h.upgrade(), u.upgrade(), w.upgrade()) else {
            return;
        };
        let Some(account) = hub
            .totp
            .state()
            .live()
            .into_iter()
            .find(|a| a.id == id.as_str())
        else {
            return;
        };
        let code = auth::account_code(&account, auth::now_ms());
        // Through the app's own clipboard path, which marks it as set here: the clipboard sync doesn't send it on.
        if ui.set_clipboard(&code) {
            say(
                &w,
                &format!(
                    "Copied the code for {}. It isn't sent to your other devices.",
                    account.title()
                ),
                false,
            );
        } else {
            say(&w, "Couldn't reach the clipboard.", true);
        }
    });

    let s = send.clone();
    data.on_delete(move |id| {
        s(&|b: &Book| b.delete(&id));
    });
    let (s, w) = (send.clone(), window.as_weak());
    data.on_rename(move |id| {
        let Some(w) = w.upgrade() else { return };
        let d = w.global::<AuthData>();
        let (issuer, name) = (
            d.get_rename_issuer().to_string(),
            d.get_rename_name().to_string(),
        );
        if auth::clean_text(&issuer).is_empty() && auth::clean_text(&name).is_empty() {
            say(&w, "Give the account a name.", true);
            return;
        }
        d.set_rename_id("".into());
        s(&|b: &Book| b.rename(&id, &issuer, &name));
    });

    let w = window.as_weak();
    data.on_sync_request(move || {
        if let Some(w) = w.upgrade() {
            w.global::<AuthData>().set_confirm_sync(true);
        }
    });
    let (s, w) = (send.clone(), window.as_weak());
    data.on_sync_confirm(move || {
        let Some(w) = w.upgrade() else { return };
        w.global::<AuthData>().set_confirm_sync(false);
        s(&|b: &Book| b.set_on(true).1);
    });
    let s = send.clone();
    data.on_sync_off(move || {
        s(&|b: &Book| b.set_on(false).1);
    });
    let (s, w) = (send.clone(), window.as_weak());
    data.on_remove_device(move |id| {
        let Some(w) = w.upgrade() else { return };
        let d = w.global::<AuthData>();
        let name = d.get_confirm_remove_name().to_string();
        d.set_confirm_remove_id("".into());
        d.set_confirm_remove_name("".into());
        s(&|b: &Book| b.set_removed(&id, &name, true));
    });
    let (s, h) = (send, Arc::downgrade(hub));
    data.on_allow_device(move |id| {
        let Some(hub) = h.upgrade() else { return };
        let state = hub.totp.state();
        let name = state
            .peers
            .get(id.as_str())
            .map(|p| p.name.clone())
            .or_else(|| {
                state
                    .devices
                    .iter()
                    .find(|d| d.id == id.as_str())
                    .map(|d| d.name.clone())
            })
            .unwrap_or_default();
        s(&|b: &Book| b.set_removed(&id, &name, false));
    });

    let (h, w) = (Arc::downgrade(hub), window.as_weak());
    data.on_export_backup(move || {
        let (Some(hub), Some(win)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let password = win.global::<AuthData>().get_backup_password().to_string();
        let entries: Vec<Entry> = hub.totp.state().live().iter().map(|a| a.entry()).collect();
        let w = w.clone();
        std::thread::spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .set_title("Save the authenticator backup")
                .set_file_name(format!("DyskLink-authenticator.{}", auth::BACKUP_EXTENSION))
                .add_filter("DyskLink authenticator backup", &[auth::BACKUP_EXTENSION])
                .save_file()
            else {
                return;
            };
            let result = auth::export_backup(&entries, &password)
                .and_then(|text| std::fs::write(&path, text).map_err(Into::into))
                .map(|_| format!("Saved {} accounts to {}.", entries.len(), path.display()))
                .map_err(|e| format!("Couldn't save the backup: {e}"));
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = w.upgrade() {
                    match result {
                        Ok(text) => say_backup(&w, &text, false),
                        Err(text) => say_backup(&w, &text, true),
                    }
                }
            });
        });
    });

    let (h, w) = (Arc::downgrade(hub), window.as_weak());
    data.on_import_backup(move || {
        let (Some(_), Some(win)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let password = win.global::<AuthData>().get_backup_password().to_string();
        let (h, w) = (h.clone(), w.clone());
        std::thread::spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .set_title("Choose an authenticator backup")
                .add_filter("DyskLink authenticator backup", &[auth::BACKUP_EXTENSION])
                .pick_file()
            else {
                return;
            };
            let result = match std::fs::metadata(&path) {
                Ok(m) if m.len() > 5_000_000 => {
                    Err("That file is too big for a backup.".to_string())
                }
                _ => std::fs::read_to_string(&path)
                    .map_err(|e| format!("Couldn't read the file: {e}"))
                    .and_then(|text| {
                        auth::import_backup(&text, &password).map_err(|e| e.to_string())
                    }),
            };
            let _ = slint::invoke_from_event_loop(move || {
                let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
                    return;
                };
                match result {
                    Ok(entries) => {
                        let (added, out) = hub.totp.add(&entries);
                        hub.totp_send(out);
                        say_backup(
                            &w,
                            &format!(
                                "Restored {added} of {} accounts; the rest were already here.",
                                entries.len()
                            ),
                            false,
                        );
                        w.global::<AuthData>().set_backup_password("".into());
                        show(&w, &hub);
                    }
                    Err(error) => say_backup(&w, &error, true),
                }
            });
        });
    });

    show(window, hub);
    start_timer(Arc::downgrade(hub), window.as_weak());
}

/// The codes count down on the page while the window is open.
fn start_timer(hub: Weak<Hub>, window: slint::Weak<AppWindow>) {
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            let (Some(hub), Some(w)) = (hub.upgrade(), window.upgrade()) else {
                return;
            };
            if w.window().is_visible() && w.get_auth_open() {
                show(&w, &hub);
            }
        },
    );
    std::mem::forget(timer);
}

// QR codes in pictures

/// The text of the first QR code in a PNG or JPEG file, or what to tell the user.
fn qr_text(bytes: &[u8]) -> Result<String, String> {
    let (width, height, rgba) = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let image = crate::clipimage::from_png(bytes).ok_or("That picture can't be read.")?;
        (image.width, image.height, image.bytes)
    } else {
        decode_jpeg(bytes).ok_or("That picture can't be read. Use a PNG or JPEG file.")?
    };
    qr_in_rgba(width, height, &rgba).ok_or_else(|| {
        "No QR code found in that picture. A sharper, larger picture helps.".to_string()
    })
}

fn decode_jpeg(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (width, height) = (info.width as usize, info.height as usize);
    if width * height > 64 * 1024 * 1024 {
        return None;
    }
    let rgba: Vec<u8> = match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        jpeg_decoder::PixelFormat::RGB24 => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return None,
    };
    (rgba.len() == width * height * 4).then_some((width, height, rgba))
}

/// Looks for a QR code in RGBA pixels, at full size and then shrunk, since a screenshot of a large screen makes the
/// code's modules too fine for one pass.
fn qr_in_rgba(width: usize, height: usize, rgba: &[u8]) -> Option<String> {
    if width * height * 4 != rgba.len() || width == 0 || height == 0 {
        return None;
    }
    let luma: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8)
        .collect();
    let find = |w: usize, h: usize, pixels: &[u8]| -> Option<String> {
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| pixels[y * w + x]);
        image
            .detect_grids()
            .into_iter()
            .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
    };
    if let Some(text) = find(width, height, &luma) {
        return Some(text);
    }
    for factor in [2usize, 3, 4] {
        let (w, h) = (width / factor, height / factor);
        if w < 40 || h < 40 {
            break;
        }
        let small: Vec<u8> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) * factor, (i / w) * factor);
                let mut sum = 0u32;
                for dy in 0..factor {
                    for dx in 0..factor {
                        sum += luma[(y + dy) * width + x + dx] as u32;
                    }
                }
                (sum / (factor * factor) as u32) as u8
            })
            .collect();
        if let Some(text) = find(w, h, &small) {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QR code of `text` as RGBA pixels with a quiet zone, `scale` pixels per module.
    fn picture(text: &str, scale: usize) -> (usize, usize, Vec<u8>) {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let modules = code.width();
        let side = (modules + 8) * scale;
        let colors = code.to_colors();
        let mut rgba = vec![255u8; side * side * 4];
        for y in 0..side {
            for x in 0..side {
                let (mx, my) = (x / scale, y / scale);
                if mx >= 4
                    && my >= 4
                    && mx < modules + 4
                    && my < modules + 4
                    && colors[(my - 4) * modules + (mx - 4)] == qrcode::Color::Dark
                {
                    let at = (y * side + x) * 4;
                    rgba[at..at + 3].fill(0);
                }
            }
        }
        (side, side, rgba)
    }

    #[test]
    fn finds_the_link_in_a_qr_picture() {
        let link = "otpauth://totp/GitHub:me?secret=JBSWY3DPEHPK3PXP&issuer=GitHub";
        let (w, h, rgba) = picture(link, 4);
        assert_eq!(qr_in_rgba(w, h, &rgba).as_deref(), Some(link));
        // Fine modules, as in a screenshot of a large screen, are found after shrinking.
        let (w, h, rgba) = picture(link, 8);
        assert_eq!(qr_in_rgba(w, h, &rgba).as_deref(), Some(link));
        let png = crate::clipimage::to_png(w, h, &rgba).unwrap();
        assert_eq!(qr_text(&png).as_deref(), Ok(link));
        assert!(qr_in_rgba(60, 60, &vec![255u8; 60 * 60 * 4]).is_none());
        assert!(qr_text(b"not a picture").is_err());
    }

    #[test]
    fn codes_are_shown_in_two_halves() {
        assert_eq!(grouped("123456"), "123 456");
        assert_eq!(grouped("12345678"), "1234 5678");
        assert_eq!(grouped(""), "");
    }
}
