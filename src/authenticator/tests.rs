#![allow(clippy::cloned_ref_to_slice_refs)]
use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};

fn sha1() -> String {
    base32_encode(b"12345678901234567890")
}
fn sha256() -> String {
    base32_encode(b"12345678901234567890123456789012")
}
fn sha512() -> String {
    base32_encode(b"1234567890123456789012345678901234567890123456789012345678901234")
}

#[test]
fn codes_match_rfc_6238() {
    let cases = [
        (59i64, ["94287082", "46119246", "90693936"]),
        (1111111109, ["07081804", "68084774", "25091201"]),
        (20000000000, ["65353130", "77737706", "47863826"]),
    ];
    for (seconds, codes) in cases {
        assert_eq!(code(&sha1(), "SHA1", 8, 30, seconds * 1000), codes[0]);
        assert_eq!(code(&sha256(), "SHA256", 8, 30, seconds * 1000), codes[1]);
        assert_eq!(code(&sha512(), "SHA512", 8, 30, seconds * 1000), codes[2]);
    }
    assert_eq!(code(&sha1(), "SHA1", 6, 30, 59_000), "287082");
    assert_eq!(seconds_left(30, 59_000), 1);
    assert_eq!(seconds_left(30, 60_000), 30);
    assert_eq!(code("not base32!", "SHA1", 6, 30, 0), "");
}

#[test]
fn base32_round_trips_and_secrets_are_cleaned() {
    let bytes: Vec<u8> = (0..37u8).map(|i| i.wrapping_mul(7)).collect();
    assert_eq!(base32_decode(&base32_encode(&bytes)).unwrap(), bytes);
    assert_eq!(
        normalize_secret("jbsw y3dp-ehpk 3pxp==").as_deref(),
        Some("JBSWY3DPEHPK3PXP")
    );
    assert_eq!(normalize_secret("JBSW"), None);
    assert_eq!(normalize_secret("JBSWY3DPEHPK3PX1"), None);
}

#[test]
fn reads_links() {
    let parsed = parse(
        "otpauth://totp/ACME%20Co:john@example.com?secret=JBSWY3DPEHPK3PXP&issuer=ACME%20Co&algorithm=SHA256&digits=8&period=60",
        "",
        "",
    );
    assert_eq!(
        parsed.entries,
        vec![Entry {
            issuer: "ACME Co".into(),
            name: "john@example.com".into(),
            secret: "JBSWY3DPEHPK3PXP".into(),
            algorithm: "SHA256".into(),
            digits: 8,
            period: 60
        }]
    );
    let plain = parse("otpauth://totp/GitHub:me?secret=jbswy3dpehpk3pxp", "", "");
    assert_eq!(
        plain.entries,
        vec![Entry::new("GitHub", "me", "JBSWY3DPEHPK3PXP")]
    );
    assert!(
        parse("otpauth://hotp/x?secret=JBSWY3DPEHPK3PXP&counter=1", "", "")
            .error
            .is_some()
    );
    assert!(
        parse("otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&digits=7", "", "")
            .error
            .is_some()
    );
    assert!(parse(
        "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&algorithm=MD5",
        "",
        ""
    )
    .error
    .is_some());
    assert!(parse("otpauth://totp/x", "", "").error.is_some());
    assert_eq!(
        parse("JBSW Y3DP EHPK 3PXP", "Bank", "").entries,
        vec![Entry::new("Bank", "", "JBSWY3DPEHPK3PXP")]
    );
    assert!(
        parse("JBSWY3DPEHPK3PXP", "", "").error.is_some(),
        "a secret needs a name"
    );
    assert!(parse("hello", "", "").error.is_some());
    assert!(
        parse("otpauth://totp/%E0%A4%A?secret=JBSWY3DPEHPK3PXP", "x", "")
            .entries
            .len()
            <= 1
    );
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(((v & 0x7f) | 0x80) as u8);
        v >>= 7;
    }
    out.push(v as u8);
}
fn bytes(out: &mut Vec<u8>, field: u64, data: &[u8]) {
    varint(out, field << 3 | 2);
    varint(out, data.len() as u64);
    out.extend(data);
}
fn number(out: &mut Vec<u8>, field: u64, value: u64) {
    varint(out, field << 3);
    varint(out, value);
}
fn otp(secret: &str, name: &str, issuer: &str, algorithm: u64, digits: u64, kind: u64) -> Vec<u8> {
    let mut out = Vec::new();
    bytes(&mut out, 1, secret.as_bytes());
    bytes(&mut out, 2, name.as_bytes());
    bytes(&mut out, 3, issuer.as_bytes());
    number(&mut out, 4, algorithm);
    number(&mut out, 5, digits);
    number(&mut out, 6, kind);
    out
}

