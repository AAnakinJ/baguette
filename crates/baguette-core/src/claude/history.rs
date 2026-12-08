//! Shared pieces for reading Claude Code's own history (`~/.claude/projects`, or
//! `$CLAUDE_CONFIG_DIR/projects`): where it is, which places are never offered, and how a title
//! or a typed message is told apart. The reading itself is in `conversations`.

use crate::store::normalize_path;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const TITLE_CHARS: usize = 90;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PastProject {
    pub path: String,
    pub name: String,
    /// Conversations Claude Code kept for this folder.
    pub conversations: u32,
    /// Unix seconds of the latest one.
    pub last_used: i64,
    /// The title Claude Code gave the latest conversation, or what the user first typed in it.
    pub title: Option<String>,
    /// A conversation here has a title: someone talked with Claude Code in this folder. Runs
    /// started by a program (`claude -p`, Baguette's own tests) never get one.
    pub named: bool,
}

pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// Where Claude Code keeps one folder of conversations per working folder.
pub fn projects_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("projects"));
    }
    Some(home()?.join(".claude").join("projects"))
}

/// Folders never offered (all compared after `normalize_path`).
#[derive(Debug, Default)]
pub struct Hide {
    /// Already in Baguette.
    pub known: Vec<String>,
    /// Hidden with everything inside: the temporary folder (tests, tools) and Baguette's own
    /// benchmark folder.
    pub roots: Vec<String>,
    /// Hidden themselves: the home folder, far too big to be one project.
    pub exact: Vec<String>,
}

impl Hide {
    pub fn usual(known: impl IntoIterator<Item = String>) -> Self {
        let mut roots = vec![normalize_path(&std::env::temp_dir())];
        let mut exact = Vec::new();
        if let Some(h) = home() {
            roots.push(normalize_path(&h.join("baguette-bench")));
            exact.push(normalize_path(&h));
        }
        Hide { known: known.into_iter().map(|p| normalize_path(Path::new(&p))).collect(), roots, exact }
    }

    pub(crate) fn hides(&self, norm: &str) -> bool {
        // A drive or the root of the disk ("c:", "").
        !norm.contains('/')
            || self.known.iter().any(|k| k == norm)
            || self.exact.iter().any(|e| e == norm)
            || self.roots.iter().any(|r| norm == r || norm.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }
}

pub(crate) fn text(v: &serde_json::Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

/// What a person typed, not what a tool or a command put in the conversation.
pub(crate) fn typed(s: &str) -> bool {
    let s = s.trim_start();
    !s.is_empty() && !s.starts_with('<') && !s.starts_with("Caveat:")
}

pub(crate) fn first_typed(message: &serde_json::Value) -> Option<String> {
    let content = &message["content"];
    if let Some(s) = content.as_str() {
        return Some(s.to_string()).filter(|s| typed(s));
    }
    content.as_array()?.iter().find(|part| part["type"] == "text").and_then(|part| text(&part["text"])).filter(|s| typed(s))
}

/// Claude Code names its history folder after the working folder: every character that is
/// not an ASCII letter or digit becomes "-" ("C:\Users\me\my site" -> "C--Users-me-my-site").
pub(crate) fn encode(path: &str) -> String {
    path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// One line, short, secrets hidden.
pub(crate) fn tidy(title: &str) -> String {
    let one_line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = if one_line.chars().count() > TITLE_CHARS {
        format!("{}…", one_line.chars().take(TITLE_CHARS - 1).collect::<String>().trim_end())
    } else {
        one_line
    };
    crate::redact::redact(&short).into_owned()
}

pub(crate) fn modified(p: &Path) -> i64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_a_drive_and_only_what_is_really_inside_a_root() {
        let hide = Hide { roots: vec!["c:/temp".into()], ..Default::default() };
        assert!(hide.hides("c:"));
        assert!(hide.hides(""));
        assert!(hide.hides("c:/temp"));
        assert!(hide.hides("c:/temp/a"));
        assert!(!hide.hides("c:/temperature"));
        assert!(!hide.hides("c:/users/me/site"));
    }

    #[test]
    fn long_titles_are_cut_on_one_line() {
        let t = tidy(&format!("line one\n\n{}", "word ".repeat(40)));
        assert!(!t.contains('\n'));
        assert!(t.chars().count() <= TITLE_CHARS, "{}", t.chars().count());
        assert!(t.ends_with('…'));
    }
}
