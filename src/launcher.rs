//! The launcher's rules, as on the Mac: a search box that finds apps, DyskLink pages, sums, unit conversions, emoji, web
//! searches and addresses, and copies from the clipboard history. Files and open windows are not searched here.
//! Everything is a function of the text typed, so it's tested without a window.

use std::path::{Path, PathBuf};

// ---- Arithmetic ---------------------------------------------------------------------------------------------------

/// `+ - * / % ^` and brackets, with a parser of its own so odd input can't do harm. None when it isn't a sum.
pub fn evaluate(text: &str) -> Option<f64> {
    let cleaned: String = text.replace(',', ".").replace(['x', '×'], "*").replace('÷', "/");
    if !cleaned.chars().any(|c| c.is_ascii_digit()) || !cleaned.chars().any(|c| "+-*/%^".contains(c)) {
        return None;
    }
    let mut parser = Parser { chars: cleaned.chars().filter(|c| !c.is_whitespace()).collect(), at: 0 };
    let value = parser.expression()?;
    (parser.at == parser.chars.len() && value.is_finite()).then_some(value)
}

/// 12 digits at most, no trailing zeros: 0.1 + 0.2 shows as 0.3.
pub fn format_number(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let text = format!("{value:.10}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.at += 1;
            let right = self.term()?;
            value = if op == '+' { value + right } else { value - right };
        }
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        while let Some(op @ ('*' | '/' | '%')) = self.peek() {
            self.at += 1;
            let right = self.power()?;
            value = match op {
                '*' => value * right,
                '/' if right != 0.0 => value / right,
                '%' if right != 0.0 => value % right,
                _ => return None,
            };
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek() == Some('^') {
            self.at += 1;
            let exponent = self.power()?;
            return Some(base.powf(exponent));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek()? {
            '-' => {
                self.at += 1;
                Some(-self.unary()?)
            }
            '+' => {
                self.at += 1;
                self.unary()
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Option<f64> {
        if self.peek()? == '(' {
            self.at += 1;
            let value = self.expression()?;
            if self.peek()? != ')' {
                return None;
            }
            self.at += 1;
            return Some(value);
        }
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            self.at += 1;
        }
        if start == self.at {
            return None;
        }
        self.chars[start..self.at].iter().collect::<String>().parse().ok()
    }
}

// ---- Units --------------------------------------------------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Length,
    Mass,
    Volume,
    Speed,
    Storage,
    Temperature,
}

/// The unit's kind and its size in the kind's base unit (metre, gram, litre, metre per second, byte).
fn unit(name: &str) -> Option<(Kind, f64)> {
    Some(match name {
        "mm" => (Kind::Length, 0.001),
        "cm" => (Kind::Length, 0.01),
        "m" => (Kind::Length, 1.0),
        "km" => (Kind::Length, 1000.0),
        "in" | "inch" => (Kind::Length, 0.0254),
        "ft" => (Kind::Length, 0.3048),
        "yd" => (Kind::Length, 0.9144),
        "mi" | "mile" | "miles" => (Kind::Length, 1609.344),
        "mg" => (Kind::Mass, 0.001),
        "g" => (Kind::Mass, 1.0),
        "kg" => (Kind::Mass, 1000.0),
        "lb" | "lbs" => (Kind::Mass, 453.59237),
        "oz" => (Kind::Mass, 28.349523125),
        "ton" => (Kind::Mass, 1_000_000.0),
        "ml" => (Kind::Volume, 0.001),
        "l" => (Kind::Volume, 1.0),
        "gal" => (Kind::Volume, 3.785411784),
        "cup" => (Kind::Volume, 0.2365882365),
        "kmh" | "km/h" => (Kind::Speed, 1.0 / 3.6),
        "mph" => (Kind::Speed, 0.44704),
        "m/s" => (Kind::Speed, 1.0),
        "b" => (Kind::Storage, 1.0),
        "kb" => (Kind::Storage, 1024.0),
        "mb" => (Kind::Storage, 1024.0 * 1024.0),
        "gb" => (Kind::Storage, 1024.0 * 1024.0 * 1024.0),
        "tb" => (Kind::Storage, 1024.0 * 1024.0 * 1024.0 * 1024.0),
        "c" | "°c" | "f" | "°f" | "k" => (Kind::Temperature, 0.0),
        _ => return None,
    })
}

fn to_celsius(value: f64, from: &str) -> f64 {
    match from {
        "f" | "°f" => (value - 32.0) / 1.8,
        "k" => value - 273.15,
        _ => value,
    }
}

fn from_celsius(value: f64, to: &str) -> f64 {
    match to {
        "f" | "°f" => value * 1.8 + 32.0,
        "k" => value + 273.15,
        _ => value,
    }
}

/// "10 km to mi", "70 f in c", "2,5 kg ke lb" as "6.2137 mi".
pub fn convert(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    // "10km to mi" has the number and unit together.
    let (number, from, rest) = match words.as_slice() {
        [n, f, joiner, t] if matches!(joiner.to_lowercase().as_str(), "to" | "in" | "ke") => (*n, *f, *t),
        [nf, joiner, t] if matches!(joiner.to_lowercase().as_str(), "to" | "in" | "ke") => {
            let split = nf.find(|c: char| c.is_ascii_alphabetic() || c == '°')?;
            (&nf[..split], &nf[split..], *t)
        }
        _ => return None,
    };
    let value: f64 = number.replace(',', ".").parse().ok()?;
    let (from, to) = (from.to_lowercase(), rest.to_lowercase());
    let ((kind_a, size_a), (kind_b, size_b)) = (unit(&from)?, unit(&to)?);
    if kind_a != kind_b {
        return None;
    }
    let result = if kind_a == Kind::Temperature {
        from_celsius(to_celsius(value, &from), &to)
    } else {
        value * size_a / size_b
    };
    Some(format!("{} {}", format_number((result * 10_000.0).round() / 10_000.0), rest))
}

// ---- Matching -----------------------------------------------------------------------------------------------------

/// How well a name fits what was typed: the whole name, its start, the start of a word, initials, then anywhere.
pub fn score(name: &str, query: &str) -> Option<u32> {
    let (name, query) = (name.to_lowercase(), query.trim().to_lowercase());
    if query.is_empty() {
        return None;
    }
    if name == query {
        return Some(100);
    }
    if name.starts_with(&query) {
        return Some(80);
    }
    let words: Vec<&str> = name.split([' ', '-', '.', '_']).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| w.starts_with(&query)) {
        return Some(60);
    }
    // Initials, like "vsc" for Visual Studio Code.
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if query.chars().count() >= 2 && initials.starts_with(&query) {
        return Some(55);
    }
    name.contains(&query).then_some(40)
}

// ---- The web ------------------------------------------------------------------------------------------------------

const ENGINES: [(&str, &str, &str); 6] = [
    ("g", "Google", "https://www.google.com/search?q="),
    ("yt", "YouTube", "https://www.youtube.com/results?search_query="),
    ("w", "Wikipedia", "https://id.wikipedia.org/w/index.php?search="),
    ("gh", "GitHub", "https://github.com/search?q="),
    ("maps", "Google Maps", "https://www.google.com/maps/search/"),
    ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q="),
];

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// "yt lofi" searches YouTube, anything else Google. A prefix only counts when words follow it.
pub fn web_search(query: &str) -> Option<(&'static str, String, String)> {
    let text = query.trim();
    if text.is_empty() {
        return None;
    }
    let (mut engine, mut terms) = (ENGINES[0], text);
    if let Some((first, rest)) = text.split_once(' ') {
        if let Some(found) = ENGINES.iter().find(|e| e.0 == first.to_lowercase()) {
            if !rest.trim().is_empty() {
                engine = *found;
                terms = rest.trim();
            }
        }
    }
    Some((engine.1, terms.to_string(), format!("{}{}", engine.2, encode(terms))))
}

/// File endings far more likely to be file names than websites.
const FILE_ENDINGS: [&str; 14] = [
    "txt", "pdf", "doc", "docx", "xls", "xlsx", "png", "jpg", "jpeg", "zip", "rs", "py", "js", "md",
];

/// "github.com", "example.co.id/path", or an http(s) link, as a link to open. Anything with a space isn't one.
pub fn address(query: &str) -> Option<String> {
    let text = query.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let lower = text.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(text.to_string());
    }
    let host = lower.split(['/', '?', '#']).next()?;
    let (_, ending) = host.rsplit_once('.')?;
    let ok = host.len() > ending.len() + 1
        && ending.len() >= 2
        && ending.chars().all(|c| c.is_ascii_alphabetic())
        && !FILE_ENDINGS.contains(&ending)
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then(|| format!("https://{text}"))
}

