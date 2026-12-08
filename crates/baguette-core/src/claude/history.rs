//! Folders the user already worked in with Claude Code alone, read from Claude Code's own
//! history (`~/.claude/projects`, or `$CLAUDE_CONFIG_DIR/projects`), so they open in Baguette
//! in one click. Read-only: Claude Code's files are never changed, and only the start of the
//! latest conversations is read (where they ran, and their title).

use crate::store::normalize_path;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Only the start of a conversation is read: the folder and the title come first.
const HEAD_BYTES: u64 = 1 << 20;
/// Conversations read per folder, newest first, until the folder and a title are known.
const FILES_READ: usize = 3;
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

    fn hides(&self, norm: &str) -> bool {
        // A drive or the root of the disk ("c:", "").
        !norm.contains('/')
            || self.known.iter().any(|k| k == norm)
            || self.exact.iter().any(|e| e == norm)
            || self.roots.iter().any(|r| norm == r || norm.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }
}

#[derive(Default)]
pub(crate) struct Head {
    /// Every folder the conversation ran in (it can move to another folder on the way).
    pub(crate) cwds: Vec<String>,
    pub(crate) custom_title: Option<String>,
    pub(crate) ai_title: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) first_prompt: Option<String>,
}

pub(crate) fn text(v: &serde_json::Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

/// What a person typed, not what a tool or a command put in the conversation.
pub(crate) fn typed(s: &str) -> bool {
    let s = s.trim_start();
    !s.is_empty() && !s.starts_with('<') && !s.starts_with("Caveat:")
}

fn first_typed(message: &serde_json::Value) -> Option<String> {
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

/// The existing folder whose name Claude Code turned into `name`, found by walking the disk
/// from its root. None when no folder matches (deleted, or a name too long that Claude Code
/// shortened).
fn decode(name: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, rest: &str, depth: usize) -> Option<PathBuf> {
        if rest.is_empty() {
            return Some(dir.to_path_buf());
        }
        if depth > 40 {
            return None;
        }
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let enc = encode(&e.file_name().to_string_lossy());
            if enc.is_empty() {
                continue;
            }
            if rest == enc {
                return Some(e.path());
            }
            if let Some(after) = rest.strip_prefix(enc.as_str()).and_then(|r| r.strip_prefix('-')) {
                if let Some(found) = walk(&e.path(), after, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    if cfg!(windows) {
        let drive = name.chars().next().filter(char::is_ascii_alphabetic)?;
        let rest = name.get(1..)?.strip_prefix("--")?;
        walk(Path::new(&format!("{drive}:\\")), rest, 0)
    } else {
        walk(Path::new("/"), name.strip_prefix('-')?, 0)
    }
}

pub(crate) fn read_head(file: &Path, folder: &str) -> Head {
    let mut head = Head::default();
    let Ok(f) = std::fs::File::open(file) else { return head };
    for line in BufReader::new(f.take(HEAD_BYTES)).split(b'\n').map_while(Result::ok) {
        let Ok(line) = std::str::from_utf8(&line) else { continue };
        let wanted = line.contains("-title\"") || line.contains("\"type\":\"summary\"") || line.contains("\"type\":\"user\"") || line.contains("\"cwd\"");
        if !wanted {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if let Some(cwd) = text(&v["cwd"]) {
            if head.cwds.len() < 8 && !head.cwds.contains(&cwd) {
                head.cwds.push(cwd);
            }
        }
        match v["type"].as_str() {
            // Renamed later in the same file: the last name wins.
            Some("custom-title") => head.custom_title = text(&v["customTitle"]).or(head.custom_title),
            Some("ai-title") => head.ai_title = text(&v["aiTitle"]).or(head.ai_title),
            // Older versions name a conversation with a short summary line.
            Some("summary") if head.summary.is_none() => head.summary = text(&v["summary"]).filter(|s| s.chars().count() <= 120),
            Some("user") if head.first_prompt.is_none() && v["isMeta"] != true => head.first_prompt = first_typed(&v["message"]),
            _ => {}
        }
        if head.cwds.iter().any(|c| encode(c) == folder) && (head.custom_title.is_some() || head.ai_title.is_some()) {
            break;
        }
    }
    head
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

/// The folders Claude Code worked in that still exist and are not hidden, newest first.
/// Two history folders for the same working folder (spelled differently) count as one.
pub fn past_projects(projects_dir: &Path, hide: &Hide) -> Vec<PastProject> {
    let mut found: HashMap<String, PastProject> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(projects_dir) else { return Vec::new() };
    // Hidden places, in Claude Code's spelling: their history folders are skipped unread.
    let hidden_roots: Vec<String> = hide.roots.iter().map(|r| encode(r).to_lowercase()).collect();
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().into_owned();
        let lower = folder.to_lowercase();
        if hidden_roots.iter().any(|r| lower == *r || lower.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('-'))) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(entry.path()) else { continue };
        let mut files: Vec<(i64, PathBuf)> = files
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && p.is_file())
            .map(|p| (modified(&p), p))
            .collect();
        if files.is_empty() {
            continue;
        }
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        let (mut cwds, mut name_given, mut prompt) = (Vec::new(), None, None);
        for (_, f) in files.iter().take(FILES_READ) {
            let head = read_head(f, &folder);
            cwds.extend(head.cwds);
            prompt = prompt.or(head.first_prompt);
            name_given = name_given.or(head.custom_title).or(head.ai_title).or(head.summary);
            if cwds.iter().any(|c| encode(c) == folder) && name_given.is_some() {
                break;
            }
        }
        // The folder this history belongs to: the one Claude Code named it after, as written
        // in a conversation, else found on the disk from the name (a conversation that moved
        // there later), else the first folder seen that still exists.
        let Some(cwd) = cwds
            .iter()
            .find(|c| encode(c) == folder)
            .cloned()
            .or_else(|| decode(&folder).map(|p| p.to_string_lossy().into_owned()))
            .or_else(|| cwds.iter().find(|c| Path::new(c).is_dir()).cloned())
        else {
            continue;
        };
        let named = name_given.is_some();
        let path = PathBuf::from(&cwd);
        let key = normalize_path(&path);
        if hide.hides(&key) || !path.is_dir() {
            continue;
        }
        let last_used = files[0].0;
        let p = found.entry(key).or_insert_with(|| PastProject {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| cwd.clone()),
            path: cwd.clone(),
            conversations: 0,
            last_used: 0,
            title: None,
            named: false,
        });
        p.conversations += files.len() as u32;
        p.named |= named;
        let title = name_given.or(prompt).map(|t| tidy(&t));
        if last_used >= p.last_used {
            p.last_used = last_used;
            p.title = title.or(p.title.take());
        } else if p.title.is_none() {
            p.title = title;
        }
    }
    let mut list: Vec<PastProject> = found.into_values().collect();
    list.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.path.cmp(&b.path)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn session(history: &Path, folder: &str, name: &str, lines: &[serde_json::Value], age_days: u64) {
        let dir = history.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(format!("{name}.jsonl"));
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&f, body).unwrap();
        let when = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(when).unwrap();
    }

    fn user(cwd: &Path, content: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "type": "user", "cwd": cwd.to_string_lossy(), "message": { "role": "user", "content": content } })
    }

    #[test]
    fn lists_the_folders_worked_in_newest_first_with_their_title() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let shop = tmp.path().join("work").join("shop");
        let game = tmp.path().join("work").join("game");
        std::fs::create_dir_all(&shop).unwrap();
        std::fs::create_dir_all(&game).unwrap();

        // The shop: two conversations, the newer one named by the user (renamed once).
        session(&history, "a-shop", "1", &[user(&shop, "make a site".into())], 9);
        session(
            &history,
            "a-shop",
            "2",
            &[
                serde_json::json!({ "type": "custom-title", "customTitle": "First name" }),
                serde_json::json!({ "type": "custom-title", "customTitle": "Shop website" }),
                user(&shop, "add a contact page".into()),
            ],
            2,
        );
        // The game: no title, so what the user first typed (a command output comes before it,
        // and a secret is hidden).
        session(
            &history,
            "a-game",
            "1",
            &[
                serde_json::json!({ "type": "user", "isMeta": true, "cwd": game.to_string_lossy(), "message": { "content": "Caveat: the messages below..." } }),
                user(&game, "<command-name>/clear</command-name>".into()),
                user(&game, serde_json::json!([{ "type": "text", "text": "Make a snake game\nwith key sk-ant-api03-abcdefghijklmnopqrstuvwxyz" }])),
            ],
            5,
        );

        let list = past_projects(&history, &Hide::default());
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "shop");
        assert_eq!(list[0].path, shop.to_string_lossy());
        assert_eq!(list[0].conversations, 2);
        assert_eq!(list[0].title.as_deref(), Some("Shop website"));
        assert!(list[0].named);
        assert_eq!(list[1].name, "game");
        assert!(!list[1].named, "nobody named it: maybe a program's run");
        let t = list[1].title.as_deref().unwrap();
        assert!(t.starts_with("Make a snake game with key"), "{t}");
        assert!(!t.contains("sk-ant-api03"), "secrets are hidden: {t}");
        assert!(list[0].last_used > list[1].last_used);
    }

    #[test]
    fn leaves_out_what_is_gone_known_temporary_or_too_big() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let home = tmp.path().join("home");
        let known = home.join("known");
        let scratch = tmp.path().join("temp").join("run-1");
        let kept = home.join("kept");
        for d in [&known, &scratch, &kept] {
            std::fs::create_dir_all(d).unwrap();
        }
        session(&history, "gone", "1", &[user(&home.join("deleted"), "hi".into())], 1);
        session(&history, "known", "1", &[user(&known, "hi".into())], 1);
        session(&history, "scratch", "1", &[user(&scratch, "hi".into())], 1);
        session(&history, "home", "1", &[user(&home, "hi".into())], 1);
        session(&history, "kept", "1", &[user(&kept, "hi".into())], 1);
        // Another spelling of the same folder (older Claude Code versions lower-cased it on
        // Windows): one entry, both conversations counted.
        let other = if cfg!(windows) { PathBuf::from(kept.to_string_lossy().to_uppercase()) } else { kept.clone() };
        session(&history, "kept-2", "1", &[user(&other, "again".into())], 3);
        // Not a conversation: ignored.
        std::fs::create_dir_all(history.join("memory-only/memory")).unwrap();

        let hide = Hide {
            known: vec![normalize_path(&known)],
            roots: vec![normalize_path(&tmp.path().join("temp"))],
            exact: vec![normalize_path(&home)],
        };
        let list = past_projects(&history, &hide);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].path, kept.to_string_lossy());
        assert_eq!(list[0].conversations, 2);
        assert_eq!(list[0].title.as_deref(), Some("hi"), "the title of the latest conversation");
    }

    #[test]
    fn a_name_given_earlier_beats_the_prompt_of_a_later_run() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let site = tmp.path().join("site");
        std::fs::create_dir_all(&site).unwrap();
        session(&history, "site", "1", &[serde_json::json!({ "type": "ai-title", "aiTitle": "Bakery website" }), user(&site, "make a site".into())], 4);
        session(&history, "site", "2", &[user(&site, "fix the footer".into())], 1);
        let list = past_projects(&history, &Hide::default());
        assert_eq!(list[0].title.as_deref(), Some("Bakery website"));
        assert!(list[0].named);
    }

    #[test]
    fn finds_the_folder_a_conversation_moved_to() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        // The long spelling of the folder, as Claude Code writes it: Windows test machines give
        // the temporary folder a short one ("RUNNER~1"), which no folder on the disk is called.
        let long = std::fs::canonicalize(tmp.path()).unwrap();
        let long = PathBuf::from(long.to_string_lossy().strip_prefix(r"\\?\").map(String::from).unwrap_or_else(|| long.to_string_lossy().into_owned()));
        let site = long.join("my site.v2");
        std::fs::create_dir_all(&site).unwrap();
        let folder = encode(&site.to_string_lossy());
        assert!(!folder.contains(' ') && !folder.contains('.'));
        // Started in a scratch folder that is gone, moved to the site later (not in the part read).
        session(&history, &folder, "1", &[serde_json::json!({ "type": "ai-title", "aiTitle": "Site" }), user(&tmp.path().join("scratch"), "hi".into())], 1);
        let list = past_projects(&history, &Hide::default());
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(normalize_path(Path::new(&list[0].path)), normalize_path(&site));
        assert_eq!(list[0].name, "my site.v2");
    }

    #[test]
    fn skips_history_folders_of_hidden_places_unread() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let run = tmp.path().join("temp").join("run");
        std::fs::create_dir_all(&run).unwrap();
        session(&history, &encode(&run.to_string_lossy()), "1", &[user(&run, "hi".into())], 1);
        let hide = Hide { roots: vec![normalize_path(&tmp.path().join("temp"))], ..Default::default() };
        assert!(past_projects(&history, &hide).is_empty());
        assert_eq!(past_projects(&history, &Hide::default()).len(), 1);
    }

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
