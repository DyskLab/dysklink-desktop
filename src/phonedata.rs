//! The phone's SMS and contacts as this PC shows them: conversations, numbers written two ways, and the contact search.
//! The rules are those of the Mac and of `ContactSearch` in the Kotlin core, so a search finds the same contacts.

use crate::proto::{ContactItem, SmsItem};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

/// One conversation: the SMS of a thread, newest first, and who it's with.
#[derive(Clone, Debug, PartialEq)]
pub struct SmsThread {
    pub id: i64,
    pub address: String,
    pub messages: Vec<SmsItem>,
}

impl SmsThread {
    pub fn latest(&self) -> &SmsItem {
        &self.messages[0]
    }
}

/// Threads, newest first.
pub fn threads(messages: &[SmsItem]) -> Vec<SmsThread> {
    let mut by_thread: HashMap<i64, Vec<SmsItem>> = HashMap::new();
    for item in messages {
        by_thread
            .entry(item.thread_id)
            .or_default()
            .push(item.clone());
    }
    let mut list: Vec<SmsThread> = by_thread
        .into_iter()
        .map(|(id, mut items)| {
            items.sort_by_key(|m| std::cmp::Reverse(m.time));
            SmsThread {
                id,
                address: items[0].address.clone(),
                messages: items,
            }
        })
        .collect();
    list.sort_by(|a, b| b.latest().time.cmp(&a.latest().time).then(a.id.cmp(&b.id)));
    list
}

/// New messages over the known ones: one copy of each, newest first, at most [max].
pub fn merge(base: &[SmsItem], add: &[SmsItem], max: usize) -> Vec<SmsItem> {
    let mut seen = std::collections::HashSet::new();
    let mut all: Vec<SmsItem> = add
        .iter()
        .chain(base)
        .filter(|m| seen.insert(m.id))
        .cloned()
        .collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.time));
    all.truncate(max);
    all
}

pub fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// The same number written two ways, such as +62 812... and 0812...: compared on the last 9 digits.
pub fn same_number(a: &str, b: &str) -> bool {
    let (x, y) = (digits(a), digits(b));
    if x.is_empty() || y.is_empty() {
        return a.trim().eq_ignore_ascii_case(b.trim());
    }
    x[x.len().saturating_sub(9)..] == y[y.len().saturating_sub(9)..]
}

/// Lowercase, without accents: "José" is "jose".
pub fn fold(text: &str) -> String {
    text.nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The number without 0 or 62 in front.
pub fn national(number: &str) -> String {
    let all = digits(number);
    if let Some(rest) = all.strip_prefix("62") {
        rest.to_string()
    } else if let Some(rest) = all.strip_prefix('0') {
        rest.to_string()
    } else {
        all
    }
}

pub fn is_number(query: &str) -> bool {
    let trimmed = query.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || " +-()./".contains(c))
        && !digits(trimmed).is_empty()
}

pub fn number_matches(query: &str, number: &str) -> bool {
    let typed = digits(query);
    if typed.is_empty() {
        return false;
    }
    if digits(number).contains(&typed) {
        return true;
    }
    let short = national(query);
    !short.is_empty() && national(number).contains(&short)
}

fn words(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Lower is better; None is no match; 0 for an empty query.
pub fn score(name: &str, numbers: &[String], query: &str) -> Option<u8> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    if is_number(trimmed) {
        return numbers
            .iter()
            .any(|n| number_matches(trimmed, n))
            .then_some(3);
    }
    let wanted = words(trimmed);
    if wanted.is_empty() {
        return None;
    }
    let folded = fold(name);
    let parts = words(name);
    if folded.starts_with(&fold(trimmed)) {
        return Some(0);
    }
    if wanted
        .iter()
        .all(|w| parts.iter().any(|p| p.starts_with(w.as_str())))
    {
        return Some(1);
    }
    if trimmed.chars().count() > 2 && wanted.iter().all(|w| folded.contains(w.as_str())) {
        return Some(2);
    }
    None
}