// ---- Emoji --------------------------------------------------------------------------------------------------------

/// A starter set, found by an English or Indonesian word. The Mac has the full Unicode list.
const EMOJI: &[(&str, &str)] = &[
    ("😀", "grinning smile senyum"),
    ("😂", "laugh tears joy tawa ketawa ngakak lol"),
    ("🤣", "rofl laughing wkwk"),
    ("😊", "blush happy senyum"),
    ("😍", "heart eyes love cinta"),
    ("🥰", "love hearts sayang"),
    ("😘", "kiss cium"),
    ("😎", "cool sunglasses keren"),
    ("🤔", "thinking mikir pikir"),
    ("😢", "sad cry sedih nangis"),
    ("😭", "sob crying menangis"),
    ("😡", "angry marah"),
    ("😱", "scream shock kaget takut"),
    ("😴", "sleep tidur ngantuk"),
    ("🥳", "party pesta selamat"),
    ("🤒", "sick sakit"),
    ("🙄", "eye roll"),
    ("😅", "sweat smile"),
    ("🥺", "pleading please"),
    ("😳", "flushed malu"),
    ("👍", "thumbs up jempol mantap oke ok"),
    ("👎", "thumbs down"),
    ("👏", "clap tepuk selamat"),
    ("🙏", "pray thanks doa makasih terima"),
    ("👋", "wave halo dadah salam"),
    ("💪", "muscle strong kuat otot"),
    ("👌", "ok oke"),
    ("🤝", "handshake deal"),
    ("✌️", "peace victory"),
    ("👀", "eyes lihat mata"),
    ("❤️", "red heart love hati cinta merah"),
    ("💔", "broken heart patah"),
    ("💯", "hundred mantap"),
    ("🔥", "fire api panas keren"),
    ("⭐", "star bintang"),
    ("✨", "sparkles"),
    ("🎉", "tada party celebration selamat pesta"),
    ("🎂", "birthday cake ulang tahun kue"),
    ("🎁", "gift kado hadiah"),
    ("☕", "coffee kopi"),
    ("🍵", "tea teh"),
    ("🍚", "rice nasi makan"),
    ("🍜", "noodles mie makan"),
    ("🍕", "pizza"),
    ("🍔", "burger"),
    ("🐱", "cat kucing"),
    ("🐶", "dog anjing"),
    ("🌞", "sun matahari"),
    ("🌙", "moon bulan"),
    ("🌧️", "rain hujan"),
    ("🌈", "rainbow pelangi"),
    ("🌸", "flower bunga"),
    ("🚀", "rocket roket"),
    ("🚗", "car mobil"),
    ("✈️", "plane pesawat"),
    ("🏠", "house home rumah"),
    ("💰", "money bag uang duit"),
    ("✅", "check done benar centang"),
    ("❌", "cross wrong silang"),
    ("⚠️", "warning"),
    ("💡", "idea light bulb"),
    ("📌", "pin"),
    ("📎", "paperclip"),
    ("🔒", "lock"),
    ("🔑", "key"),
];

