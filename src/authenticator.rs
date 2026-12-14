//! The authenticator: two-factor codes (TOTP, RFC 6238) kept on every paired device that turns on "Sync
//! authenticator codes". The rules are in "Authenticator" in mac/docs/PROTOCOL.md and follow Authenticator.kt in the
//! Android core, so a change here goes there too.

use anyhow::{anyhow, bail, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ring::{aead, hmac, pbkdf2, rand::SecureRandom};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock};

pub const MAX_RECORDS: usize = 2000;
pub const MAX_TEXT: usize = 100;
pub const MIN_SECRET: usize = 8;
pub const MAX_SECRET: usize = 256;
pub const ALGORITHMS: [&str; 3] = ["SHA1", "SHA256", "SHA512"];
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
pub const BACKUP_FORMAT: &str = "dysklink-authenticator";
pub const BACKUP_ITERATIONS: u32 = 310_000;
pub const BACKUP_EXTENSION: &str = "dysklink-2fa";

fn d_algorithm() -> String {
    "SHA1".into()
}
fn d_digits() -> u32 {
    6
}
fn d_period() -> u32 {
    30
}

/// One account. A deleted one is a tombstone with an empty secret, issuer, and name.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default = "d_algorithm")]
    pub algorithm: String,
    #[serde(default = "d_digits")]
    pub digits: u32,
    #[serde(default = "d_period")]
    pub period: u32,
    #[serde(default)]
    pub updated: i64,
    #[serde(default)]
    pub deleted: bool,
}

impl std::fmt::Debug for Account {
    // Never the secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Account({}, deleted={})", self.id, self.deleted)
    }
}

impl Account {
    /// What the list shows: the issuer, or the name when there's no issuer.
    pub fn title(&self) -> &str {
        if self.issuer.is_empty() {
            &self.name
        } else {
            &self.issuer
        }
    }

    fn tie_key(&self) -> String {
        [
            self.issuer.as_str(),
            &self.name,
            &self.secret,
            &self.algorithm,
            &self.digits.to_string(),
            &self.period.to_string(),
        ]
        .join("\n")
    }

    pub fn entry(&self) -> Entry {
        Entry {
            issuer: self.issuer.clone(),
            name: self.name.clone(),
            secret: self.secret.clone(),
            algorithm: self.algorithm.clone(),
            digits: self.digits,
            period: self.period,
        }
    }
}

/// "Remove from authenticator sync" or "Allow again", written by device `by` about device `id`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub updated: i64,
    #[serde(default)]
    pub by: String,
}

/// The content of `totp.sync`.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncMsg {
    pub on: bool,
    #[serde(default)]
    pub devices: Vec<Device>,
    pub accounts: Option<Vec<Account>>,
}

impl std::fmt::Debug for SyncMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Sync(on={}, devices={}, accounts={:?})",
            self.on,
            self.devices.len(),
            self.accounts.as_ref().map(Vec::len)
        )
    }
}

/// What one account needs before it gets an ID.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub name: String,
    pub secret: String,
    #[serde(default = "d_algorithm")]
    pub algorithm: String,
    #[serde(default = "d_digits")]
    pub digits: u32,
    #[serde(default = "d_period")]
    pub period: u32,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Entry({}, {})", self.issuer, self.name)
    }
}

impl Entry {
    pub fn new(issuer: &str, name: &str, secret: &str) -> Entry {
        Entry {
            issuer: issuer.into(),
            name: name.into(),
            secret: secret.into(),
            algorithm: d_algorithm(),
            digits: 6,
            period: 30,
        }
    }
}

/// Accounts read from text, how many were left out, and why nothing could be read.
#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub entries: Vec<Entry>,
    pub skipped: usize,
    pub error: Option<String>,
}

impl Parsed {
    fn failed(error: &str) -> Parsed {
        Parsed {
            error: Some(error.into()),
            ..Parsed::default()
        }
    }
}

// Codes

/// The code at [time_ms], or an empty string when the secret can't be read.
pub fn code(secret: &str, algorithm: &str, digits: u32, period: u32, time_ms: i64) -> String {
    let Some(key) = base32_decode(secret).filter(|k| !k.is_empty()) else {
        return String::new();
    };
    if period == 0 {
        return String::new();
    }
    let algo = match algorithm {
        "SHA256" => hmac::HMAC_SHA256,
        "SHA512" => hmac::HMAC_SHA512,
        _ => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
    };
    let counter = (time_ms / 1000).div_euclid(period as i64) as u64;
    let hash = hmac::sign(&hmac::Key::new(algo, &key), &counter.to_be_bytes());
    let hash = hash.as_ref();
    let offset = (hash[hash.len() - 1] & 0x0f) as usize;
    let binary = u32::from_be_bytes([
        hash[offset],
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]) & 0x7fff_ffff;
    let modulus = 10u64.pow(digits.min(9));
    format!(
        "{:0width$}",
        binary as u64 % modulus,
        width = digits as usize
    )
}

