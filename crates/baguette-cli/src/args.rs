//! What was typed, cut into words and options.

/// Options followed by a value.
const WITH_VALUE: &[&str] = &["project", "model", "effort", "turns", "later", "budget", "stop-at", "file", "csv", "pdf", "out", "answer", "in"];
const SWITCHES: &[&str] = &["yes", "files", "quote", "not-urgent", "night", "json", "all", "everywhere", "account", "last", "no-retry", "no-logo", "question", "help", "version"];
const SHORT: &[(&str, &str)] = &[("y", "yes"), ("C", "project"), ("h", "help"), ("V", "version"), ("o", "out"), ("m", "model")];

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Args {
    pub words: Vec<String>,
    pub flags: Vec<(String, String)>,
}

impl Args {
    /// `Err`: the option that does not exist, or that lacks its value.
    pub fn parse(words: impl IntoIterator<Item = String>) -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = words.into_iter();
        while let Some(w) = it.next() {
            if w == "--" {
                a.words.extend(it);
                break;
            }
            let long = if let Some(l) = w.strip_prefix("--") {
                l.to_string()
            } else if let Some(s) = w.strip_prefix('-').filter(|s| !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit())) {
                SHORT.iter().find(|(k, _)| *k == s).map(|(_, l)| l.to_string()).ok_or(w.clone())?
            } else {
                a.words.push(w);
                continue;
            };
            let (name, value) = match long.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (long, None),
            };
            if SWITCHES.contains(&name.as_str()) && value.is_none() {
                a.flags.push((name, String::new()));
            } else if WITH_VALUE.contains(&name.as_str()) {
                let v = value.or_else(|| it.next()).ok_or(w)?;
                a.flags.push((name, v));
            } else {
                return Err(w);
            }
        }
        Ok(a)
    }

    pub fn has(&self, name: &str) -> bool {
        debug_assert!(SWITCHES.contains(&name), "{name}");
        self.flags.iter().any(|(n, _)| n == name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        debug_assert!(WITH_VALUE.contains(&name), "{name}");
        self.flags.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    pub fn values(&self, name: &str) -> Vec<&str> {
        self.flags.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn word(&self, i: usize) -> Option<&str> {
        self.words.get(i).map(String::as_str)
    }

    /// The words from `i` on, as one text.
    pub fn rest(&self, i: usize) -> String {
        self.words.get(i..).unwrap_or_default().join(" ").trim().to_string()
    }
}

/// A line typed in conversation mode: words, with "quotes" around those that contain spaces.
pub fn split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.get_or_insert_default().push(c),
            None if c == '"' => {
                quote = Some('"');
                cur.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(cur.take()),
            None => cur.get_or_insert_default().push(c),
        }
    }
    out.extend(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Args, String> {
        Args::parse(split(line))
    }

    #[test]
    fn options_anywhere_and_text_as_typed() {
        let a = args(r#"run "a site, now" --yes --model=opus -C "C:\my dir" -- --not-an-option"#).unwrap();
        assert_eq!(a.words, ["run", "a site, now", "--not-an-option"]);
        assert!(a.has("yes") && !a.has("json"));
        assert_eq!((a.value("model"), a.value("project")), (Some("opus"), Some("C:\\my dir")));
        assert_eq!(a.rest(1), "a site, now --not-an-option");
        assert_eq!(args("night up -1").unwrap().words, ["night", "up", "-1"]);
    }

    #[test]
    fn a_wrong_option_is_never_ignored() {
        assert_eq!(args("run x --yess"), Err("--yess".into()));
        assert_eq!(args("run x --model"), Err("--model".into()));
        assert_eq!(args("run x --yes=no"), Err("--yes=no".into()));
        assert_eq!(args("run -z"), Err("-z".into()));
    }

    #[test]
    fn an_apostrophe_is_not_a_quote() {
        assert_eq!(split("l'accueil d'abord"), ["l'accueil", "d'abord"]);
        assert_eq!(split(r#"a "" b"#), ["a", "", "b"]);
    }
}