#[test]
fn reads_google_authenticator_exports() {
    let mut payload = Vec::new();
    bytes(
        &mut payload,
        1,
        &otp(
            "12345678901234567890",
            "Google:me@gmail.com",
            "Google",
            1,
            1,
            2,
        ),
    );
    bytes(
        &mut payload,
        1,
        &otp("abcdefghij", "counter", "Old", 1, 1, 1),
    );
    bytes(&mut payload, 1, &otp("0123456789", "Work:x", "", 2, 2, 2));
    number(&mut payload, 2, 1);
    let data = B64
        .encode(&payload)
        .replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D");
    let parsed = parse(&format!("otpauth-migration://offline?data={data}"), "", "");
    assert_eq!(parsed.skipped, 1);
    assert_eq!(parsed.error, None);
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(
        parsed.entries[0],
        Entry::new("Google", "me@gmail.com", &sha1())
    );
    assert_eq!(parsed.entries[1].issuer, "Work");
    assert_eq!(parsed.entries[1].name, "x");
    assert_eq!(parsed.entries[1].algorithm, "SHA256");
    assert_eq!(parsed.entries[1].digits, 8);
    assert!(parse("otpauth-migration://offline?data=%%%", "", "")
        .error
        .is_some());
    let bad = B64.encode([0x0a, 0x7f]);
    assert!(
        parse(&format!("otpauth-migration://offline?data={bad}"), "", "")
            .error
            .is_some()
    );
}

fn account(id: &str, issuer: &str, secret: &str, updated: i64) -> Account {
    Account {
        id: id.into(),
        issuer: issuer.into(),
        name: String::new(),
        secret: secret.into(),
        algorithm: "SHA1".into(),
        digits: 6,
        period: 30,
        updated,
        deleted: false,
    }
}

fn tomb(id: &str, updated: i64) -> Account {
    Account {
        id: id.into(),
        issuer: String::new(),
        name: String::new(),
        secret: String::new(),
        algorithm: "SHA1".into(),
        digits: 6,
        period: 30,
        updated,
        deleted: true,
    }
}

#[test]
fn merge_keeps_the_newest_and_tombstones() {
    let a = account("1", "A", &sha1(), 10);
    let mut newer = a.clone();
    newer.issuer = "B".into();
    newer.updated = 20;
    assert_eq!(
        merge_accounts(&[a.clone()], &[newer.clone()]),
        Some(vec![newer.clone()])
    );
    assert_eq!(merge_accounts(&[newer.clone()], &[a.clone()]), None);
    let t = tomb("1", 20);
    assert_eq!(
        merge_accounts(&[newer.clone()], &[t.clone()]),
        Some(vec![t.clone()]),
        "a tie goes to the tombstone"
    );
    assert_eq!(merge_accounts(&[t], &[newer]), None);
    let mut tie = a.clone();
    tie.issuer = "Z".into();
    assert_eq!(
        merge_accounts(&[a.clone()], &[tie.clone()]),
        Some(vec![tie.clone()])
    );
    assert_eq!(merge_accounts(&[tie], &[a.clone()]), None);
    let mut bad = a.clone();
    bad.secret = "bad".into();
    let mut seven = account("2", "x", &sha1(), 1);
    seven.digits = 7;
    assert_eq!(
        merge_accounts(&[], &[bad, seven, account("3", "x", "", 1)]),
        None
    );
    let mut leak = tomb("4", 1);
    leak.issuer = "leak".into();
    assert_eq!(merge_accounts(&[], &[leak]), None);
}

#[test]
fn device_records_cant_be_written_about_yourself() {
    let removal = Device {
        id: "b".into(),
        name: "Phone".into(),
        removed: true,
        updated: 5,
        by: "a".into(),
    };
    assert_eq!(
        merge_devices(&[], &[removal.clone()]),
        Some(vec![removal.clone()])
    );
    let own = Device {
        id: "b".into(),
        name: "Phone".into(),
        removed: false,
        updated: 9,
        by: "b".into(),
    };
    assert_eq!(merge_devices(&[removal.clone()], &[own]), None);
    let mut undo = removal.clone();
    undo.removed = false;
    assert_eq!(
        merge_devices(&[removal.clone()], &[undo]),
        None,
        "a tie keeps the removal"
    );
    let allow = Device {
        id: "b".into(),
        name: "Phone".into(),
        removed: false,
        updated: 9,
        by: "c".into(),
    };
    assert_eq!(
        merge_devices(&[removal], &[allow.clone()]),
        Some(vec![allow])
    );
}