/// Whole seconds until the code changes, from `period` down to 1.
pub fn seconds_left(period: u32, time_ms: i64) -> u32 {
    period - (time_ms.div_euclid(1000).rem_euclid(period as i64)) as u32
}

pub fn account_code(account: &Account, time_ms: i64) -> String {
    code(
        &account.secret,
        &account.algorithm,
        account.digits,
        account.period,
        time_ms,
    )
}

/// Upper case without spaces, dashes, or padding, or None when it isn't Base32 of a usable length.
pub fn normalize_secret(text: &str) -> Option<String> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .flat_map(char::to_uppercase)
        .collect();
    let valid = clean.len() >= MIN_SECRET
        && clean.len() <= MAX_SECRET
        && clean.bytes().all(|b| ALPHABET.contains(&b));
    valid.then_some(clean)
}

pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for c in text.chars() {
        if c == '=' || c.is_whitespace() || c == '-' {
            continue;
        }
        let value = ALPHABET
            .iter()
            .position(|b| *b as char == c.to_ascii_uppercase())? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            out.push(((buffer >> (bits - 8)) & 0xff) as u8);
            bits -= 8;
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in bytes {
        buffer = (buffer << 8) | *byte as u32;
        bits += 8;
        while bits >= 5 {
            out.push(ALPHABET[((buffer >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Trimmed to one line of at most [MAX_TEXT] characters.
pub fn clean_text(text: &str) -> String {
    let mut line = String::new();
    let mut gap = false;
    for c in text.chars() {
        if c == '\r' || c == '\n' || c == '\t' {
            gap = true;
        } else {
            if gap && !line.is_empty() {
                line.push(' ');
            }
            gap = false;
            line.push(c);
        }
    }
    line.trim().chars().take(MAX_TEXT).collect()
}

/// None when the entry can be saved, or what's wrong with it.
pub fn check(entry: &Entry) -> Option<&'static str> {
    if normalize_secret(&entry.secret).is_none() {
        Some("That secret isn't valid. It's a Base32 key of letters A to Z and digits 2 to 7.")
    } else if !ALGORITHMS.contains(&entry.algorithm.as_str()) {
        Some("Only SHA1, SHA256, and SHA512 codes are supported.")
    } else if entry.digits != 6 && entry.digits != 8 {
        Some("Only 6 or 8 digit codes are supported.")
    } else if !(15..=300).contains(&entry.period) {
        Some("The code length must be between 15 and 300 seconds.")
    } else if clean_text(&entry.issuer).is_empty() && clean_text(&entry.name).is_empty() {
        Some("Give the account a name.")
    } else {
        None
    }
}

/// Whether a record from another device follows the rules.
pub fn valid(account: &Account) -> bool {
    if account.id.is_empty() || account.id.len() > 64 {
        return false;
    }
    if account.deleted {
        return account.secret.is_empty() && account.issuer.is_empty() && account.name.is_empty();
    }
    check(&account.entry()).is_none()
        && normalize_secret(&account.secret).as_deref() == Some(account.secret.as_str())
        && account.issuer.chars().count() <= MAX_TEXT
        && account.name.chars().count() <= MAX_TEXT
}

// Reading text

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query(raw: &str) -> HashMap<String, String> {
    raw.split('&')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (!key.is_empty()).then(|| (key.to_lowercase(), percent_decode(value)))
        })
        .collect()
}

/// Accounts from an `otpauth://totp/` link, a Google Authenticator `otpauth-migration://` export, or a bare Base32
/// secret (with `issuer` and `name` from the form).
pub fn parse(text: &str, issuer: &str, name: &str) -> Parsed {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    if lower.starts_with("otpauth-migration://") {
        parse_migration(trimmed)
    } else if lower.starts_with("otpauth://") {
        parse_link(trimmed)
    } else {
        let Some(secret) = normalize_secret(trimmed) else {
            return Parsed::failed("Paste an otpauth:// link or a Base32 secret.");
        };
        let entry = Entry::new(&clean_text(issuer), &clean_text(name), &secret);
        match check(&entry) {
            Some(error) => Parsed::failed(error),
            None => Parsed {
                entries: vec![entry],
                ..Parsed::default()
            },
        }
    }
}

fn parse_link(text: &str) -> Parsed {
    let rest = &text["otpauth://".len()..];
    let (kind, rest) = rest.split_once('/').unwrap_or((rest, ""));
    match kind.to_lowercase().as_str() {
        "totp" => {}
        "hotp" => {
            return Parsed {
                skipped: 1,
                error: Some("Counter-based (HOTP) codes aren't supported.".into()),
                ..Parsed::default()
            }
        }
        _ => return Parsed::failed("That link can't be read."),
    }
    let (path, raw_query) = rest.split_once('?').unwrap_or((rest, ""));
    let params = query(raw_query);
    let label = percent_decode(path);
    let (label_issuer, account) = match label.split_once(':') {
        Some((i, a)) => (i.trim().to_string(), a.trim().to_string()),
        None => (String::new(), label.trim().to_string()),
    };
    let Some(secret) = params.get("secret").and_then(|s| normalize_secret(s)) else {
        return Parsed::failed("The link has no valid secret.");
    };
    let entry = Entry {
        issuer: clean_text(params.get("issuer").unwrap_or(&label_issuer)),
        name: clean_text(&account),
        secret,
        algorithm: params
            .get("algorithm")
            .map(|a| a.to_uppercase().replace('-', ""))
            .unwrap_or_else(d_algorithm),
        digits: params
            .get("digits")
            .and_then(|d| d.parse().ok())
            .unwrap_or(6),
        period: params
            .get("period")
            .and_then(|d| d.parse().ok())
            .unwrap_or(30),
    };
    match check(&entry) {
        Some(error) => Parsed {
            skipped: 1,
            error: Some(error.into()),
            ..Parsed::default()
        },
        None => Parsed {
            entries: vec![entry],
            ..Parsed::default()
        },
    }
}

fn parse_migration(text: &str) -> Parsed {
    let raw = text.split_once('?').map(|(_, q)| q).unwrap_or("");
    let Some(data) = query(raw).get("data").map(|d| d.replace(' ', "+")) else {
        return Parsed::failed("That export can't be read.");
    };
    let Ok(bytes) = B64
        .decode(data.trim_end_matches('='))
        .or_else(|_| B64.decode(&data))
        .or_else(|_| {
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(data.trim_end_matches('='))
        })
    else {
        return Parsed::failed("That export can't be read.");
    };
    let mut entries = Vec::new();
    let mut skipped = 0;
    let ok = proto_fields(&bytes, &mut |field, value| {
        if let (1, Field::Bytes(inner)) = (field, value) {
            match migration_entry(inner) {
                Some(entry) if check(&entry).is_none() => entries.push(entry),
                _ => skipped += 1,
            }
        }
    });
    if ok.is_none() {
        return Parsed::failed("That export can't be read.");
    }
    let error = entries
        .is_empty()
        .then(|| "The export has no time-based codes.".to_string());
    Parsed {
        entries,
        skipped,
        error,
    }
}

fn migration_entry(bytes: &[u8]) -> Option<Entry> {
    let (mut secret, mut name, mut issuer) = (Vec::new(), String::new(), String::new());
    let (mut algorithm, mut digits, mut kind) = (1u64, 1u64, 2u64);
    proto_fields(bytes, &mut |field, value| match (field, value) {
        (1, Field::Bytes(b)) => secret = b.to_vec(),
        (2, Field::Bytes(b)) => name = String::from_utf8_lossy(b).into_owned(),
        (3, Field::Bytes(b)) => issuer = String::from_utf8_lossy(b).into_owned(),
        (4, Field::Number(n)) => algorithm = n,
        (5, Field::Number(n)) => digits = n,
        (6, Field::Number(n)) => kind = n,
        _ => {}
    })?;
    if kind == 1 {
        return None;
    }
    let algorithm = match algorithm {
        0 | 1 => "SHA1",
        2 => "SHA256",
        3 => "SHA512",
        _ => return None,
    };
    let digits = match digits {
        0 | 1 => 6,
        2 => 8,
        _ => return None,
    };
    let prefix = name
        .split_once(':')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default();
    let account = if !prefix.is_empty() && (issuer.is_empty() || prefix == issuer) {
        name.split_once(':')
            .map(|(_, a)| a.trim().to_string())
            .unwrap_or_default()
    } else {
        name.clone()
    };
    Some(Entry {
        issuer: clean_text(if issuer.is_empty() { &prefix } else { &issuer }),
        name: clean_text(&account),
        secret: base32_encode(&secret),
        algorithm: algorithm.into(),
        digits,
        period: 30,
    })
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// Reads the few protobuf wire types the migration export uses. None when the bytes are damaged.
fn proto_fields<'a>(bytes: &'a [u8], each: &mut dyn FnMut(u32, Field<'a>)) -> Option<()> {
    let mut at = 0usize;
    let varint = |at: &mut usize| -> Option<u64> {
        let (mut result, mut shift) = (0u64, 0u32);
        loop {
            let byte = *bytes.get(*at)?;
            *at += 1;
            if shift >= 64 {
                return None;
            }
            result |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
        }
    };
    while at < bytes.len() {
        let tag = varint(&mut at)?;
        let field = (tag >> 3) as u32;
        match tag & 7 {
            0 => each(field, Field::Number(varint(&mut at)?)),
            2 => {
                let length = usize::try_from(varint(&mut at)?).ok()?;
                let end = at.checked_add(length).filter(|e| *e <= bytes.len())?;
                each(field, Field::Bytes(&bytes[at..end]));
                at = end;
            }
            1 => at = at.checked_add(8).filter(|e| *e <= bytes.len())?,
            5 => at = at.checked_add(4).filter(|e| *e <= bytes.len())?,
            _ => return None,
        }
    }
    Some(())
}

// Merging

/// The larger `updated` wins; on a tie a tombstone wins, then the larger of the two records as text.
pub fn wins(theirs: &Account, mine: &Account) -> bool {
    if theirs.updated != mine.updated {
        theirs.updated > mine.updated
    } else if theirs.deleted != mine.deleted {
        theirs.deleted
    } else {
        theirs.tie_key().as_bytes() > mine.tie_key().as_bytes()
    }
}

/// The merged list, or None when nothing changed.
pub fn merge_accounts(local: &[Account], incoming: &[Account]) -> Option<Vec<Account>> {
    let mut list = local.to_vec();
    let mut index: HashMap<String, usize> = list
        .iter()
        .enumerate()
        .map(|(i, a)| (a.id.clone(), i))
        .collect();
    let mut changed = false;
    for record in incoming.iter().take(MAX_RECORDS) {
        if !valid(record) {
            continue;
        }
        match index.get(&record.id) {
            Some(&i) => {
                if !wins(record, &list[i]) {
                    continue;
                }
                list[i] = record.clone();
            }
            None => {
                if list.len() >= MAX_RECORDS {
                    continue;
                }
                index.insert(record.id.clone(), list.len());
                list.push(record.clone());
            }
        }
        changed = true;
    }
    changed.then_some(list)
}

/// The merged list, or None when nothing changed. A record a device wrote about itself is skipped.
pub fn merge_devices(local: &[Device], incoming: &[Device]) -> Option<Vec<Device>> {
    let mut list = local.to_vec();
    let mut changed = false;
    for record in incoming.iter().take(MAX_RECORDS) {
        if record.id.is_empty()
            || record.by.is_empty()
            || record.by == record.id
            || record.id.len() > 64
            || record.name.chars().count() > MAX_TEXT
        {
            continue;
        }
        match list.iter().position(|d| d.id == record.id) {
            Some(i) => {
                let mine = &list[i];
                if !(record.updated > mine.updated
                    || (record.updated == mine.updated && record.removed && !mine.removed))
                {
                    continue;
                }
                list[i] = record.clone();
            }
            None => {
                if list.len() >= MAX_RECORDS {
                    continue;
                }
                list.push(record.clone());
            }
        }
        changed = true;
    }
    changed.then_some(list)
}

// The book

/// A paired device as the authenticator last heard from it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub seen: i64,
}

/// What the vault holds. `acted` is the `updated` of the last removal of this device that was acted on.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub peers: HashMap<String, Peer>,
    #[serde(default)]
    pub acted: i64,
    pub removed_by: Option<String>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "State(on={}, accounts={}, devices={})",
            self.on,
            self.accounts.len(),
            self.devices.len()
        )
    }
}

impl State {
    /// The accounts the list shows, by name.
    pub fn live(&self) -> Vec<Account> {
        let mut list: Vec<Account> = self
            .accounts
            .iter()
            .filter(|a| !a.deleted)
            .cloned()
            .collect();
        list.sort_by_key(|a| (a.title().to_lowercase(), a.name.to_lowercase()));
        list
    }
}

/// Keeps the state encrypted: the OS keyring holds the key (see [FileVault]).
pub trait Vault: Send + Sync {
    /// None when nothing was saved yet. Errors when the store can't be read.
    fn load(&self) -> Result<Option<String>>;
    fn save(&self, json: &str) -> Result<()>;
}

/// For tests, and where nothing is kept.
#[derive(Default)]
pub struct MemoryVault(pub Mutex<Option<String>>);

impl Vault for MemoryVault {
    fn load(&self) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, json: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(json.to_string());
        Ok(())
    }
}