/// Contacts that match, best first, then by name. An empty query keeps them all, by name.
pub fn search<'a>(contacts: &'a [ContactItem], query: &str) -> Vec<&'a ContactItem> {
    let mut found: Vec<(&ContactItem, u8)> = contacts
        .iter()
        .filter_map(|c| score(&c.name, &c.phones, query).map(|s| (c, s)))
        .collect();
    found.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
    });
    found.into_iter().map(|(c, _)| c).collect()
}

/// The letter a contact is listed under, or `#`.
pub fn section(name: &str) -> String {
    match fold(name).chars().find(|c| c.is_alphanumeric()) {
        Some(c) if c.is_ascii_lowercase() => c.to_ascii_uppercase().to_string(),
        _ => "#".into(),
    }
}

/// Up to two letters for an avatar: "Budi Santoso" is "BS", "+62812" is "#".
pub fn initials(name: &str) -> String {
    let letters: String = name
        .split(' ')
        .filter_map(|part| part.chars().find(|c| c.is_alphabetic()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "#".into()
    } else {
        letters
    }
}

/// The key a number is filed under: the last 9 digits without 0 or 62 in front. None for short codes.
fn number_key(number: &str) -> Option<String> {
    let short = national(number);
    (short.len() >= 6).then(|| short[short.len().saturating_sub(9)..].to_string())
}

/// Contact names by number, to put names on conversations.
pub fn names_by_number(contacts: &[ContactItem]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for contact in contacts {
        for number in &contact.phones {
            if let Some(key) = number_key(number) {
                map.entry(key).or_insert_with(|| contact.name.clone());
            }
        }
    }
    map
}

pub fn name_for(names: &HashMap<String, String>, address: &str) -> Option<String> {
    names.get(&number_key(address)?).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sms(id: i64, thread: i64, address: &str, time: i64) -> SmsItem {
        SmsItem {
            id,
            thread_id: thread,
            address: address.into(),
            body: format!("m{id}"),
            time,
            outgoing: false,
        }
    }

    fn contact(name: &str, phones: &[&str]) -> ContactItem {
        ContactItem {
            id: name.into(),
            name: name.into(),
            phones: phones.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn groups_conversations_newest_first() {
        let all = [
            sms(1, 7, "0812", 100),
            sms(2, 9, "BANK", 300),
            sms(3, 7, "0812", 200),
        ];
        let list = threads(&all);
        assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), vec![9, 7]);
        assert_eq!(list[1].latest().id, 3);
        let merged = merge(&all, &[sms(3, 7, "0812", 200), sms(4, 7, "0812", 400)], 3);
        assert_eq!(
            merged.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![4, 2, 3]
        );
    }

    #[test]
    fn numbers_match_written_either_way() {
        assert!(same_number("+62 812-3456-7890", "081234567890"));
        assert!(!same_number("081234567890", "081234567891"));
        assert!(same_number("BANK", "bank"));
        assert!(number_matches("0812", "+62 812 111"));
        assert!(number_matches("+62812", "0812 111"));
        assert!(!number_matches("0813", "0812 111"));
    }

    #[test]
    fn finds_contacts_as_the_mac_does() {
        let book = [
            contact("Budi Santoso", &["0812 1111"]),
            contact("José Ramos", &["+62 813 2222"]),
            contact("Ani", &[]),
        ];
        let names = |q: &str| {
            search(&book, q)
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names("bud"), vec!["Budi Santoso"]);
        assert_eq!(names("san"), vec!["Budi Santoso"]);
        assert_eq!(names("jose"), vec!["José Ramos"]);
        assert_eq!(names("0813"), vec!["José Ramos"]);
        assert_eq!(names(""), vec!["Ani", "Budi Santoso", "José Ramos"]);
        assert!(names("xyz").is_empty());
        assert_eq!(section("élan"), "E");
        assert_eq!(section("+62"), "#");
        assert_eq!(initials("Budi Santoso"), "BS");
        assert_eq!(initials("+62812"), "#");
        let by_number = names_by_number(&book);
        assert_eq!(
            name_for(&by_number, "+62 812 1111").as_deref(),
            Some("Budi Santoso")
        );
        assert_eq!(
            name_for(&by_number, "08121111").as_deref(),
            Some("Budi Santoso")
        );
        assert_eq!(name_for(&by_number, "3456").as_deref(), None);
    }
}
