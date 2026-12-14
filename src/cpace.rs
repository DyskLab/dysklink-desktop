//! CPace (draft-irtf-cfrg-cpace) with X25519, Elligator 2, and SHA-512: the "CPace255" suite, and pairing version 3
//! built on it. The same math as `Cpace.kt` in dysklink-android and `Cpace.swift` in dysklink-mac; the tests check
//! the draft's vectors and the fixed values all three apps must produce.

use crate::proto::{b64_decode, b64_encode, PakeMessage};
use ring::rand::SecureRandom;

pub const DSI: &[u8] = b"CPace255";
/// SHA-512's input block size.
const S_IN_BYTES: usize = 128;
pub const POINT_BYTES: usize = 32;

/// The length in LEB128, then the bytes.
pub fn prepend_len(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 3);
    let mut length = data.len();
    loop {
        out.push(if length < 128 {
            length as u8
        } else {
            (length as u8 & 0x7f) | 0x80
        });
        length >>= 7;
        if length == 0 {
            break;
        }
    }
    out.extend_from_slice(data);
    out
}

pub fn lv_cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().flat_map(|p| prepend_len(p)).collect()
}

pub fn generator_string(dsi: &[u8], prs: &[u8], ci: &[u8], sid: &[u8]) -> Vec<u8> {
    let zpad = S_IN_BYTES.saturating_sub(1 + prepend_len(prs).len() + prepend_len(dsi).len());
    lv_cat(&[dsi, prs, &vec![0u8; zpad], ci, sid])
}

fn sha512(data: &[u8]) -> [u8; 64] {
    let mut out = [0u8; 64];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA512, data).as_ref());
    out
}

/// The generator for this code, channel, and session, as a u coordinate.
pub fn calculate_generator(prs: &[u8], ci: &[u8], sid: &[u8]) -> [u8; 32] {
    let gen_str = generator_string(DSI, prs, ci, sid);
    let hash = sha512(&gen_str);
    let mut u = [0u8; 32];
    u.copy_from_slice(&hash[..32]);
    field::pack(&field::elligator2(&field::unpack(&u)))
}

/// RFC 9380 map_to_curve_elligator2 on a u decoded as RFC 7748 does (bit 255 ignored), encoded canonically.
pub fn elligator2(u: &[u8; 32]) -> [u8; 32] {
    field::pack(&field::elligator2(&field::unpack(u)))
}

/// RFC 7748 X25519. All zeros out means a low-order point, which callers must treat as failure.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    field::scalar_mult(scalar, point)
}

/// Compares without stopping at the first difference, so the time taken says nothing about where they differ.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn is_identity(point: &[u8]) -> bool {
    point.iter().fold(0u8, |acc, b| acc | b) == 0
}

pub fn transcript_ir(ya: &[u8], ad_a: &[u8], yb: &[u8], ad_b: &[u8]) -> Vec<u8> {
    let mut out = lv_cat(&[ya, ad_a]);
    out.extend(lv_cat(&[yb, ad_b]));
    out
}

/// ISK = SHA-512(lv_cat(DSI || "_ISK", sid, K) || transcript_ir(Ya, ADa, Yb, ADb)).
pub fn isk(sid: &[u8], k: &[u8], ya: &[u8], ad_a: &[u8], yb: &[u8], ad_b: &[u8]) -> [u8; 64] {
    let label = [DSI, b"_ISK"].concat();
    let mut input = lv_cat(&[&label, sid, k]);
    input.extend(transcript_ir(ya, ad_a, yb, ad_b));
    sha512(&input)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    ring::rand::SystemRandom::new()
        .fill(&mut out)
        .expect("system random");
    out
}

/// Pairing version 3: CPace on the typed code, bound to both TLS certificates. T types the code and sent
/// `pair.request`, S shows it. S is CPace's A (sends Ya first), T is B. ADa and ADb are empty.
pub mod pake {
    use super::*;

    pub const VERSION: i32 = 1;
    pub const NONCE_BYTES: usize = 16;
    pub const CONFIRM_BYTES: usize = 32;
    const CHANNEL_LABEL: &[u8] = b"dysklink-pair-v3";
    const CONFIRM_T: &[u8] = b"dysklink-confirm-T";
    const CONFIRM_S: &[u8] = b"dysklink-confirm-S";