/// Where the 32-byte key of the file comes from.
pub trait KeySource: Send + Sync {
    /// The key, made and kept on the first call.
    fn key(&self) -> Result<[u8; 32]>;
}

/// A key in a file next to the data, for the test mode only: nothing secret is tested with it.
pub struct FileKey(pub std::path::PathBuf);

impl KeySource for FileKey {
    fn key(&self) -> Result<[u8; 32]> {
        if let Ok(text) = std::fs::read_to_string(&self.0) {
            if let Some(key) = decode_key(text.trim()) {
                return Ok(key);
            }
        }
        let key = new_key()?;
        std::fs::write(&self.0, B64.encode(key))?;
        Ok(key)
    }
}

/// The key in the OS keyring: Windows Credential Manager (DPAPI) or the Secret Service.
#[cfg(all(feature = "gui", any(windows, target_os = "linux")))]
pub struct KeyringKey;

#[cfg(all(feature = "gui", any(windows, target_os = "linux")))]
impl KeySource for KeyringKey {
    fn key(&self) -> Result<[u8; 32]> {
        let entry =
            keyring::Entry::new("DyskLink", "authenticator-key").map_err(|e| anyhow!("{e}"))?;
        match entry.get_password() {
            Ok(text) => {
                decode_key(&text).ok_or_else(|| anyhow!("The key in the keyring is damaged."))
            }
            Err(keyring::Error::NoEntry) => {
                let key = new_key()?;
                entry
                    .set_password(&B64.encode(key))
                    .map_err(|e| anyhow!("{e}"))?;
                Ok(key)
            }
            Err(e) => Err(anyhow!("{e}")),
        }
    }
}

