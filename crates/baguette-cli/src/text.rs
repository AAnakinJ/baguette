//! The words (same translation files as the window) and the way amounts, times and dates read.

use baguette_core::settings::{Currency, Settings};
use chrono::{DateTime, Local, TimeZone};
use serde_json::Value;

/// Code and own name of each language, in the window's order.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Español"),
    ("pt", "Português (Brasil)"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("hi", "हिन्दी"),
    ("ar", "العربية"),
    ("id", "Bahasa Indonesia"),
];

fn source(lang: &str) -> &'static str {
    match lang {
        "es" => include_str!("../../../src/locales/es.json"),
        "pt" => include_str!("../../../src/locales/pt.json"),
        "fr" => include_str!("../../../src/locales/fr.json"),
        "de" => include_str!("../../../src/locales/de.json"),
        "ja" => include_str!("../../../src/locales/ja.json"),
        "ko" => include_str!("../../../src/locales/ko.json"),
        "hi" => include_str!("../../../src/locales/hi.json"),
        "ar" => include_str!("../../../src/locales/ar.json"),
        "id" => include_str!("../../../src/locales/id.json"),
        _ => include_str!("../../../src/locales/en.json"),
    }
}

/// The language of the system, when it is one of ours.
pub fn system_language() -> String {
    #[cfg(windows)]
    let name = {
        let mut buf = [0u16; 85];
        let n = unsafe { windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
    };
    #[cfg(not(windows))]
    let name = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    let code: String = name.chars().take(2).collect::<String>().to_lowercase();
    LANGUAGES.iter().find(|(c, _)| *c == code).map_or("en", |(c, _)| c).to_string()
}

pub struct Text {
    pub lang: String,
    words: Value,
    english: Value,
}

impl Text {
    pub fn new(lang: &str) -> Text {
        let read = |l: &str| serde_json::from_str(source(l)).expect("the translation files are valid (tested)");
        Text { lang: lang.to_string(), words: read(lang), english: read("en") }
    }

    /// The sentence of `key` ("night.title"); None when there is none.
    pub fn find(&self, key: &str) -> Option<&str> {
        let look = |v: &'_ Value| -> Option<String> {
            let mut v = v;
            for k in key.split('.') {
                v = v.get(k)?;
            }
            v.as_str().map(str::to_string)
        };
        // Borrowed from the tree that has it.
        let has = |v: &Value| look(v).is_some();
        let tree = if has(&self.words) { &self.words } else if has(&self.english) { &self.english } else { return None };
        key.split('.').try_fold(tree, |v, k| v.get(k)).and_then(Value::as_str)
    }

    pub fn t(&self, key: &str) -> String {
        self.find(key).unwrap_or(key).to_string()
    }

    /// The sentence with its `{{name}}` filled in.
    pub fn tv(&self, key: &str, vars: &[(&str, &str)]) -> String {
        // In one pass: a value that contains `{{…}}` is left as it is.
        let s = self.t(key);
        let mut out = String::with_capacity(s.len());
        let mut rest = s.as_str();
        while let Some(i) = rest.find("{{") {
            out.push_str(&rest[..i]);
            let Some(len) = rest[i..].find("}}") else { break };
            let name = rest[i + 2..i + len].trim();
            out.push_str(vars.iter().find(|(n, _)| *n == name).map_or(&rest[i..i + len + 2], |(_, v)| v));
            rest = &rest[i + len + 2..];
        }
        out.push_str(rest);
        out
    }

    fn comma(&self) -> bool {
        matches!(self.lang.as_str(), "fr" | "es" | "pt" | "de" | "id")
    }

    /// "1 234,56" in French, "1.234,56" in German, "1,234.56" in English.
    pub fn number(&self, v: f64, decimals: usize) -> String {
        let s = format!("{:.*}", decimals, v.abs());
        let (int, dec) = s.split_once('.').unwrap_or((&s, ""));
        let (group, point) = match self.lang.as_str() {
            "fr" => ('\u{a0}', ','),
            _ if self.comma() => ('.', ','),
            _ => (',', '.'),
        };
        let mut out = String::new();
        if v < 0.0 && s.chars().any(|c| c.is_ascii_digit() && c != '0') {
            out.push('-');
        }
        for (i, c) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 {
                out.push(group);
            }
            out.push(c);
        }
        if !dec.is_empty() {
            out.push(point);
            out.push_str(dec);
        }
        out
    }

    /// An amount already in its currency.
    pub fn amount(&self, v: f64, c: Currency) -> String {
        // Below a cent, its first digit ("0,002 €"), not "0,00 €" as if it were free.
        let decimals = if v > 0.0 && v < 0.005 { (-v.log10()).ceil().clamp(3.0, 8.0) as usize } else { 2 };
        let v = if decimals > 2 { (v * 10f64.powi(decimals as i32)).round() / 10f64.powi(decimals as i32) } else { v };
        self.sign(&self.number(v, decimals), if c == Currency::Eur { "€" } else { "$" })
    }

    fn sign(&self, n: &str, sign: &str) -> String {
        match self.lang.as_str() {
            "fr" | "es" | "de" | "ar" => format!("{n}\u{a0}{sign}"),
            "pt" | "id" => format!("{sign}\u{a0}{n}"),
            _ => format!("{sign}{n}"),
        }
    }

    /// Dollars at list price, shown in the person's currency.
    pub fn money(&self, usd: f64, s: &Settings) -> String {
        self.amount(if s.currency == Currency::Eur { usd * s.usd_to_eur } else { usd }, s.currency)
    }

    /// Dollars at the API list price.
    pub fn dollars(&self, usd: f64) -> String {
        self.sign(&self.number(usd, if usd < 10.0 { 2 } else { 0 }), "$")
    }

    pub fn percent(&self, pct: f64) -> String {
        let pct = pct.max(0.0);
        let tenth = (pct * 10.0).round() / 10.0;
        let n = self.number(pct, usize::from(pct < 10.0 && tenth.fract() != 0.0));
        if matches!(self.lang.as_str(), "fr" | "es" | "de") { format!("{n}\u{a0}%") } else { format!("{n}%") }
    }
}