    /// CI from the fingerprints (lowercase hex, as device IDs are) each side sees on this connection.
    pub fn channel(typing_fingerprint: &str, showing_fingerprint: &str) -> Vec<u8> {
        lv_cat(&[
            CHANNEL_LABEL,
            typing_fingerprint.as_bytes(),
            showing_fingerprint.as_bytes(),
        ])
    }

    fn confirm(isk: &[u8], label: &[u8]) -> [u8; CONFIRM_BYTES] {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA512, isk);
        let tag = ring::hmac::sign(&key, label);
        let mut out = [0u8; CONFIRM_BYTES];
        out.copy_from_slice(&tag.as_ref()[..CONFIRM_BYTES]);
        out
    }

    pub fn confirm_t(isk: &[u8]) -> [u8; CONFIRM_BYTES] {
        confirm(isk, CONFIRM_T)
    }

    pub fn confirm_s(isk: &[u8]) -> [u8; CONFIRM_BYTES] {
        confirm(isk, CONFIRM_S)
    }

    /// None unless it's base64 of exactly N bytes.
    pub fn decode<const N: usize>(text: Option<&str>) -> Option<[u8; N]> {
        b64_decode(text?)?.try_into().ok()
    }

    /// What `pair.request` must carry; anything else is an older app.
    pub fn request_nonce(pake: Option<&PakeMessage>) -> Option<[u8; NONCE_BYTES]> {
        let pake = pake.filter(|p| p.v == VERSION)?;
        decode(pake.nonce.as_deref())
    }

    fn equal(a: &[u8], b: &[u8]) -> bool {
        super::equal(a, b)
    }

    /// The showing side. Keeps ya and Ya for as long as its code shows, so the same code can be typed again.
    pub struct Shower {
        nonce_t: [u8; NONCE_BYTES],
        pub nonce_s: [u8; NONCE_BYTES],
        ya: [u8; 32],
        sid: Vec<u8>,
        pub ya_public: [u8; 32],
    }

    impl Shower {
        pub fn new(code: &str, nonce_t: [u8; NONCE_BYTES], ci: &[u8]) -> Self {
            Self::with(code, nonce_t, ci, random_bytes(), random_bytes())
        }

        pub fn with(
            code: &str,
            nonce_t: [u8; NONCE_BYTES],
            ci: &[u8],
            nonce_s: [u8; NONCE_BYTES],
            ya: [u8; 32],
        ) -> Self {
            let sid = [nonce_t.as_slice(), nonce_s.as_slice()].concat();
            let g = calculate_generator(code.as_bytes(), ci, &sid);
            let ya_public = x25519(&ya, &g);
            Shower {
                nonce_t,
                nonce_s,
                ya,
                sid,
                ya_public,
            }
        }

        pub fn same_request(&self, nonce: &[u8]) -> bool {
            equal(nonce, &self.nonce_t)
        }

        /// `pair.pake`: nonceS and Ya.
        pub fn message(&self) -> PakeMessage {
            PakeMessage {
                v: VERSION,
                nonce: Some(b64_encode(&self.nonce_s)),
                y: Some(b64_encode(&self.ya_public)),
                confirm: None,
            }
        }

        /// Checks T's `pair.accept`. The reply to send when confirmT is right, None for a wrong code or bad point.
        pub fn check(&self, accept: &PakeMessage) -> Option<PakeMessage> {
            if accept.v != VERSION {
                return None;
            }
            let yb: [u8; 32] = decode(accept.y.as_deref())?;
            let confirm: [u8; CONFIRM_BYTES] = decode(accept.confirm.as_deref())?;
            let k = x25519(&self.ya, &yb);
            if is_identity(&k) {
                return None;
            }
            let isk = isk(&self.sid, &k, &self.ya_public, &[], &yb, &[]);
            if !equal(&confirm_t(&isk), &confirm) {
                return None;
            }
            Some(PakeMessage {
                v: VERSION,
                nonce: None,
                y: None,
                confirm: Some(b64_encode(&confirm_s(&isk))),
            })
        }
    }

    impl Drop for Shower {
        fn drop(&mut self) {
            self.ya.fill(0);
        }
    }

    /// The typing side. A fresh yb for every code typed.
    pub struct Typer {
        pub nonce_t: [u8; NONCE_BYTES],
        nonce_s: Option<[u8; NONCE_BYTES]>,
        ya: Option<[u8; 32]>,
        expected_confirm: Option<[u8; CONFIRM_BYTES]>,
    }

    impl Default for Typer {
        fn default() -> Self {
            Self::new(random_bytes())
        }
    }

    impl Typer {
        pub fn new(nonce_t: [u8; NONCE_BYTES]) -> Self {
            Typer {
                nonce_t,
                nonce_s: None,
                ya: None,
                expected_confirm: None,
            }
        }

        /// For `pair.request`.
        pub fn request(&self) -> PakeMessage {
            PakeMessage {
                v: VERSION,
                nonce: Some(b64_encode(&self.nonce_t)),
                y: None,
                confirm: None,
            }
        }

        pub fn ready(&self) -> bool {
            self.ya.is_some()
        }

        /// Takes S's `pair.pake`. False if it isn't valid.
        pub fn received(&mut self, pake: Option<&PakeMessage>) -> bool {
            let Some(pake) = pake.filter(|p| p.v == VERSION) else {
                return false;
            };
            let (Some(nonce), Some(point)) = (
                decode::<NONCE_BYTES>(pake.nonce.as_deref()),
                decode::<32>(pake.y.as_deref()),
            ) else {
                return false;
            };
            self.nonce_s = Some(nonce);
            self.ya = Some(point);
            self.expected_confirm = None;
            true
        }

        /// The `pair.accept` for this code, or None when S's Ya is missing or a low-order point.
        pub fn answer(&mut self, code: &str, ci: &[u8]) -> Option<PakeMessage> {
            self.answer_with(code, ci, random_bytes())
        }

        pub fn answer_with(
            &mut self,
            code: &str,
            ci: &[u8],
            mut yb: [u8; 32],
        ) -> Option<PakeMessage> {
            let nonce_s = self.nonce_s?;
            let ya = self.ya?;
            let sid = [self.nonce_t.as_slice(), nonce_s.as_slice()].concat();
            let g = calculate_generator(code.as_bytes(), ci, &sid);
            let yb_public = x25519(&yb, &g);
            let k = x25519(&yb, &ya);
            yb.fill(0);
            if is_identity(&k) {
                return None;
            }
            let isk = isk(&sid, &k, &ya, &[], &yb_public, &[]);
            self.expected_confirm = Some(confirm_s(&isk));
            Some(PakeMessage {
                v: VERSION,
                nonce: None,
                y: Some(b64_encode(&yb_public)),
                confirm: Some(b64_encode(&confirm_t(&isk))),
            })
        }

        /// True only for S's `pair.accept` with the right confirmS for the last code sent.
        pub fn confirms(&self, accept: Option<&PakeMessage>) -> bool {
            let Some(expected) = self.expected_confirm else {
                return false;
            };
            let Some(accept) = accept.filter(|a| a.v == VERSION) else {
                return false;
            };
            decode::<CONFIRM_BYTES>(accept.confirm.as_deref()).is_some_and(|c| equal(&expected, &c))
        }

        /// A wrong code: the next try starts again.
        pub fn wrong_code(&mut self) {
            self.expected_confirm = None;
        }
    }
}