#[test]
fn backups_round_trip_with_the_password() {
    let entries = vec![
        Entry::new("GitHub", "me", &sha1()),
        Entry {
            issuer: "Bank".into(),
            name: String::new(),
            secret: sha256(),
            algorithm: "SHA256".into(),
            digits: 8,
            period: 60,
        },
    ];
    let file = export_backup(&entries, "correct horse").unwrap();
    assert!(!file.contains(&sha1()));
    assert_eq!(import_backup(&file, "correct horse").unwrap(), entries);
    assert!(import_backup(&file, "wrong").is_err());
    assert!(import_backup("{}", "x").is_err());
}

#[test]
fn the_file_is_encrypted_and_needs_its_key() {
    let dir = std::env::temp_dir().join(format!("dysklink-vault-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let vault = FileVault::new(dir.join("a.bin"), Box::new(FileKey(dir.join("a.key"))));
    assert_eq!(vault.load().unwrap(), None);
    vault.save("{\"secret\":\"JBSWY3DPEHPK3PXP\"}").unwrap();
    let raw = std::fs::read(dir.join("a.bin")).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("JBSW"));
    assert_eq!(
        vault.load().unwrap().unwrap(),
        "{\"secret\":\"JBSWY3DPEHPK3PXP\"}"
    );
    let other = FileVault::new(dir.join("a.bin"), Box::new(FileKey(dir.join("b.key"))));
    assert!(other.load().is_err(), "another key can't open it");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Devices that pass every message on, like connections would.
struct Net {
    books: HashMap<String, Arc<Book>>,
    vaults: HashMap<String, Arc<MemoryVault>>,
    queue: VecDeque<(String, String, SyncMsg)>,
    clock: Arc<AtomicI64>,
}

struct Shared(Arc<MemoryVault>);
impl Vault for Shared {
    fn load(&self) -> Result<Option<String>> {
        self.0.load()
    }
    fn save(&self, json: &str) -> Result<()> {
        self.0.save(json)
    }
}

impl Net {
    fn new() -> Net {
        Net {
            books: HashMap::new(),
            vaults: HashMap::new(),
            queue: VecDeque::new(),
            clock: Arc::new(AtomicI64::new(1000)),
        }
    }
    fn add(&mut self, id: &str) -> Arc<Book> {
        let vault = Arc::new(MemoryVault::default());
        self.vaults.insert(id.into(), vault.clone());
        let clock = self.clock.clone();
        let book = Book::with_clock(
            id,
            Box::new(Shared(vault)),
            Box::new(move || clock.fetch_add(1, Ordering::SeqCst)),
        );
        self.books.insert(id.into(), book.clone());
        book
    }
    fn send(&mut self, from: &str, out: Outgoing) {
        for (to, sync) in out {
            self.queue.push_back((from.into(), to, sync));
        }
    }
    fn link(&mut self, a: &str, b: &str) {
        let out = self.books[a].peer_ready(b, b, "test");
        self.send(a, out);
        let out = self.books[b].peer_ready(a, a, "test");
        self.send(b, out);
        self.run();
    }
    fn run(&mut self) {
        let mut steps = 0;
        while let Some((from, to, sync)) = self.queue.pop_front() {
            if self.books[&to].connected().contains(&from) {
                let out = self.books[&to].received(&from, sync);
                self.send(&to, out);
            }
            steps += 1;
            assert!(steps < 1000, "messages never stop");
        }
    }
}

fn titles(book: &Book) -> Vec<String> {
    book.state()
        .live()
        .iter()
        .map(|a| a.title().to_string())
        .collect()
}

#[test]
fn accounts_reach_every_device_that_has_sync_on() {
    let mut net = Net::new();
    let (phone, mac, pc) = (net.add("phone"), net.add("mac"), net.add("pc"));
    let out = phone.add(&[Entry::new("GitHub", "me", &sha1())]).1;
    net.send("phone", out);
    let out = mac.add(&[Entry::new("Bank", "", &sha256())]).1;
    net.send("mac", out);
    net.link("phone", "mac");
    net.link("mac", "pc");
    assert_eq!(
        titles(&phone),
        ["GitHub"],
        "nothing moves while sync is off"
    );
    let out = phone.set_on(true).1;
    net.send("phone", out);
    net.run();
    assert_eq!(titles(&phone), ["GitHub"], "the Mac is still off");
    let out = mac.set_on(true).1;
    net.send("mac", out);
    net.run();
    assert_eq!(titles(&phone), ["Bank", "GitHub"]);
    assert_eq!(phone.state().accounts.len(), mac.state().accounts.len());
    assert!(pc.state().accounts.is_empty());
    let out = pc.set_on(true).1;
    net.send("pc", out);
    net.run();
    assert_eq!(
        titles(&pc),
        ["Bank", "GitHub"],
        "the PC gets the phone's account through the Mac"
    );
    let github = pc
        .state()
        .live()
        .into_iter()
        .find(|a| a.title() == "GitHub")
        .unwrap();
    let out = pc.rename(&github.id, "GitHub", "work");
    net.send("pc", out);
    net.run();
    assert_eq!(
        phone
            .state()
            .live()
            .iter()
            .find(|a| a.title() == "GitHub")
            .unwrap()
            .name,
        "work"
    );
    let out = phone.delete(&github.id);
    net.send("phone", out);
    net.run();
    assert_eq!(titles(&pc), ["Bank"]);
    assert!(pc
        .state()
        .accounts
        .iter()
        .any(|a| a.id == github.id && a.deleted));
    let saved = net.vaults["pc"].0.lock().unwrap().clone().unwrap();
    assert!(!saved.contains("work"));
    // A device that was away doesn't bring a deleted account back.
    pc.peer_gone("mac");
    mac.peer_gone("pc");
    let out = mac.add(&[Entry::new("Mail", "", &sha512())]).1;
    net.send("mac", out);
    net.run();
    net.link("pc", "mac");
    assert_eq!(titles(&pc), ["Bank", "Mail"]);
    assert_eq!(titles(&phone), ["Bank", "Mail"]);
}

#[test]
fn a_removed_device_wipes_its_codes_and_cant_come_back_by_itself() {
    let mut net = Net::new();
    let (phone, mac, pc) = (net.add("phone"), net.add("mac"), net.add("pc"));
    for (id, book) in [("phone", &phone), ("mac", &mac), ("pc", &pc)] {
        let out = book.set_on(true).1;
        net.send(id, out);
    }
    net.link("phone", "mac");
    net.link("phone", "pc");
    let out = phone.add(&[Entry::new("GitHub", "me", &sha1())]).1;
    net.send("phone", out);
    net.run();
    assert_eq!(titles(&mac), ["GitHub"]);
    // The Mac is lost: the PC removes it while it's away.
    mac.peer_gone("phone");
    phone.peer_gone("mac");
    let out = pc.set_removed("mac", "Mac", true);
    net.send("pc", out);
    net.run();
    assert!(phone.is_removed("mac"));
    let out = phone.add(&[Entry::new("Bank", "", &sha256())]).1;
    net.send("phone", out);
    net.run();
    net.link("phone", "mac");
    assert!(mac.removed());
    assert!(!mac.state().on);
    assert!(mac.state().accounts.is_empty());
    assert_eq!(mac.state().removed_by.as_deref(), Some("pc"));
    assert!(!mac.set_on(true).0, "it can't turn itself back on");
    let out = mac.add(&[Entry::new("Local", "", &sha512())]).1;
    net.send("mac", out);
    net.run();
    assert_eq!(titles(&phone), ["Bank", "GitHub"]);
    assert_eq!(titles(&mac), ["Local"], "the removal is acted on once");
    let out = phone.set_removed("mac", "Mac", false);
    net.send("phone", out);
    net.run();
    assert!(!mac.removed());
    assert_eq!(mac.state().removed_by, None);
    let (ok, out) = mac.set_on(true);
    assert!(ok);
    net.send("mac", out);
    net.run();
    assert_eq!(titles(&mac), ["Bank", "GitHub", "Local"]);
    assert_eq!(titles(&pc), ["Bank", "GitHub", "Local"]);
}

#[test]
fn a_damaged_vault_is_reported() {
    struct Locked;
    impl Vault for Locked {
        fn load(&self) -> Result<Option<String>> {
            bail!("locked")
        }
        fn save(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }
    let book = Book::new("me", Box::new(Locked));
    assert!(book.vault_error().is_some());
    assert!(book.state().accounts.is_empty());
}