fn decode_key(text: &str) -> Option<[u8; 32]> {
    B64.decode(text).ok()?.try_into().ok()
}

fn new_key() -> Result<[u8; 32]> {
    let mut key = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| anyhow!("No random numbers."))?;
    Ok(key)
}

/// An AES-256-GCM file. The key is asked only when the file is read or written, and kept in memory after that.
pub struct FileVault {
    path: std::path::PathBuf,
    source: Box<dyn KeySource>,
    key: OnceLock<[u8; 32]>,
}

impl FileVault {
    pub fn new(path: std::path::PathBuf, source: Box<dyn KeySource>) -> FileVault {
        FileVault {
            path,
            source,
            key: OnceLock::new(),
        }
    }

    fn key(&self) -> Result<aead::LessSafeKey> {
        let bytes = match self.key.get() {
            Some(k) => *k,
            None => {
                let k = self.source.key()?;
                let _ = self.key.set(k);
                k
            }
        };
        Ok(aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, &bytes).map_err(|_| anyhow!("Bad key."))?,
        ))
    }
}

impl Vault for FileVault {
    fn load(&self) -> Result<Option<String>> {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return Ok(None);
        };
        if bytes.len() < 12 + 16 {
            bail!("The authenticator file is damaged.");
        }
        let key = self.key()?;
        let (nonce, sealed) = bytes.split_at(12);
        let mut data = sealed.to_vec();
        let plain = key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow!("Damaged."))?,
                aead::Aad::from(b"dysklink-authenticator"),
                &mut data,
            )
            .map_err(|_| {
                anyhow!("The authenticator file can't be opened with the key in the keyring.")
            })?;
        Ok(Some(String::from_utf8(plain.to_vec())?))
    }

    fn save(&self, json: &str) -> Result<()> {
        let key = self.key()?;
        let mut nonce = [0u8; 12];
        ring::rand::SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow!("No random numbers."))?;
        let mut data = json.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(b"dysklink-authenticator"),
            &mut data,
        )
        .map_err(|_| anyhow!("Couldn't encrypt."))?;
        let mut out = nonce.to_vec();
        out.extend(data);
        let temp = self.path.with_extension("tmp");
        std::fs::write(&temp, out)?;
        std::fs::rename(&temp, &self.path)?;
        Ok(())
    }
}