/// GF(2^255 - 19) in 16 signed limbs of 16 bits, the TweetNaCl layout (as `Field25519` in the Kotlin core). No branch
/// or memory index depends on a secret value: selection is by mask, and the only branches are on loop counters and
/// public exponents.
pub(crate) mod field {
    pub type Fe = [i64; 16];

    const A24: Fe = [0xdb41, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    const ZERO: Fe = [0; 16];

    pub const fn small(value: i64) -> Fe {
        let mut o = [0i64; 16];
        o[0] = value & 0xffff;
        o[1] = (value >> 16) & 0xffff;
        o
    }

    const CURVE_A: Fe = small(486662);
    const ONE: Fe = small(1);

    /// (p - 1) / 2 = 2^254 - 10, little-endian. A public constant.
    fn legendre() -> [u8; 32] {
        let mut e = [0xffu8; 32];
        e[0] = 0xf6;
        e[31] = 0x3f;
        e
    }

    /// RFC 7748 decoding: little-endian, bit 255 ignored. Values from p up reduce later.
    pub fn unpack(bytes: &[u8; 32]) -> Fe {
        let mut o = [0i64; 16];
        for i in 0..16 {
            o[i] = bytes[2 * i] as i64 + ((bytes[2 * i + 1] as i64) << 8);
        }
        o[15] &= 0x7fff;
        o
    }

    pub fn carry(o: &mut Fe) {
        for i in 0..16 {
            o[i] += 1 << 16;
            let c = o[i] >> 16;
            // 2^256 = 38 mod p. The branch is on the index, not the value.
            if i < 15 {
                o[i + 1] += c - 1;
            } else {
                o[0] += 38 * (c - 1);
            }
            o[i] -= c << 16;
        }
    }

    /// Swaps p and q when bit is 1, leaves them when it's 0, without branching on it.
    pub fn swap(p: &mut Fe, q: &mut Fe, bit: i64) {
        let mask = -(bit & 1);
        for i in 0..16 {
            let t = mask & (p[i] ^ q[i]);
            p[i] ^= t;
            q[i] ^= t;
        }
    }

    /// b when bit is 1, otherwise a, without branching on it.
    pub fn select(a: &Fe, b: &Fe, bit: i64) -> Fe {
        let mask = -(bit & 1);
        let mut o = [0i64; 16];
        for i in 0..16 {
            o[i] = a[i] ^ (mask & (a[i] ^ b[i]));
        }
        o
    }

    /// The canonical encoding, fully reduced mod p.
    pub fn pack(n: &Fe) -> [u8; 32] {
        let mut t = *n;
        let mut m = [0i64; 16];
        carry(&mut t);
        carry(&mut t);
        carry(&mut t);
        for _ in 0..2 {
            m[0] = t[0] - 0xffed;
            for i in 1..15 {
                m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
                m[i - 1] &= 0xffff;
            }
            m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
            let borrow = (m[15] >> 16) & 1;
            m[14] &= 0xffff;
            // No borrow: t was at least p, so keep t - p.
            swap(&mut t, &mut m, 1 - borrow);
        }
        let mut out = [0u8; 32];
        for i in 0..16 {
            out[2 * i] = (t[i] & 0xff) as u8;
            out[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
        }
        out
    }

    pub fn add(a: &Fe, b: &Fe) -> Fe {
        let mut o = [0i64; 16];
        for i in 0..16 {
            o[i] = a[i] + b[i];
        }
        o
    }

    pub fn sub(a: &Fe, b: &Fe) -> Fe {
        let mut o = [0i64; 16];
        for i in 0..16 {
            o[i] = a[i] - b[i];
        }
        o
    }

    pub fn mul(a: &Fe, b: &Fe) -> Fe {
        let mut t = [0i64; 31];
        for i in 0..16 {
            for j in 0..16 {
                t[i + j] += a[i] * b[j];
            }
        }
        for i in 0..15 {
            t[i] += 38 * t[i + 16];
        }
        let mut o = [0i64; 16];
        o.copy_from_slice(&t[..16]);
        carry(&mut o);
        carry(&mut o);
        o
    }

    pub fn square(a: &Fe) -> Fe {
        mul(a, a)
    }

    /// x to a public exponent, 32 little-endian bytes; branching on its bits reveals nothing secret.
    pub fn power(x: &Fe, exponent: &[u8; 32], top_bit: usize) -> Fe {
        let mut result = ONE;
        for bit in (0..=top_bit).rev() {
            result = square(&result);
            if (exponent[bit / 8] >> (bit % 8)) & 1 == 1 {
                result = mul(&result, x);
            }
        }
        result
    }

    /// The inverse, and 0 for 0 (inv0 in RFC 9380): x^(p - 2).
    pub fn invert(x: &Fe) -> Fe {
        let mut c = *x;
        for a in (0..=253).rev() {
            c = square(&c);
            if a != 2 && a != 4 {
                c = mul(&c, x);
            }
        }
        c
    }

    /// 1 for zero, else 0, without branching.
    pub fn is_zero(x: &Fe) -> i64 {
        let d = pack(x).iter().fold(0i64, |acc, b| acc | *b as i64);
        ((d - 1) >> 63) & 1
    }

    /// 1 when the two have the same value mod p, else 0.
    pub fn equal(a: &Fe, b: &Fe) -> i64 {
        let (x, y) = (pack(a), pack(b));
        let d = x
            .iter()
            .zip(y.iter())
            .fold(0i64, |acc, (p, q)| acc | (p ^ q) as i64);
        ((d - 1) >> 63) & 1
    }

    /// 1 when x is a square in the field, 0 included (is_square in RFC 9380), else 0.
    pub fn is_square(x: &Fe) -> i64 {
        let l = power(x, &legendre(), 253);
        is_zero(&l) | equal(&l, &ONE)
    }

    /// RFC 9380 map_to_curve_elligator2 for Curve25519 (J = 486662, K = 1, Z = 2), x only, branch-free.
    pub fn elligator2(u: &Fe) -> Fe {
        let mut t = square(u);
        t = add(&t, &t); // Z u^2 with Z = 2
        t = add(&t, &ONE);
        carry(&mut t);
        let mut x1 = invert(&t);
        let mut minus_a = sub(&ZERO, &CURVE_A);
        carry(&mut minus_a);
        x1 = mul(&x1, &minus_a);
        let chosen = select(&x1, &minus_a, is_zero(&x1));
        // x^3 + A x^2 + x = ((x + A) x + 1) x
        let mut gx = add(&chosen, &CURVE_A);
        gx = mul(&gx, &chosen);
        gx = add(&gx, &ONE);
        gx = mul(&gx, &chosen);
        let mut x2 = sub(&ZERO, &chosen);
        x2 = sub(&x2, &CURVE_A);
        carry(&mut x2);
        carry(&mut x2);
        select(&x2, &chosen, is_square(&gx))
    }

    /// RFC 7748 X25519 with a constant-time ladder (TweetNaCl's crypto_scalarmult).
    pub fn scalar_mult(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
        let mut z = *scalar;
        z[0] &= 248;
        z[31] = (z[31] & 127) | 64;
        let x = unpack(point);
        let mut a = ONE;
        let mut b = x;
        let mut c = ZERO;
        let mut d = ONE;
        let mut e;
        let mut f;
        for i in (0..=254).rev() {
            let r = ((z[i >> 3] >> (i & 7)) & 1) as i64;
            swap(&mut a, &mut b, r);
            swap(&mut c, &mut d, r);
            e = add(&a, &c);
            a = sub(&a, &c);
            c = add(&b, &d);
            b = sub(&b, &d);
            d = square(&e);
            f = square(&a);
            a = mul(&c, &a);
            c = mul(&b, &e);
            e = add(&a, &c);
            a = sub(&a, &c);
            b = square(&a);
            c = sub(&d, &f);
            a = mul(&c, &A24);
            a = add(&a, &d);
            c = mul(&c, &a);
            a = mul(&d, &f);
            d = mul(&b, &x);
            b = square(&e);
            swap(&mut a, &mut b, r);
            swap(&mut c, &mut d, r);
        }
        let inverse = invert(&c);
        let out = pack(&mul(&a, &inverse));
        z.fill(0);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::pake::{Shower, Typer};
    use super::*;
    use crate::hex;

    fn unhex<const N: usize>(text: &str) -> [u8; N] {
        let bytes: Vec<u8> = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect();
        bytes.try_into().unwrap()
    }

    fn unhex_vec(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn string_functions_match_the_draft() {
        assert_eq!(hex(&prepend_len(&[])), "00");
        assert_eq!(hex(&prepend_len(b"1234")), "0431323334");
        assert_eq!(hex(&prepend_len(&[0u8; 127])[..1]), "7f");
        assert_eq!(hex(&prepend_len(&[0u8; 128])[..2]), "8001");
        assert_eq!(
            hex(&lv_cat(&[b"1234", b"5", b"", b"678"])),
            "043132333401350003363738"
        );
        assert_eq!(
            hex(&transcript_ir(b"123", b"PartyA", b"234", b"PartyB")),
            "03313233065061727479410332333406506172747942"
        );
    }

    #[test]
    fn draft_test_vectors() {
        let prs = b"Password";
        let ci = unhex_vec("0b415f696e69746961746f720b425f726573706f6e646572");
        let sid = unhex_vec("7e4b4791d6a8ef019b936c79fb7f2c57");
        let gen_str = generator_string(DSI, prs, &ci, &sid);
        assert_eq!(gen_str.len(), 170);
        assert_eq!(
            hex(&gen_str[..19]),
            "0843506163653235350850617373776f72646d"
        );
        let g = calculate_generator(prs, &ci, &sid);
        assert_eq!(
            hex(&g),
            "d04bf6d41f6a289632a2e929fa29bebd51092512a7829fdde7d314b62f05a73f"
        );
        let ya: [u8; 32] =
            unhex("21b4f4bd9e64ed355c3eb676a28ebedaf6d8f17bdc365995b319097153044080");
        let yb: [u8; 32] =
            unhex("848b0779ff415f0af4ea14df9dd1d3c29ac41d836c7808896c4eba19c51ac40a");
        let big_ya = x25519(&ya, &g);
        let big_yb = x25519(&yb, &g);
        assert_eq!(
            hex(&big_ya),
            "1d13c89278cdadd826f6d8d7f887701430f8380ddc17611cdd6dc989ce0c9f32"
        );
        assert_eq!(
            hex(&big_yb),
            "248cccf6d5cdc3646f0ad593f9e6cef4e69d4945f8372e623512ecea32185623"
        );
        let k = x25519(&ya, &big_yb);
        assert_eq!(k, x25519(&yb, &big_ya));
        assert_eq!(
            hex(&k),
            "5b067effbdc0b2a0e1d907b21ebb25cfedb96a852179a847c37e43ee71322c6b"
        );
        assert_eq!(
            hex(&isk(&sid, &k, &big_ya, b"ADa", &big_yb, b"ADb")),
            "6e19b875f7a561d6b3ca3dbb9ef42ac55de3e717881018204b8922b4d5e53bb2aa82c300bea7b65d2b671da71922ddf6472301b79bc270adfa8bf413285f2263"
        );
    }

    #[test]
    fn low_order_points_give_the_neutral_element() {
        let s: [u8; 32] = unhex("af46e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449aff");
        let cases: [(&str, Option<&str>); 12] = [
            (
                "0000000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
            (
                "0100000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
            (
                "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
                None,
            ),
            (
                "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
                None,
            ),
            (
                "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "daffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("d8e2c776bbacd510d09fd9278b7edcd25fc5ae9adfba3b6e040e8d3b71b21806"),
            ),
            (
                "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "dbffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("c85c655ebe8be44ba9c0ffde69f2fe10194458d137f09bbff725ce58803cdb38"),
            ),
            (
                "d9ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("db64dafa9b8fdd136914e61461935fe92aa372cb056314e1231bc4ec12417456"),
            ),
            (
                "cdeb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b880",
                Some("e062dcd5376d58297be2618c7498f55baa07d7e03184e8aada20bca28888bf7a"),
            ),
            (
                "4c9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f11d7",
                Some("993c6ad11c4c29da9a56f7691fd0ff8d732e49de6250b6c2e80003ff4629a175"),
            ),
        ];
        for (u, q) in cases {
            let out = x25519(&s, &unhex(u));
            match q {
                None => assert!(is_identity(&out), "u={u}"),
                Some(q) => assert_eq!(hex(&out), q, "u={u}"),
            }
        }
    }

    #[test]
    fn rfc7748_vectors() {
        let k: [u8; 32] = unhex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u: [u8; 32] = unhex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        assert_eq!(
            hex(&x25519(&k, &u)),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );
        let mut kk: [u8; 32] =
            unhex("0900000000000000000000000000000000000000000000000000000000000000");
        let mut uu = kk;
        for i in 1..=1000 {
            let next = x25519(&kk, &uu);
            uu = kk;
            kk = next;
            if i == 1 {
                assert_eq!(
                    hex(&kk),
                    "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079"
                );
            }
        }
        assert_eq!(
            hex(&kk),
            "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51"
        );
    }

    /// The same fixed inputs as `Cpace.selfTest` on the Mac and `CpaceTest.matchesTheMacImplementation` on Android.
    #[test]
    fn matches_the_mac_and_android() {
        let nonce_t: [u8; 16] = std::array::from_fn(|i| i as u8);
        let nonce_s: [u8; 16] = std::array::from_fn(|i| (i + 16) as u8);
        let ya: [u8; 32] = std::array::from_fn(|i| (i + 32) as u8);
        let yb: [u8; 32] = std::array::from_fn(|i| (i + 64) as u8);
        let ci = pake::channel(&"ab".repeat(32), &"cd".repeat(32));
        let shower = Shower::with("123456", nonce_t, &ci, nonce_s, ya);
        assert_eq!(
            hex(&shower.ya_public),
            "8c989051b56d84665212c5560f098d75bc34f4a6ae2b9f6cf234c867ddc4884a"
        );
        let mut typer = Typer::new(nonce_t);
        assert!(typer.received(Some(&shower.message())));
        let accept = typer.answer_with("123456", &ci, yb).unwrap();
        assert_eq!(
            hex(&pake::decode::<32>(accept.y.as_deref()).unwrap()),
            "f13ef81a083b9ac532e99f3d6b4f3ffd3066b569b583f14fd2ddeceb8acd9a58"
        );
        assert_eq!(
            hex(&pake::decode::<32>(accept.confirm.as_deref()).unwrap()),
            "1ef6ce4bac0cc89dade05defb21f9327de2966f9d1dcf42f6e7c9e96223d6a7c"
        );
        let reply = shower.check(&accept).unwrap();
        assert_eq!(
            hex(&pake::decode::<32>(reply.confirm.as_deref()).unwrap()),
            "98e16d6a01ecef6c8cb0a650ca813027d4d405bc23b0af5a1b2efdf541a3b39f"
        );
        assert!(typer.confirms(Some(&reply)));
        let sid = [nonce_t.as_slice(), nonce_s.as_slice()].concat();
        let g = calculate_generator(b"123456", &ci, &sid);
        assert_eq!(
            hex(&g),
            "596bf2b3635255f8ddad24bcca56d5466c83731d14569819aa6c55757f612937"
        );
        let k = x25519(&ya, &x25519(&yb, &g));
        assert_eq!(
            hex(&k),
            "54d8ecaaafded0a9aac8db60d07cd9e1fc04a3985fbe96abc8b82af420f2ef59"
        );
    }

    fn exchange(show: &str, typed: &str, typer_ci: &[u8], shower_ci: &[u8]) -> bool {
        let mut typer = Typer::default();
        let nonce = pake::request_nonce(Some(&typer.request())).unwrap();
        let shower = Shower::new(show, nonce, shower_ci);
        assert!(typer.received(Some(&shower.message())));
        let accept = typer.answer(typed, typer_ci).unwrap();
        shower
            .check(&accept)
            .is_some_and(|reply| typer.confirms(Some(&reply)))
    }

    #[test]
    fn right_code_pairs_and_wrong_code_does_not() {
        let ci = pake::channel("aa", "bb");
        assert!(exchange("123456", "123456", &ci, &ci));
        assert!(!exchange("123456", "123457", &ci, &ci));
    }

    #[test]
    fn a_device_in_the_middle_cant_relay() {
        assert!(!exchange(
            "123456",
            "123456",
            &pake::channel("phone", "attacker"),
            &pake::channel("attacker", "pc")
        ));
    }

    #[test]
    fn low_order_shares_are_refused() {
        let ci = pake::channel("aa", "bb");
        let mut typer = Typer::default();
        let shower = Shower::new(
            "123456",
            pake::request_nonce(Some(&typer.request())).unwrap(),
            &ci,
        );
        let zero = b64_encode(&[0u8; 32]);
        let confirm = Some(b64_encode(&[0u8; 32]));
        assert!(shower
            .check(&PakeMessage {
                v: 1,
                nonce: None,
                y: Some(zero.clone()),
                confirm: confirm.clone()
            })
            .is_none());
        assert!(typer.received(Some(&PakeMessage {
            v: 1,
            nonce: Some(b64_encode(&[0u8; 16])),
            y: Some(zero.clone()),
            confirm: None
        })));
        assert!(typer.answer("123456", &ci).is_none());
        assert!(!typer.received(Some(&PakeMessage {
            v: 2,
            nonce: Some(b64_encode(&[0u8; 16])),
            y: Some(zero),
            confirm: None
        })));
        assert!(pake::request_nonce(None).is_none());
    }
}
