//! DyskLink for Windows and Linux: the computer side of the DyskLink protocol (see `docs/PROTOCOL.md` in
//! dysklink-mac). Phones dial this computer, pair by typing the code shown here, and then share the clipboard and
//! files over TLS on the local network.

pub mod authenticator;
pub mod care;
pub mod cliphistory;
pub mod autostart;
pub mod commands;
pub mod cpace;
pub mod frames;
pub mod gamekeys;
pub mod headless;
pub mod hints;
pub mod hub;
pub mod identity;
pub mod input;
pub mod island;
pub mod keylock;
pub mod launcher;
pub mod logging;
pub mod mdns;
pub mod net;
pub mod notch;
pub mod pairing;
pub mod pcbattery;
pub mod phoneinfo;
pub mod phonedata;
pub mod phonesound;
pub mod platform;
pub mod proto;
pub mod screenout;
pub mod settings;
pub mod shared;
pub mod soundout;
pub mod tidy;
pub mod terminal;
pub mod transfers;
pub mod traymenu;
pub mod updates;
pub mod usb;

/// Lowercase hex, as device IDs and file hashes are written.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// SHA-256 in lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

/// Milliseconds since 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