/// What to send: a device and its `totp.sync`.
pub type Outgoing = Vec<(String, SyncMsg)>;

#[derive(Default)]
struct Link {
    on: bool,
    sent_accounts: bool,
}

struct Inner {
    state: State,
    links: HashMap<String, Link>,
    vault_error: Option<String>,
    /// False while what's in the vault couldn't be read: nothing is saved over it until it can be.
    loaded: bool,
}

type Notify = Box<dyn Fn() + Send + Sync>;

/// The sync rules for one device. What to send comes back as a list, so the caller sends it outside its own locks.
pub struct Book {
    self_id: String,
    vault: Box<dyn Vault>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    inner: Mutex<Inner>,
    on_change: OnceLock<Notify>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Book {
    pub fn new(self_id: &str, vault: Box<dyn Vault>) -> Arc<Book> {
        Book::with_clock(self_id, vault, Box::new(now_ms))
    }

    pub fn with_clock(
        self_id: &str,
        vault: Box<dyn Vault>,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Book> {
        let (state, vault_error) = match read_vault(vault.as_ref()) {
            Ok(state) => (state.unwrap_or_default(), None),
            Err(e) => (State::default(), Some(e)),
        };
        Arc::new(Book {
            self_id: self_id.into(),
            vault,
            now,
            inner: Mutex::new(Inner {
                state,
                links: HashMap::new(),
                loaded: vault_error.is_none(),
                vault_error,
            }),
            on_change: OnceLock::new(),
        })
    }

    /// Called after every change, outside the lock. Set once.
    pub fn set_on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_change.set(Box::new(notify));
    }

    pub fn state(&self) -> State {
        self.inner.lock().unwrap().state.clone()
    }

    /// Why the vault couldn't be read or written, shown in the app. None when it works.
    pub fn vault_error(&self) -> Option<String> {
        self.inner.lock().unwrap().vault_error.clone()
    }

    pub fn connected(&self) -> Vec<String> {
        self.inner.lock().unwrap().links.keys().cloned().collect()
    }

    /// Whether another device removed this one (it can't turn sync on until it's allowed again).
    pub fn removed(&self) -> bool {
        removed_locked(&self.inner.lock().unwrap().state, &self.self_id)
    }

    pub fn is_removed(&self, peer: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .state
            .devices
            .iter()
            .any(|d| d.id == peer && d.removed)
    }

    fn change(&self, block: impl FnOnce(&mut Inner, &str, i64) -> Outgoing) -> Outgoing {
        let out;
        let changed;
        {
            let mut inner = self.inner.lock().unwrap();
            let before = inner.state.clone();
            out = block(&mut inner, &self.self_id, (self.now)());
            changed = inner.state != before;
            if changed {
                if !inner.loaded {
                    // What's in the vault couldn't be read before. Once it can, it's merged in, never written over.
                    match read_vault(self.vault.as_ref()) {
                        Ok(old) => {
                            if let Some(old) = old {
                                inner.state = merge_loaded(old, &inner.state);
                            }
                            inner.loaded = true;
                            inner.vault_error = None;
                        }
                        Err(e) => inner.vault_error = Some(e),
                    }
                }
                if inner.loaded {
                    let text = serde_json::to_string(&inner.state).unwrap_or_default();
                    inner.vault_error = self
                        .vault
                        .save(&text)
                        .err()
                        .map(|e| format!("The authenticator couldn't be saved: {e}"));
                }
            }
        }
        if changed {
            if let Some(notify) = self.on_change.get() {
                notify();
            }
        }
        out
    }

    /// A paired peer that lists `totp-sync` said hello or finished pairing.
    pub fn peer_ready(&self, peer: &str, name: &str, platform: &str) -> Outgoing {
        let peer = peer.to_string();
        self.change(|inner, me, now| {
            inner.links.insert(peer.clone(), Link::default());
            let on = inner.state.peers.get(&peer).map(|p| p.on).unwrap_or(false);
            inner.state.peers.insert(
                peer.clone(),
                Peer {
                    name: name.into(),
                    platform: platform.into(),
                    on,
                    seen: now,
                },
            );
            vec![(peer.clone(), outgoing(inner, me, &peer))]
        })
    }

    pub fn peer_gone(&self, peer: &str) {
        self.inner.lock().unwrap().links.remove(peer);
    }

    /// The peer was unpaired: it leaves the list here, and nothing else changes.
    pub fn forget(&self, peer: &str) {
        let peer = peer.to_string();
        self.change(|inner, _, _| {
            inner.links.remove(&peer);
            inner.state.peers.remove(&peer);
            Vec::new()
        });
    }

    pub fn received(&self, peer: &str, sync: SyncMsg) -> Outgoing {
        let peer = peer.to_string();
        self.change(|inner, me, now| {
            if !inner.links.contains_key(&peer)
                || inner
                    .state
                    .devices
                    .iter()
                    .any(|d| d.id == peer && d.removed)
            {
                return Vec::new();
            }
            let (was_on, sent) = {
                let link = inner.links.get_mut(&peer).unwrap();
                let was_on = link.on;
                link.on = sync.on;
                (was_on, link.sent_accounts)
            };
            if let Some(p) = inner.state.peers.get_mut(&peer) {
                if p.on != sync.on {
                    p.on = sync.on;
                    p.seen = now;
                }
            }
            let mut changed = false;
            if let Some(list) = merge_devices(&inner.state.devices, &sync.devices) {
                inner.state.devices = list;
                changed = true;
            }
            if let Some(mine) = inner.state.devices.iter().find(|d| d.id == me).cloned() {
                if mine.updated > inner.state.acted {
                    if mine.removed {
                        log::warn!("TOTP_REMOVED_FROM_SYNC");
                        inner.state.on = false;
                        inner.state.accounts.clear();
                        inner.state.removed_by = Some(mine.by.clone());
                    } else {
                        inner.state.removed_by = None;
                    }
                    inner.state.acted = mine.updated;
                    changed = true;
                }
            }
            if inner.state.on && sync.on && !removed_locked(&inner.state, me) {
                if let Some(incoming) = &sync.accounts {
                    if let Some(list) = merge_accounts(&inner.state.accounts, incoming) {
                        inner.state.accounts = list;
                        changed = true;
                    }
                }
            }
            if changed {
                broadcast(inner, me)
            } else if sync.on && (!was_on || !sent) && sends_accounts(inner, me, &peer) {
                vec![(peer.clone(), outgoing(inner, me, &peer))]
            } else {
                Vec::new()
            }
        })
    }

    /// False in the first part when this device was removed from sync by another one.
    pub fn set_on(&self, on: bool) -> (bool, Outgoing) {
        let mut ok = true;
        let out = self.change(|inner, me, _| {
            if on && removed_locked(&inner.state, me) {
                ok = false;
                return Vec::new();
            }
            if inner.state.on == on {
                return Vec::new();
            }
            inner.state.on = on;
            broadcast(inner, me)
        });
        (ok, out)
    }

    /// Adds what isn't there yet (same secret, issuer, and name). Returns how many were added.
    pub fn add(&self, entries: &[Entry]) -> (usize, Outgoing) {
        let mut added = 0;
        let out = self.change(|inner, me, now| {
            for entry in entries {
                if check(entry).is_some() {
                    continue;
                }
                let Some(secret) = normalize_secret(&entry.secret) else {
                    continue;
                };
                let (issuer, name) = (clean_text(&entry.issuer), clean_text(&entry.name));
                let exists = inner.state.accounts.iter().any(|a| {
                    !a.deleted && a.secret == secret && a.issuer == issuer && a.name == name
                });
                if exists {
                    continue;
                }
                if inner.state.accounts.len() >= MAX_RECORDS {
                    break;
                }
                inner.state.accounts.push(Account {
                    id: uuid::Uuid::new_v4().to_string(),
                    issuer,
                    name,
                    secret,
                    algorithm: entry.algorithm.clone(),
                    digits: entry.digits,
                    period: entry.period,
                    updated: now,
                    deleted: false,
                });
                added += 1;
            }
            if added == 0 {
                Vec::new()
            } else {
                broadcast(inner, me)
            }
        });
        (added, out)
    }

    pub fn rename(&self, id: &str, issuer: &str, name: &str) -> Outgoing {
        let (issuer, name) = (clean_text(issuer), clean_text(name));
        self.change(|inner, me, now| {
            let Some(account) = inner
                .state
                .accounts
                .iter_mut()
                .find(|a| a.id == id && !a.deleted)
            else {
                return Vec::new();
            };
            if (issuer.is_empty() && name.is_empty())
                || (account.issuer == issuer && account.name == name)
            {
                return Vec::new();
            }
            account.issuer = issuer;
            account.name = name;
            account.updated = now.max(account.updated + 1);
            broadcast(inner, me)
        })
    }

    pub fn delete(&self, id: &str) -> Outgoing {
        self.change(|inner, me, now| {
            let Some(account) = inner
                .state
                .accounts
                .iter_mut()
                .find(|a| a.id == id && !a.deleted)
            else {
                return Vec::new();
            };
            *account = Account {
                id: id.to_string(),
                issuer: String::new(),
                name: String::new(),
                secret: String::new(),
                algorithm: d_algorithm(),
                digits: 6,
                period: 30,
                updated: now.max(account.updated + 1),
                deleted: true,
            };
            broadcast(inner, me)
        })
    }

    /// "Remove from authenticator sync" (`removed` true) or "Allow again" for another device.
    pub fn set_removed(&self, device: &str, name: &str, removed: bool) -> Outgoing {
        let (device, name) = (device.to_string(), clean_text(name));
        self.change(|inner, me, now| {
            if device == me || device.is_empty() {
                return Vec::new();
            }
            let old = inner.state.devices.iter().find(|d| d.id == device).cloned();
            if old.as_ref().map(|d| d.removed).unwrap_or(false) == removed {
                return Vec::new();
            }
            let record = Device {
                id: device.clone(),
                name,
                removed,
                updated: now.max(old.map(|d| d.updated).unwrap_or(0) + 1),
                by: me.to_string(),
            };
            inner.state.devices.retain(|d| d.id != device);
            inner.state.devices.push(record);
            broadcast(inner, me)
        })
    }
}

fn read_vault(vault: &dyn Vault) -> std::result::Result<Option<State>, String> {
    match vault.load() {
        Ok(Some(text)) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| "The authenticator file can't be read.".to_string()),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("The authenticator couldn't be read: {e}")),
    }
}

