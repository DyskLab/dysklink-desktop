//! Limits on guessing the 6-digit code, and the showing side's CPace state for the code on screen. The same rules as
//! `PairingGuard.kt` and `ShowerSlot` in the Kotlin core, and the Mac.

use crate::cpace::pake::{Shower, NONCE_BYTES};
use crate::proto::PakeMessage;
use std::collections::HashMap;

pub const MAX_ATTEMPTS: u32 = 5;
pub const FIRST_COOLDOWN_MS: i64 = 60_000;
pub const MAX_COOLDOWN_MS: i64 = 60 * 60_000;
const FORGET_MS: i64 = 24 * 60 * 60_000;
const MAX_PEERS: usize = 1_000;
/// The first protocol version that pairs with CPace.
pub const PAKE_SINCE: i32 = 3;

/// A random code, shown here.
pub fn new_code() -> String {
    // Values from the last partial block of a million are drawn again, so every code is equally likely.
    loop {
        let value = u32::from_le_bytes(crate::cpace::random_bytes());
        if value < 4_294_000_000 {
            return format!("{:06}", value % 1_000_000);
        }
    }
}

pub fn update_message(name: &str) -> String {
    format!("Update DyskLink on {name} to pair.")
}

#[derive(Default, Clone)]
struct Strikes {
    wrong: u32,
    lockouts: u32,
    until: i64,
    last: i64,
}

/// After [MAX_ATTEMPTS] wrong codes from one device, that device waits 60 seconds, doubling each time up to an hour.
/// All devices together have the same limit, because a new certificate is a new device ID and costs nothing.
#[derive(Default)]
pub struct PairingGuard {
    peers: HashMap<String, Strikes>,
    everyone: Strikes,
}

pub fn cooldown_ms(lockouts: u32) -> i64 {
    (FIRST_COOLDOWN_MS << lockouts.min(10)).min(MAX_COOLDOWN_MS)
}

pub fn wait_message(wait_ms: i64) -> String {
    let minutes = ((wait_ms + 59_999) / 60_000).max(1);
    format!(
        "Too many wrong codes. Try pairing again in {minutes} minute{}.",
        if minutes == 1 { "" } else { "s" }
    )
}

impl PairingGuard {
    pub fn wait_ms(&self, peer: &str, now: i64) -> i64 {
        let until = self
            .peers
            .get(peer)
            .map_or(0, |s| s.until)
            .max(self.everyone.until);
        (until - now).max(0)
    }

    /// Counts a wrong code. True when pairing is now locked, so the code on screen must be closed.
    pub fn wrong(&mut self, peer: &str, now: i64) -> bool {
        if self.peers.len() > MAX_PEERS {
            self.peers
                .retain(|_, s| now - s.last <= FORGET_MS && s.until >= now);
        }
        let one = strike(self.peers.entry(peer.to_string()).or_default(), now);
        let all = strike(&mut self.everyone, now);
        one || all
    }

    pub fn succeeded(&mut self, peer: &str) {
        self.peers.remove(peer);
        self.everyone.wrong = 0;
    }
}

fn strike(s: &mut Strikes, now: i64) -> bool {
    if now - s.last > FORGET_MS {
        s.wrong = 0;
        s.lockouts = 0;
    }
    s.last = now;
    s.wrong += 1;
    if s.wrong < MAX_ATTEMPTS {
        return false;
    }
    s.wrong = 0;
    s.until = now + cooldown_ms(s.lockouts);
    s.lockouts += 1;
    true
}

/// The showing side's CPace state for one code on screen. A `pair.request` with a new nonce only gets a new share
/// after a counted wrong code from that peer, or once every [RENEW_MS]; other requests are ignored, so a peer can't
/// make this side do the math for every request it sends.
#[derive(Default)]
pub struct ShowerSlot {
    pub shower: Option<Shower>,
    nonce_t: Option<[u8; NONCE_BYTES]>,
    built_at: i64,
    renewable: bool,
}

pub const RENEW_MS: i64 = 2_000;

pub enum Renewal {
    /// The same request again, or a new one that was allowed: send this `pair.pake`.
    Send(PakeMessage),
    /// Too soon.
    Ignore,
}

impl ShowerSlot {
    /// The first share for a new code. Drops whatever was there.
    pub fn start(
        &mut self,
        code: &str,
        nonce: [u8; NONCE_BYTES],
        ci: &[u8],
        now: i64,
    ) -> PakeMessage {
        self.clear();
        self.build(code, nonce, ci, now)
    }

    /// A `pair.request` with [nonce] while [code] shows.
    pub fn renew(&mut self, code: &str, nonce: [u8; NONCE_BYTES], ci: &[u8], now: i64) -> Renewal {
        if let (Some(current), Some(shower)) = (&self.nonce_t, &self.shower) {
            if crate::cpace::equal(current, &nonce) && shower.same_request(&nonce) {
                return Renewal::Send(shower.message());
            }
        }
        if !self.renewable && now - self.built_at < RENEW_MS {
            return Renewal::Ignore;
        }
        Renewal::Send(self.build(code, nonce, ci, now))
    }

    fn build(&mut self, code: &str, nonce: [u8; NONCE_BYTES], ci: &[u8], now: i64) -> PakeMessage {
        let shower = Shower::new(code, nonce, ci);
        let message = shower.message();
        self.shower = Some(shower);
        self.nonce_t = Some(nonce);
        self.built_at = now;
        self.renewable = false;
        message
    }

    /// A wrong code was counted: the next new nonce may have a fresh share.
    pub fn wrong_code(&mut self) {
        self.renewable = true;
    }

    pub fn clear(&mut self) {
        self.shower = None;
        self.nonce_t = None;
        self.renewable = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_wrong_codes_lock_one_device_then_longer() {
        let mut guard = PairingGuard::default();
        for _ in 0..4 {
            assert!(!guard.wrong("a", 1_000));
        }
        assert!(guard.wrong("a", 1_000));
        assert_eq!(guard.wait_ms("a", 1_000), 60_000);
        assert_eq!(cooldown_ms(1), 120_000);
        assert_eq!(cooldown_ms(20), MAX_COOLDOWN_MS);
        assert_eq!(
            wait_message(60_000),
            "Too many wrong codes. Try pairing again in 1 minute."
        );
        assert_eq!(
            wait_message(61_000),
            "Too many wrong codes. Try pairing again in 2 minutes."
        );
    }

    #[test]
    fn many_devices_together_lock_everyone() {
        let mut guard = PairingGuard::default();
        for i in 0..4 {
            assert!(!guard.wrong(&format!("d{i}"), 0));
        }
        assert!(guard.wrong("d9", 0));
        assert!(guard.wait_ms("someone-else", 0) > 0);
    }

    #[test]
    fn codes_have_six_digits() {
        for _ in 0..100 {
            let code = new_code();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn a_new_request_waits_unless_a_code_was_wrong() {
        let mut slot = ShowerSlot::default();
        let ci = b"ci";
        slot.start("123456", [1; 16], ci, 0);
        assert!(matches!(
            slot.renew("123456", [1; 16], ci, 10),
            Renewal::Send(_)
        ));
        assert!(matches!(
            slot.renew("123456", [2; 16], ci, 10),
            Renewal::Ignore
        ));
        slot.wrong_code();
        assert!(matches!(
            slot.renew("123456", [2; 16], ci, 10),
            Renewal::Send(_)
        ));
        assert!(matches!(
            slot.renew("123456", [3; 16], ci, 3_000),
            Renewal::Send(_)
        ));
    }
}