/// "7 s", "2 min 05 s", "1 h 12 min".
pub fn duration(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {:02} s", s / 60, s % 60),
        _ => minutes((s / 60) as u32),
    }
}

pub fn minutes(m: u32) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

/// A large count, short: "950", "12.3k", "6.2M".
pub fn compact(n: u64) -> String {
    let short = |v: f64, unit: &str| if v < 100.0 { format!("{}{unit}", (v * 10.0).round() / 10.0) } else { format!("{}{unit}", v.round()) };
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => short(n as f64 / 1e3, "k"),
        1_000_000..1_000_000_000 => short(n as f64 / 1e6, "M"),
        _ => short(n as f64 / 1e9, "B"),
    }
}

fn local(ts: i64) -> DateTime<Local> {
    Local.timestamp_opt(ts, 0).single().unwrap_or_default()
}

/// Dates read the same in every language: 2026-12-14 09:41.
pub fn date(ts: i64) -> String {
    local(ts).format("%Y-%m-%d %H:%M").to_string()
}

pub fn day(ts: i64) -> String {
    local(ts).format("%Y-%m-%d").to_string()
}

/// Only the time when it is today.
pub fn moment(ts: i64) -> String {
    let d = local(ts);
    if d.date_naive() == Local::now().date_naive() { d.format("%H:%M").to_string() } else { date(ts) }
}

/// Next time the clock shows "HH:MM", in unix seconds.
pub fn next_at(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.trim().split_once(':')?;
    let time = chrono::NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, 0)?;
    let now = Local::now();
    let today = now.date_naive().and_time(time);
    let day = if today > now.naive_local() { today } else { today + chrono::Days::new(1) };
    Local.from_local_datetime(&day).earliest().map(|d| d.timestamp())
}

/// First and last+1 second of a month written "2026-12" (the current one by default).
pub fn month(text: Option<&str>) -> Option<(i64, i64, String)> {
    let first = match text {
        Some(t) => chrono::NaiveDate::parse_from_str(&format!("{t}-01"), "%Y-%m-%d").ok()?,
        None => chrono::Datelike::with_day(&Local::now().date_naive(), 1)?,
    };
    let start = |d: chrono::NaiveDate| Local.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest().map(|d| d.timestamp());
    Some((start(first)?, start(first.checked_add_months(chrono::Months::new(1))?)?, first.format("%Y-%m").to_string()))
}

/// One line, cut to `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max { s } else { format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>().trim_end()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_follow_the_language() {
        let fr = Text::new("fr");
        assert_eq!(fr.amount(1234.5, Currency::Eur), "1\u{a0}234,50\u{a0}€");
        assert_eq!(fr.percent(9.04), "9\u{a0}%");
        assert_eq!(fr.percent(9.46), "9,5\u{a0}%");
        assert_eq!(Text::new("en").amount(1234.5, Currency::Usd), "$1,234.50");
        assert_eq!(Text::new("de").number(1234.5, 2), "1.234,50");
        assert_eq!(Text::new("en").number(-0.001, 2), "0.00");
        // A tiny spending is not shown as free.
        assert_eq!(fr.amount(0.0018, Currency::Eur), "0,002\u{a0}€");
        assert_eq!(Text::new("en").amount(0.0008, Currency::Usd), "$0.0008");
        assert_eq!(fr.amount(0.0, Currency::Eur), "0,00\u{a0}€");
        assert_eq!(fr.amount(0.006, Currency::Eur), "0,01\u{a0}€");
    }

    #[test]
    fn values_are_filled_in_once() {
        let en = Text::new("en");
        assert_eq!(en.tv("task.actualCost", &[("amount", "{{amount}}")]), "Actual cost: {{amount}}");
        assert_eq!(en.t("no.such.key"), "no.such.key");
        assert!(en.find("cli.prompt").is_some());
    }

    #[test]
    fn every_language_has_every_sentence_of_the_terminal() {
        for (lang, _) in LANGUAGES {
            let words: Value = serde_json::from_str(source(lang)).unwrap();
            let en: Value = serde_json::from_str(source("en")).unwrap();
            for (k, _) in en["cli"].as_object().unwrap() {
                assert!(!words["cli"][k].is_null(), "{lang}: cli.{k}");
            }
        }
    }

    #[test]
    fn times() {
        assert_eq!(duration(7_400), "7 s");
        assert_eq!(duration(125_000), "2 min 05 s");
        assert_eq!(minutes(65), "1 h 05 min");
        assert_eq!(compact(12_345), "12.3k");
        assert!(next_at("25:00").is_none());
        assert!(next_at("07:00").unwrap() > Local::now().timestamp());
        let (a, b, name) = month(Some("2026-02")).unwrap();
        assert_eq!(name, "2026-02");
        assert!((b - a) / 86_400 >= 27);
        assert!(month(Some("février")).is_none());
    }
}