/// What was in the vault, with what was made here since added: the newer record of each account wins.
fn merge_loaded(mut old: State, now: &State) -> State {
    if let Some(list) = merge_accounts(&old.accounts, &now.accounts) {
        old.accounts = list;
    }
    if let Some(list) = merge_devices(&old.devices, &now.devices) {
        old.devices = list;
    }
    old.peers.extend(now.peers.clone());
    old
}

fn removed_locked(state: &State, me: &str) -> bool {
    state.devices.iter().any(|d| d.id == me && d.removed)
}

fn sends_accounts(inner: &Inner, me: &str, peer: &str) -> bool {
    inner.state.on
        && !removed_locked(&inner.state, me)
        && inner.links.get(peer).map(|l| l.on).unwrap_or(false)
        && !inner
            .state
            .devices
            .iter()
            .any(|d| d.id == peer && d.removed)
}

fn outgoing(inner: &mut Inner, me: &str, peer: &str) -> SyncMsg {
    let accounts = if sends_accounts(inner, me, peer) {
        if let Some(link) = inner.links.get_mut(peer) {
            link.sent_accounts = true;
        }
        Some(inner.state.accounts.clone())
    } else {
        None
    };
    SyncMsg {
        on: inner.state.on,
        devices: inner.state.devices.clone(),
        accounts,
    }
}