/// The terms after ":" or "e ", when the query looks for emoji (empty shows the first ones).
pub fn emoji_terms(query: &str) -> Option<String> {
    let text = query.trim_start();
    if let Some(rest) = text.strip_prefix(':') {
        return Some(rest.trim().to_lowercase());
    }
    let lower = text.to_lowercase();
    if lower == "e" {
        return Some(String::new());
    }
    lower.strip_prefix("e ").map(|r| r.trim().to_string())
}

pub fn emoji(terms: &str, limit: usize) -> Vec<&'static str> {
    EMOJI
        .iter()
        .filter(|(_, words)| terms.is_empty() || terms.split_whitespace().all(|t| words.split(' ').any(|w| w.starts_with(t))))
        .take(limit)
        .map(|(e, _)| *e)
        .collect()
}

// ---- Apps ---------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    /// A command line from a `.desktop` file, field codes removed.
    Exec(Vec<String>),
    /// A shortcut or file the system opens.
    Open(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub name: String,
    pub run: Run,
}

/// A `.desktop` file's Exec line as arguments: quotes are honoured, `%f`, `%U` and the other field codes dropped.
pub fn exec_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let (mut current, mut quoted, mut any) = (String::new(), false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ' ' if !quoted => {
                if any || !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                    any = false;
                }
            }
            _ => current.push(c),
        }
    }
    if any || !current.is_empty() {
        args.push(current);
    }
    args.into_iter()
        .filter_map(|a| {
            if a.len() == 2 && a.starts_with('%') && a != "%%" {
                return None;
            }
            Some(a.replace("%%", "%"))
        })
        .collect()
}