fn broadcast(inner: &mut Inner, me: &str) -> Outgoing {
    let peers: Vec<String> = inner.links.keys().cloned().collect();
    peers
        .into_iter()
        .map(|p| {
            let sync = outgoing(inner, me, &p);
            (p, sync)
        })
        .collect()
}

// Backups

#[derive(Serialize, Deserialize)]
struct BackupFile {
    format: String,
    version: u32,
    kdf: String,
    iterations: u32,
    salt: String,
    nonce: String,
    data: String,
}

#[derive(Serialize, Deserialize)]
struct BackupContent {
    accounts: Vec<Entry>,
}

fn backup_key(password: &str, salt: &[u8], iterations: u32) -> Result<aead::LessSafeKey> {
    let mut key = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iterations).ok_or_else(|| anyhow!("Bad backup."))?,
        salt,
        password.as_bytes(),
        &mut key,
    );
    Ok(aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &key).map_err(|_| anyhow!("Bad key."))?,
    ))
}

/// The password-protected backup file (`.dysklink-2fa`), the same on every platform.
pub fn export_backup(entries: &[Entry], password: &str) -> Result<String> {
    let rng = ring::rand::SystemRandom::new();
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; 12]);
    rng.fill(&mut salt)
        .map_err(|_| anyhow!("No random numbers."))?;
    rng.fill(&mut nonce)
        .map_err(|_| anyhow!("No random numbers."))?;
    let key = backup_key(password, &salt, BACKUP_ITERATIONS)?;
    let mut data = serde_json::to_vec(&BackupContent {
        accounts: entries.to_vec(),
    })?;
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::empty(),
        &mut data,
    )
    .map_err(|_| anyhow!("Couldn't encrypt."))?;
    Ok(serde_json::to_string(&BackupFile {
        format: BACKUP_FORMAT.into(),
        version: 1,
        kdf: "PBKDF2-SHA256".into(),
        iterations: BACKUP_ITERATIONS,
        salt: B64.encode(salt),
        nonce: B64.encode(nonce),
        data: B64.encode(data),
    })?)
}

/// The accounts in a backup. The error is for the user.
pub fn import_backup(text: &str, password: &str) -> Result<Vec<Entry>> {
    let file: BackupFile = serde_json::from_str(text)
        .ok()
        .filter(|f: &BackupFile| f.format == BACKUP_FORMAT)
        .ok_or_else(|| anyhow!("That isn't a DyskLink authenticator backup."))?;
    if file.version != 1
        || file.kdf != "PBKDF2-SHA256"
        || file.iterations == 0
        || file.iterations > 10_000_000
    {
        bail!("This backup is from a newer version of DyskLink.");
    }
    let wrong = || anyhow!("Wrong password, or the file is damaged.");
    let salt = B64.decode(&file.salt).map_err(|_| wrong())?;
    let nonce = B64.decode(&file.nonce).map_err(|_| wrong())?;
    let mut data = B64.decode(&file.data).map_err(|_| wrong())?;
    let key = backup_key(password, &salt, file.iterations)?;
    let plain = key
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| wrong())?,
            aead::Aad::empty(),
            &mut data,
        )
        .map_err(|_| wrong())?;
    let content: BackupContent =
        serde_json::from_slice(plain).map_err(|_| anyhow!("That backup can't be read."))?;
    Ok(content
        .accounts
        .into_iter()
        .filter(|e| check(e).is_none())
        .collect())
}

#[cfg(test)]
mod tests;

/// The vault of this build: the keyring's key on Windows and Linux. Elsewhere (a developer's Mac) a key file.
pub fn default_vault(data_dir: &std::path::Path) -> Box<dyn Vault> {
    let path = data_dir.join("authenticator.bin");
    #[cfg(all(feature = "gui", any(windows, target_os = "linux")))]
    let source: Box<dyn KeySource> = Box::new(KeyringKey);
    #[cfg(not(all(feature = "gui", any(windows, target_os = "linux"))))]
    let source: Box<dyn KeySource> = Box::new(FileKey(data_dir.join("authenticator.key")));
    Box::new(FileVault::new(path, source))
}

/// For the test mode of the headless app: the key next to the file, so no keyring is needed.
pub fn test_vault(data_dir: &std::path::Path) -> Box<dyn Vault> {
    Box::new(FileVault::new(
        data_dir.join("authenticator.bin"),
        Box::new(FileKey(data_dir.join("authenticator.key"))),
    ))
}