/// One `.desktop` file as an app, or None for what shouldn't be listed (hidden, not an application, or in a terminal).
pub fn parse_desktop(text: &str) -> Option<App> {
    let mut in_entry = false;
    let (mut name, mut exec) = (None, None);
    let (mut kind_ok, mut hidden, mut terminal) = (true, false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key {
            "Name" => name = Some(value.to_string()),
            "Exec" => exec = Some(value.to_string()),
            "Type" => kind_ok = value == "Application",
            "NoDisplay" | "Hidden" => hidden |= value == "true",
            "Terminal" => terminal = value == "true",
            _ => {}
        }
    }
    let args = exec_args(&exec?);
    let name = name?;
    (kind_ok && !hidden && !terminal && !args.is_empty()).then_some(App { name, run: Run::Exec(args) })
}

fn files_under(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                files_under(&path, depth - 1, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// The apps of this PC: `.desktop` files on Linux, Start menu shortcuts on Windows. Sorted by name, names once.
pub fn find_apps() -> Vec<App> {
    let mut apps = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut desktop_dirs = vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    ];
    if let Some(home) = &home {
        desktop_dirs.push(home.join(".local/share/applications"));
        desktop_dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    for dir in desktop_dirs {
        let mut files = Vec::new();
        files_under(&dir, 2, &mut files);
        for file in files.into_iter().filter(|f| f.extension().is_some_and(|e| e == "desktop")) {
            if let Some(app) = std::fs::read_to_string(&file).ok().as_deref().and_then(parse_desktop) {
                apps.push(app);
            }
        }
    }
    let mut menus = Vec::new();
    if let Some(data) = std::env::var_os("ProgramData") {
        menus.push(PathBuf::from(data).join("Microsoft/Windows/Start Menu/Programs"));
    }
    if let Some(data) = std::env::var_os("APPDATA") {
        menus.push(PathBuf::from(data).join("Microsoft/Windows/Start Menu/Programs"));
    }
    for menu in menus {
        let mut files = Vec::new();
        files_under(&menu, 3, &mut files);
        for file in files.into_iter().filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
            let name = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if !name.is_empty() && !name.to_lowercase().contains("uninstall") {
                apps.push(App { name, run: Run::Open(file) });
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    apps
}

// ---- Results ------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Puts this on the clipboard.
    Copy(String),
    /// Opens a link.
    Url(String),
    Launch(Run),
    /// Shows one of DyskLink's pages: "tools", "authenticator", or "clipboard".
    Page(&'static str),
    /// Puts a clipboard history entry back on the clipboard.
    History(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: &'static str,
    pub title: String,
    pub subtitle: String,
    pub action: Action,
}

const PAGES: [(&str, &str, &str, &str); 5] = [
    ("Tools", "tools", "Pomodoro, water, todo, and notes", "pomodoro water todo note focus timer"),
    ("Authenticator", "authenticator", "Two-factor codes", "2fa totp code otp"),
    ("Clipboard history", "clipboard", "What you copied", "copy paste history"),
    ("PC care", "care", "Caches, duplicates, and startup programs", "clean cleaner space duplicates startup uninstall"),
    ("Lock keyboard", "lock-keyboard", "Turn this PC's keyboard off for a while", "keyboard clean cat child"),
];

/// The most results shown.
pub const MAX_RESULTS: usize = 8;

/// Everything that fits [query], best first. [history] is the clipboard history as (id, text).
pub fn search(query: &str, apps: &[App], history: &[(u64, String)]) -> Vec<Item> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(u32, Item)> = Vec::new();
    let mut add = |rank: u32, item: Item| out.push((rank, item));

    if let Some(value) = evaluate(query) {
        let text = format_number(value);
        add(1000, Item { kind: "Answer", title: text.clone(), subtitle: format!("{query}  Enter copies it"), action: Action::Copy(text) });
    }
    if let Some(text) = convert(query) {
        add(1000, Item { kind: "Answer", title: text.clone(), subtitle: format!("{query}  Enter copies it"), action: Action::Copy(text) });
    }
    if let Some(terms) = emoji_terms(query) {
        for e in emoji(&terms, MAX_RESULTS) {
            add(900, Item { kind: "Emoji", title: e.to_string(), subtitle: "Enter copies it".into(), action: Action::Copy(e.to_string()) });
        }
    }
    for (title, page, subtitle, keywords) in PAGES {
        let rank = score(title, query).or_else(|| keywords.split(' ').filter_map(|k| score(k, query)).max().map(|s| s / 2));
        if let Some(rank) = rank {
            add(rank + 200, Item { kind: "DyskLink", title: title.into(), subtitle: subtitle.into(), action: Action::Page(page) });
        }
    }
    for app in apps {
        if let Some(rank) = score(&app.name, query) {
            add(rank + 100, Item { kind: "App", title: app.name.clone(), subtitle: "Open".into(), action: Action::Launch(app.run.clone()) });
        }
    }
    if query.chars().count() >= 3 {
        let needle = query.to_lowercase();
        for (id, text) in history.iter().filter(|(_, t)| t.to_lowercase().contains(&needle)).take(3) {
            let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let title: String = flat.chars().take(80).collect();
            add(30, Item { kind: "Clipboard", title, subtitle: "Enter copies it again".into(), action: Action::History(*id) });
        }
    }
    if let Some(url) = address(query) {
        add(50, Item { kind: "Web", title: query.to_string(), subtitle: "Open in the browser".into(), action: Action::Url(url) });
    }
    if let Some((engine, terms, url)) = web_search(query) {
        add(1, Item { kind: "Web", title: format!("Search {engine} for \"{terms}\""), subtitle: "Open in the browser".into(), action: Action::Url(url) });
    }
    out.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    out.into_iter().map(|(_, item)| item).take(MAX_RESULTS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_worked_out_and_other_text_is_not() {
        assert_eq!(evaluate("2+3*4"), Some(14.0));
        assert_eq!(evaluate("(2+3)*4"), Some(20.0));
        assert_eq!(evaluate("2^3^2"), Some(512.0));
        assert_eq!(evaluate("10 % 4"), Some(2.0));
        assert_eq!(evaluate("-3 + 5"), Some(2.0));
        assert_eq!(evaluate("1,5 x 2"), Some(3.0));
        assert_eq!(evaluate("5/0"), None);
        assert_eq!(evaluate("hello"), None);
        assert_eq!(evaluate("42"), None);
        assert_eq!(evaluate("2+"), None);
        assert_eq!(evaluate("(2+3"), None);
        assert_eq!(format_number(0.1 + 0.2), "0.3");
        assert_eq!(format_number(14.0), "14");
    }

    #[test]
    fn units_convert_within_a_kind() {
        assert_eq!(convert("10 km to mi").as_deref(), Some("6.2137 mi"));
        assert_eq!(convert("70 f in c").as_deref(), Some("21.1111 c"));
        assert_eq!(convert("2,5kg ke lb").as_deref(), Some("5.5116 lb"));
        assert_eq!(convert("1 gb to mb").as_deref(), Some("1024 mb"));
        assert_eq!(convert("10 km to kg"), None);
        assert_eq!(convert("10 parsec to km"), None);
    }

    #[test]
    fn names_are_ranked_by_how_they_fit() {
        assert_eq!(score("Firefox", "firefox"), Some(100));
        assert_eq!(score("Firefox", "fire"), Some(80));
        assert_eq!(score("Visual Studio Code", "stu"), Some(60));
        assert_eq!(score("Visual Studio Code", "vsc"), Some(55));
        assert_eq!(score("Notepad", "tepa"), Some(40));
        assert_eq!(score("Notepad", "zzz"), None);
        assert_eq!(score("Notepad", " "), None);
    }

    #[test]
    fn the_web_is_searched_with_a_prefix_and_addresses_open() {
        let (engine, terms, url) = web_search("yt lofi beats").unwrap();
        assert_eq!((engine, terms.as_str()), ("YouTube", "lofi beats"));
        assert_eq!(url, "https://www.youtube.com/results?search_query=lofi+beats");
        assert_eq!(web_search("yt").unwrap().0, "Google", "a prefix needs words after it");
        assert!(web_search("a&b=c").unwrap().2.ends_with("a%26b%3Dc"));
        assert_eq!(address("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(address("example.co.id/path?x=1").as_deref(), Some("https://example.co.id/path?x=1"));
        assert_eq!(address("report.pdf"), None);
        assert_eq!(address("two words.com"), None);
        assert_eq!(address("https://a.b/c").as_deref(), Some("https://a.b/c"));
    }

    #[test]
    fn emoji_are_found_by_english_or_indonesian_words() {
        assert_eq!(emoji_terms(":kopi").as_deref(), Some("kopi"));
        assert_eq!(emoji_terms("e fire").as_deref(), Some("fire"));
        assert_eq!(emoji_terms("e").as_deref(), Some(""));
        assert_eq!(emoji_terms("email"), None);
        assert_eq!(emoji("kopi", 5), vec!["☕"]);
        assert_eq!(emoji("love", 5), vec!["😍", "🥰", "❤️"]);
        assert!(emoji("zzzz", 5).is_empty());
    }

    #[test]
    fn desktop_files_become_apps() {
        let text = "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=gedit --new-window %U\nTerminal=false\n[Desktop Action x]\nName=Other\nExec=other\n";
        let app = parse_desktop(text).unwrap();
        assert_eq!(app.name, "Text Editor");
        assert_eq!(app.run, Run::Exec(vec!["gedit".into(), "--new-window".into()]));
        assert!(parse_desktop("[Desktop Entry]\nType=Application\nName=H\nExec=h\nNoDisplay=true\n").is_none());
        assert!(parse_desktop("[Desktop Entry]\nType=Application\nName=T\nExec=htop\nTerminal=true\n").is_none());
        assert_eq!(
            exec_args("\"/opt/My App/run\" --name \"a b\" 100%% %f"),
            vec!["/opt/My App/run", "--name", "a b", "100%"]
        );
    }

    #[test]
    fn search_mixes_answers_apps_pages_and_the_web() {
        let apps = vec![App { name: "Firefox".into(), run: Run::Exec(vec!["firefox".into()]) }];
        let history = vec![(7, "meeting notes for fire drill".to_string())];
        let sum = search("2+2", &apps, &history);
        assert_eq!(sum[0].kind, "Answer");
        assert_eq!(sum[0].action, Action::Copy("4".into()));
        let fire = search("fire", &apps, &history);
        assert_eq!(fire[0].title, "Firefox");
        assert!(fire.iter().any(|i| i.action == Action::History(7)));
        assert_eq!(fire.last().unwrap().kind, "Web");
        let tools = search("pomo", &apps, &history);
        assert_eq!(tools[0].action, Action::Page("tools"));
        assert!(search("   ", &apps, &history).is_empty());
        assert!(search("fire", &apps, &history).len() <= MAX_RESULTS);
    }
}
