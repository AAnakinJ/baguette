//! Every conversation Claude Code kept, with or without Baguette, read from its own history
//! (`~/.claude/projects/<start folder>/<id>.jsonl`). Read-only: Claude Code's files are never
//! changed, except its own "keep conversations N days" setting when the user asks.
//!
//! Claude Code files a conversation under the folder it STARTED in, even when it then worked
//! somewhere else (started in "Desktop\Python", then worked in "C:\Game"). Baguette files it
//! under the folder where it really worked: the folder most of its lines ran in, or the top one
//! of that folder's parents it also worked in ("C:\Game\Assets" -> "C:\Game").
//!
//! A conversation is shown in plain words: what the person typed, what Claude answered, the
//! plans and step lists, one short line per action ("edited index.html"), where it was
//! summarised to free room (compaction: everything before stays readable), and the files it
//! wrote. Tool outputs, hidden reasoning and system notes are left out; secrets are hidden.

use super::history::{encode, first_typed, home, modified, text, tidy, typed, Hide, PastProject};
use crate::store::normalize_path;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Longest text kept for one message, plan or action line.
const TEXT_CHARS: usize = 40_000;
const ACTION_CHARS: usize = 160;
/// A parent folder counts as the place of work only with this share of the lines (or more).
const PARENT_MIN_LINES: u64 = 20;
/// Claude Code's own default when its setting is absent.
pub const DEFAULT_KEEP_DAYS: u32 = 30;

// ---------------------------------------------------------------------------------------------
// Index: one line per conversation file, rebuilt only for files that changed.

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Indexed {
    pub id: String,
    /// The conversation file.
    pub file: String,
    pub size: u64,
    pub mtime: i64,
    /// Where it really worked, as written on the disk ("C:\Game"). None: no line says.
    pub folder: Option<String>,
    /// The name Claude Code or the person gave it (the last one wins).
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub started_at: i64,
    /// Times Claude Code summarised it to free room.
    pub compactions: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub files: Vec<Indexed>,
}

/// "/c/Game" (Git Bash) -> "C:\Game" on Windows; other paths unchanged.
fn native(raw: &str) -> String {
    if cfg!(windows) {
        let b = raw.as_bytes();
        if b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/') {
            let rest = raw.get(3..).unwrap_or("").replace('/', "\\");
            return format!("{}:\\{rest}", (b[1] as char).to_ascii_uppercase());
        }
    }
    raw.to_string()
}

/// The JSON string value that follows `"key":"` in a line, unescaped.
fn string_after(line: &str, key: &str) -> Option<String> {
    let start = line.find(key)? + key.len();
    let bytes = line.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return serde_json::from_str::<String>(&format!("\"{}\"", &line[start..i])).ok(),
            _ => i += 1,
        }
    }
    None
}

/// `key` is `top` or inside it (both compared forms).
fn within(key: &str, top: &str) -> bool {
    key == top || key.strip_prefix(top).is_some_and(|rest| rest.starts_with('/'))
}

/// Paths counted by folder: compared form -> (form shown, count).
type Votes = HashMap<String, (String, u64)>;

fn vote(votes: &mut Votes, shown: String, n: u64) {
    let key = normalize_path(Path::new(&shown));
    let e = votes.entry(key).or_insert((shown.clone(), 0));
    // Prefer the spelling with a drive letter or backslashes (the one Windows shows).
    if shown.contains('\\') && !e.0.contains('\\') {
        e.0 = shown;
    }
    e.1 += n;
}

fn top(votes: &Votes) -> Option<(&String, &(String, u64))> {
    votes.iter().max_by(|a, b| a.1 .1.cmp(&b.1 .1).then_with(|| b.0.cmp(a.0)))
}

/// The folder holding the project `dir` is in: the nearest one with a `.git` folder, never the
/// home folder or a drive. Remembered per refresh, as it reads the disk.
fn repo_root(dir: &str, seen: &mut HashMap<String, Option<String>>) -> Option<String> {
    if let Some(r) = seen.get(dir) {
        return r.clone();
    }
    let home = home().map(|h| normalize_path(&h));
    let found = Path::new(dir)
        .ancestors()
        .take_while(|a| a.parent().is_some() && Some(normalize_path(a)) != home)
        .find(|a| a.join(".git").exists())
        .map(|a| a.to_string_lossy().into_owned());
    seen.insert(dir.to_string(), found.clone());
    found
}

/// Where a conversation really worked:
/// 1. the project of the files it wrote or edited, when it wrote any (outside hidden places);
/// 2. else the folder most of its lines ran in, the folder it started in losing to another
///    one with a fair share of the lines (Claude Code notes every line of the session in its
///    starting folder, even while working elsewhere);
/// 3. raised to its project folder (with `.git`), else to the top parent folder it also
///    worked in. A drive, the root or the home folder is never chosen as a parent.
fn place_of_work(cwds: &HashMap<String, u64>, start: Option<&str>, edits: &HashMap<String, u64>, skip: &Hide, seen: &mut HashMap<String, Option<String>>) -> Option<String> {
    let mut by_key = Votes::new();
    for (raw, n) in cwds {
        vote(&mut by_key, native(raw), *n);
    }
    let total: u64 = by_key.values().map(|v| v.1).sum();
    let mut by_edit = Votes::new();
    // Claude Code's own files (memory, plans) say nothing about the project.
    let config = config_dir().map(|c| normalize_path(&c));
    for (raw, n) in edits {
        let file = native(raw);
        let key = normalize_path(Path::new(&file));
        if skip.roots.iter().any(|r| within(&key, r)) || config.as_deref().is_some_and(|c| within(&key, c)) {
            continue;
        }
        let Some(dir) = Path::new(&file).parent().map(|d| d.to_string_lossy().into_owned()) else { continue };
        let root = repo_root(&dir, seen)
            .or_else(|| by_key.iter().filter(|(k, _)| within(&key, k)).max_by_key(|(k, _)| k.len()).map(|(_, (s, _))| s.clone()))
            .unwrap_or(dir);
        vote(&mut by_edit, root, *n);
    }
    let chosen = if let Some((_, (shown, _))) = top(&by_edit) {
        shown.clone()
    } else {
        let start_key = start.map(|s| normalize_path(Path::new(&native(s))));
        let (main_key, (main_shown, _)) = top(&by_key)?;
        let fair = PARENT_MIN_LINES.max(total / 10);
        let elsewhere = by_key.iter().filter(|(k, (_, n))| Some(*k) != start_key.as_ref() && *n >= fair).max_by_key(|(_, (_, n))| *n);
        match elsewhere {
            Some((_, (shown, _))) if Some(main_key) == start_key.as_ref() => shown.clone(),
            _ => main_shown.clone(),
        }
    };
    if let Some(root) = repo_root(&chosen, seen) {
        return Some(root);
    }
    let key = normalize_path(Path::new(&chosen));
    let n_chosen = by_key.get(&key).map_or(0, |v| v.1);
    let home = home().map(|h| normalize_path(&h));
    let floor = PARENT_MIN_LINES.max(total / 50);
    let parent = by_key
        .iter()
        .filter(|(k, (_, n))| **k != key && within(&key, k) && k.contains('/') && Some(k.as_str()) != home.as_deref() && (*n >= floor || *n >= n_chosen))
        .min_by_key(|(k, _)| k.len());
    Some(parent.map_or(chosen, |(_, (shown, _))| shown.clone()))
}

fn unix(ts: &serde_json::Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts.as_str()?).ok().map(|d| d.timestamp())
}

/// Reads one conversation file whole (lines are only searched, few are parsed).
fn scan(file: &Path, id: &str, size: u64, mtime: i64, hide: &Hide, seen: &mut HashMap<String, Option<String>>) -> Indexed {
    let mut out = Indexed { id: id.to_string(), file: file.to_string_lossy().into_owned(), size, mtime, folder: None, title: None, first_prompt: None, last_prompt: None, started_at: 0, compactions: 0 };
    let Ok(f) = std::fs::File::open(file) else { return out };
    let (mut cwds, mut edits, mut start) = (HashMap::<String, u64>::new(), HashMap::<String, u64>::new(), None);
    let (mut custom, mut ai, mut summary) = (None, None, None);
    for line in BufReader::with_capacity(1 << 20, f).split(b'\n').map_while(Result::ok) {
        let Ok(line) = std::str::from_utf8(&line) else { continue };
        if let Some(cwd) = string_after(line, "\"cwd\":\"") {
            if start.is_none() {
                start = Some(cwd.clone());
            }
            *cwds.entry(cwd).or_default() += 1;
        }
        let writes = ["\"name\":\"Write\"", "\"name\":\"Edit\"", "\"name\":\"MultiEdit\"", "\"name\":\"NotebookEdit\""];
        if line.contains("\"type\":\"tool_use\"") && line.contains("\"type\":\"assistant\"") && writes.iter().any(|w| line.contains(w)) {
            if let Some(path) = string_after(line, "\"file_path\":\"").or_else(|| string_after(line, "\"notebook_path\":\"")) {
                *edits.entry(path).or_default() += 1;
            }
        }
        if out.started_at == 0 {
            if let Some(t) = string_after(line, "\"timestamp\":\"").and_then(|t| unix(&serde_json::Value::String(t))) {
                out.started_at = t;
            }
        }
        if line.contains("\"isCompactSummary\":true") {
            out.compactions += 1;
            continue;
        }
        // Small bookkeeping lines: titles and the last thing typed.
        let small = line.len() < 8192;
        let kind = |k: &str| small && line.contains(&format!("\"type\":\"{k}\""));
        if kind("custom-title") {
            custom = string_after(line, "\"customTitle\":\"").filter(|s| !s.trim().is_empty()).or(custom);
        } else if kind("ai-title") {
            ai = string_after(line, "\"aiTitle\":\"").filter(|s| !s.trim().is_empty()).or(ai);
        } else if kind("summary") && summary.is_none() {
            summary = string_after(line, "\"summary\":\"").filter(|s| s.chars().count() <= 120);
        } else if kind("last-prompt") {
            out.last_prompt = string_after(line, "\"lastPrompt\":\"").filter(|s| typed(s)).or(out.last_prompt.take());
        } else if out.first_prompt.is_none() && line.contains("\"type\":\"user\"") && !line.contains("\"isMeta\":true") && !line.contains("\"isSidechain\":true") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                out.first_prompt = first_typed(&v["message"]);
            }
        }
    }
    out.folder = place_of_work(&cwds, start.as_deref(), &edits, hide, seen);
    out.title = custom.or(ai).or(summary).as_deref().and_then(|t| text(&serde_json::Value::String(t.to_string())));
    out.first_prompt = out.first_prompt.map(|p| tidy(&p));
    out.last_prompt = out.last_prompt.map(|p| tidy(&p));
    if out.started_at == 0 {
        out.started_at = mtime;
    }
    out
}

/// The index of every conversation file under `projects_dir`, reusing `old` for files that did
/// not change. History folders of hidden places (temporary folder, benchmarks) are skipped
/// unread, as are sub-agent files.
pub fn refresh(projects_dir: &Path, old: &Index, hide: &Hide) -> Index {
    let known: HashMap<&str, &Indexed> = old.files.iter().map(|f| (f.file.as_str(), f)).collect();
    let hidden_roots: Vec<String> = hide.roots.iter().map(|r| encode(r).to_lowercase()).collect();
    let mut files = Vec::new();
    let mut seen = HashMap::new();
    let Ok(rd) = std::fs::read_dir(projects_dir) else { return Index::default() };
    for dir in rd.flatten() {
        if !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let lower = dir.file_name().to_string_lossy().to_lowercase();
        if hidden_roots.iter().any(|r| lower == *r || lower.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('-'))) {
            continue;
        }
        let Ok(inner) = std::fs::read_dir(dir.path()) else { continue };
        for p in inner.flatten().map(|e| e.path()) {
            if !(p.extension().is_some_and(|x| x == "jsonl") && p.is_file()) {
                continue;
            }
            let Some(id) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let mtime = modified(&p);
            let path = p.to_string_lossy();
            match known.get(path.as_ref()) {
                Some(k) if k.size == size && k.mtime == mtime => files.push((*k).clone()),
                _ => files.push(scan(&p, &id, size, mtime, hide, &mut seen)),
            }
        }
    }
    files.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.id.cmp(&b.id)));
    Index { files }
}

/// The project a conversation belongs to: the deepest of `projects` its place of work is in.
fn owner<'a>(folder: &str, projects: &'a [String]) -> Option<&'a String> {
    let key = normalize_path(Path::new(folder));
    projects.iter().filter(|p| within(&key, &normalize_path(Path::new(p.as_str())))).max_by_key(|p| p.len())
}

// ---------------------------------------------------------------------------------------------
// Lists

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    /// The last thing typed (else the first): tells apart conversations with the same title.
    pub subtitle: Option<String>,
    /// Unix seconds: first message, and last change of the file.
    pub started_at: i64,
    pub updated_at: i64,
    pub size_bytes: u64,
    pub compactions: u32,
    /// Where it worked.
    pub folder: String,
    /// The Baguette task that ran this conversation; None = Claude Code alone.
    pub task_id: Option<String>,
}

/// The conversations of `project` (newest first): those that worked in it or in one of its
/// folders, unless another project in `projects` is closer. `tasks` maps a conversation id to
/// the Baguette task that ran it and that task's request (its title here).
pub fn list(index: &Index, project: &str, projects: &[String], tasks: &HashMap<String, (String, String)>) -> Vec<ConversationSummary> {
    let me = normalize_path(Path::new(project));
    index
        .files
        .iter()
        .filter_map(|f| {
            let task = tasks.get(&f.id);
            let mine = match &f.folder {
                Some(folder) => owner(folder, projects).is_some_and(|p| normalize_path(Path::new(p)) == me),
                None => false,
            };
            if !mine && task.is_none() {
                return None;
            }
            let title = task.map(|(_, r)| r.clone()).or(f.title.clone()).or(f.first_prompt.clone()).or(f.last_prompt.clone())?;
            let subtitle = f.last_prompt.clone().or(f.first_prompt.clone()).filter(|s| *s != title);
            Some(ConversationSummary {
                id: f.id.clone(),
                title: tidy(&title),
                subtitle,
                started_at: f.started_at,
                updated_at: f.mtime,
                size_bytes: f.size,
                compactions: f.compactions,
                folder: f.folder.clone().unwrap_or_default(),
                task_id: task.map(|(t, _)| t.clone()),
            })
        })
        .collect()
}

/// Folders worked in with Claude Code that are not projects yet (nor inside one), still on the
/// disk and not hidden, newest first. A folder inside another suggested one is counted there.
pub fn suggestions(index: &Index, projects: &[String], hide: &Hide) -> Vec<PastProject> {
    let mut by: BTreeMap<String, PastProject> = BTreeMap::new();
    for f in &index.files {
        let Some(folder) = &f.folder else { continue };
        let key = normalize_path(Path::new(folder));
        if owner(folder, projects).is_some() || hide.hides(&key) || !Path::new(folder).is_dir() {
            continue;
        }
        let p = by.entry(key).or_insert_with(|| PastProject {
            name: Path::new(folder).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| folder.clone()),
            path: folder.clone(),
            conversations: 0,
            last_used: 0,
            title: None,
            named: false,
        });
        p.conversations += 1;
        p.named |= f.title.is_some();
        if f.mtime >= p.last_used {
            p.last_used = f.mtime;
            p.title = f.title.clone().or(f.first_prompt.clone()).map(|t| tidy(&t)).or(p.title.take());
        }
    }
    // Fold sub-folders into a suggested parent.
    let keys: Vec<String> = by.keys().cloned().collect();
    for k in &keys {
        if let Some(parent) = keys.iter().filter(|p| *p != k && within(k, p)).min_by_key(|p| p.len()) {
            if let Some(child) = by.remove(k) {
                let p = by.get_mut(parent).expect("parent kept");
                p.conversations += child.conversations;
                p.named |= child.named;
                if child.last_used > p.last_used {
                    p.last_used = child.last_used;
                    p.title = child.title.or(p.title.take());
                }
            }
        }
    }
    let mut list: Vec<PastProject> = by.into_values().collect();
    list.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.path.cmp(&b.path)));
    list
}

// ---------------------------------------------------------------------------------------------
// One conversation

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// What the person typed.
    You { text: String, at: i64 },
    /// What Claude answered.
    Claude { text: String, at: i64 },
    /// A plan Claude asked to approve.
    Plan { text: String, at: i64 },
    /// A step list and where it stood.
    Steps { steps: Vec<Step>, at: i64 },
    /// One thing Claude did, in a short line.
    Action { tool: String, what: String, at: i64 },
    /// Claude Code summarised everything above to free room; `text` is that summary.
    Compacted { text: String, at: i64 },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub text: String,
    /// "pending", "in_progress" or "completed".
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileTouched {
    pub path: String,
    /// Written whole at least once (created or replaced), else only edited.
    pub written: bool,
    pub edits: u32,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub started_at: i64,
    pub updated_at: i64,
    pub folder: String,
    pub entries: Vec<Entry>,
    pub files: Vec<FileTouched>,
}

/// Claude Code's own folder (`$CLAUDE_CONFIG_DIR`, else `~/.claude`).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(home()?.join(".claude"))
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    let out = if s.chars().count() > max { format!("{}…", s.chars().take(max - 1).collect::<String>().trim_end()) } else { s.to_string() };
    crate::redact::redact(&out).into_owned()
}

fn one_line(s: &str, max: usize) -> String {
    clip(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

fn str_of<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// The short name shown for a tool: "Bash", "Write", "navigate" for "mcp__Claude_Browser__navigate".
fn tool_label(name: &str) -> String {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.rsplit("__").next().unwrap_or(rest).to_string(),
        None => name.to_string(),
    }
}

/// What one action did, in a short line, or None for actions with nothing to say.
fn action_what(name: &str, input: &serde_json::Value) -> Option<String> {
    let s = match name {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Read" => file_name(str_of(input, "file_path").or(str_of(input, "notebook_path"))?),
        "Bash" | "PowerShell" => str_of(input, "description").or(str_of(input, "command"))?.to_string(),
        "Grep" | "Glob" => str_of(input, "pattern")?.to_string(),
        "WebFetch" => str_of(input, "url")?.to_string(),
        "WebSearch" => str_of(input, "query")?.to_string(),
        "Agent" | "Task" => str_of(input, "description").or(str_of(input, "prompt"))?.to_string(),
        "Skill" => str_of(input, "skill")?.to_string(),
        "AskUserQuestion" => input["questions"].as_array()?.iter().filter_map(|q| str_of(q, "question")).collect::<Vec<_>>().join(" · "),
        _ => ["description", "url", "query", "title", "action", "name", "path"].iter().find_map(|k| str_of(input, k))?.to_string(),
    };
    Some(one_line(&s, ACTION_CHARS)).filter(|s| !s.is_empty())
}

fn steps_of(input: &serde_json::Value) -> Option<Vec<Step>> {
    let list = input["todos"].as_array().or(input["items"].as_array())?;
    let steps: Vec<Step> = list
        .iter()
        .filter_map(|t| {
            let text = str_of(t, "content").or(str_of(t, "activeForm")).or(str_of(t, "text"))?;
            Some(Step { text: one_line(text, ACTION_CHARS), status: str_of(t, "status").unwrap_or("pending").to_string() })
        })
        .collect();
    Some(steps).filter(|s| !s.is_empty())
}

/// The text a person typed in one message, without notes added by the program.
fn typed_text(content: &serde_json::Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string()).filter(|s| typed(s));
    }
    let parts: Vec<String> = content
        .as_array()?
        .iter()
        .filter_map(|p| match p["type"].as_str() {
            Some("text") => p["text"].as_str().filter(|s| typed(s)).map(str::to_string),
            Some("image") => Some("[image]".to_string()),
            _ => None,
        })
        .collect();
    Some(parts.join("\n\n")).filter(|s| !s.trim().is_empty())
}

/// All the text of a message, whatever its shape (for the compaction summary).
fn all_text(content: &serde_json::Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    content.as_array().map(|a| a.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n\n")).unwrap_or_default()
}

/// Adds Claude's text to the last entry when it also came from Claude.
fn push_claude(entries: &mut Vec<Entry>, text: String, at: i64) {
    if let Some(Entry::Claude { text: last, .. }) = entries.last_mut() {
        last.push_str("\n\n");
        last.push_str(&text);
        return;
    }
    entries.push(Entry::Claude { text, at });
}

/// One conversation file in plain words, from its first line to its last (compactions
/// included). `title` replaces the indexed one (a Baguette task's request).
pub fn read(info: &Indexed, title: Option<String>) -> Option<Conversation> {
    let f = std::fs::File::open(&info.file).ok()?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut files: BTreeMap<String, FileTouched> = BTreeMap::new();
    for line in BufReader::with_capacity(1 << 20, f).split(b'\n').map_while(Result::ok) {
        let Ok(line) = std::str::from_utf8(&line) else { continue };
        let user = line.contains("\"type\":\"user\"");
        if !user && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let at = unix(&v["timestamp"]).unwrap_or(0);
        if v["isCompactSummary"] == true {
            entries.push(Entry::Compacted { text: clip(&all_text(&v["message"]["content"]), TEXT_CHARS), at });
            continue;
        }
        match v["type"].as_str() {
            Some("user") => {
                if let Some(text) = typed_text(&v["message"]["content"]) {
                    entries.push(Entry::You { text: clip(&text, TEXT_CHARS), at });
                }
            }
            Some("assistant") => {
                let Some(parts) = v["message"]["content"].as_array() else { continue };
                for p in parts {
                    match p["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = p["text"].as_str().filter(|t| !t.trim().is_empty()) {
                                push_claude(&mut entries, clip(t, TEXT_CHARS), at);
                            }
                        }
                        Some("tool_use") => {
                            let name = p["name"].as_str().unwrap_or("");
                            let input = &p["input"];
                            if name == "ExitPlanMode" {
                                if let Some(plan) = str_of(input, "plan") {
                                    entries.push(Entry::Plan { text: clip(plan, TEXT_CHARS), at });
                                }
                                continue;
                            }
                            if name == "TodoWrite" || name.ends_with("__update_plan") {
                                if let Some(steps) = steps_of(input) {
                                    entries.push(Entry::Steps { steps, at });
                                }
                                continue;
                            }
                            // Bookkeeping of the desktop app: nothing to show.
                            if name.starts_with("mcp__ccd_") || name == "ToolSearch" {
                                continue;
                            }
                            if let Some(fp) = str_of(input, "file_path").or(str_of(input, "notebook_path")) {
                                let edit = matches!(name, "Edit" | "MultiEdit" | "NotebookEdit");
                                if name == "Write" || edit {
                                    let f = files.entry(fp.to_string()).or_insert_with(|| FileTouched { path: fp.to_string(), written: false, edits: 0, exists: false });
                                    f.written |= name == "Write";
                                    f.edits += u32::from(edit);
                                }
                            }
                            if let Some(what) = action_what(name, input) {
                                entries.push(Entry::Action { tool: tool_label(name), what, at });
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let files = files
        .into_values()
        .map(|mut f| {
            f.exists = Path::new(&f.path).is_file();
            f.path = crate::redact::redact(&f.path).into_owned();
            f
        })
        .collect();
    let title = title.or(info.title.clone()).or(info.first_prompt.clone()).unwrap_or_else(|| info.id.clone());
    Some(Conversation {
        id: info.id.clone(),
        title: tidy(&title),
        started_at: info.started_at,
        updated_at: info.mtime,
        folder: info.folder.clone().unwrap_or_default(),
        entries,
        files,
    })
}

// ---------------------------------------------------------------------------------------------
// How long Claude Code keeps conversations

/// How many days Claude Code keeps conversations (its `cleanupPeriodDays` setting).
pub fn keep_days(config_dir: &Path) -> u32 {
    std::fs::read_to_string(config_dir.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["cleanupPeriodDays"].as_u64())
        .map_or(DEFAULT_KEEP_DAYS, |d| d.min(u64::from(u32::MAX)) as u32)
}

/// Sets Claude Code's `cleanupPeriodDays`, keeping every other setting as it was. A settings
/// file that cannot be read as JSON is left untouched.
pub fn set_keep_days(config_dir: &Path, days: u32) -> crate::Result<()> {
    let file = config_dir.join("settings.json");
    let mut v = match std::fs::read_to_string(&file) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str::<serde_json::Value>(&s).map_err(|_| crate::Error::Invalid("claude_settings_unreadable".into()))?,
        Ok(_) => serde_json::json!({}),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e.into()),
    };
    let Some(obj) = v.as_object_mut() else { return Err(crate::Error::Invalid("claude_settings_unreadable".into())) };
    obj.insert("cleanupPeriodDays".into(), days.into());
    std::fs::create_dir_all(config_dir)?;
    let tmp = config_dir.join("settings.json.baguette-tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&v).map_err(|e| crate::Error::Invalid(e.to_string()))? + "\n")?;
    std::fs::rename(&tmp, &file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(history: &Path, start: &Path, id: &str, lines: &[serde_json::Value]) -> PathBuf {
        let dir = history.join(encode(&start.to_string_lossy()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(format!("{id}.jsonl"));
        std::fs::write(&f, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        f
    }

    fn user(cwd: &Path, text: serde_json::Value, ts: &str) -> serde_json::Value {
        json!({ "type": "user", "cwd": cwd.to_string_lossy(), "timestamp": ts, "message": { "role": "user", "content": text } })
    }

    fn claude(cwd: &Path, parts: serde_json::Value, ts: &str) -> serde_json::Value {
        json!({ "type": "assistant", "cwd": cwd.to_string_lossy(), "timestamp": ts, "message": { "role": "assistant", "content": parts } })
    }

    fn no_hide() -> Hide {
        Hide::default()
    }

    fn sample(cwd: &Path) -> Vec<serde_json::Value> {
        let page = cwd.join("index.html").to_string_lossy().into_owned();
        vec![
            json!({ "type": "ai-title", "aiTitle": "Bakery site" }),
            user(cwd, json!("Make a site for my bakery"), "2026-12-01T10:00:00Z"),
            user(cwd, json!([{ "type": "text", "text": "<system-reminder>hidden</system-reminder>" }]), "2026-12-01T10:00:01Z"),
            claude(cwd, json!([{ "type": "thinking", "thinking": "secret thoughts" }, { "type": "text", "text": "Here is the plan." }]), "2026-12-01T10:00:02Z"),
            claude(cwd, json!([{ "type": "tool_use", "name": "ExitPlanMode", "input": { "plan": "# Plan\n1. Home page" } }]), "2026-12-01T10:00:03Z"),
            claude(cwd, json!([{ "type": "tool_use", "name": "TodoWrite", "input": { "todos": [{ "content": "Write the page", "status": "completed" }, { "content": "Check it", "status": "in_progress" }] } }]), "2026-12-01T10:00:04Z"),
            claude(cwd, json!([{ "type": "tool_use", "name": "Write", "input": { "file_path": page, "content": "<html>" } }]), "2026-12-01T10:00:05Z"),
            user(cwd, json!([{ "type": "tool_result", "content": "File written" }]), "2026-12-01T10:00:06Z"),
            json!({ "type": "user", "isCompactSummary": true, "cwd": cwd.to_string_lossy(), "timestamp": "2026-12-01T10:00:06Z", "message": { "role": "user", "content": "This session is being continued. Summary: the home page is written." } }),
            claude(cwd, json!([{ "type": "tool_use", "name": "Edit", "input": { "file_path": page, "old_string": "a", "new_string": "b" } }]), "2026-12-01T10:00:07Z"),
            claude(cwd, json!([{ "type": "tool_use", "name": "Bash", "input": { "command": "npm test", "description": "Run the tests" } }]), "2026-12-01T10:00:08Z"),
            claude(cwd, json!([{ "type": "tool_use", "name": "mcp__ccd_turn__wrap_up", "input": { "recap": "x" } }]), "2026-12-01T10:00:09Z"),
            json!({ "type": "assistant", "isSidechain": true, "timestamp": "2026-12-01T10:00:10Z", "message": { "content": [{ "type": "text", "text": "sub-agent talk" }] } }),
            claude(cwd, json!([{ "type": "text", "text": "Done, key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 removed." }]), "2026-12-01T10:00:11Z"),
            claude(cwd, json!([{ "type": "text", "text": "Open index.html." }]), "2026-12-01T10:00:12Z"),
            json!({ "type": "last-prompt", "lastPrompt": "Make the title bigger" }),
        ]
    }

    #[test]
    fn reads_a_conversation_in_plain_words_compactions_included() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let project = tmp.path().join("bakery");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("index.html"), "<html>").unwrap();
        write(&history, &project, "abc-1", &sample(&project));
        let index = refresh(&history, &Index::default(), &no_hide());
        let info = &index.files[0];
        assert_eq!((info.title.as_deref(), info.compactions, info.last_prompt.as_deref()), (Some("Bakery site"), 1, Some("Make the title bigger")));
        assert_eq!(info.started_at, 1_796_119_200);

        let c = read(info, None).unwrap();
        assert_eq!(c.title, "Bakery site");
        let kinds: Vec<&str> = c
            .entries
            .iter()
            .map(|e| match e {
                Entry::You { .. } => "you",
                Entry::Claude { .. } => "claude",
                Entry::Plan { .. } => "plan",
                Entry::Steps { .. } => "steps",
                Entry::Action { .. } => "action",
                Entry::Compacted { .. } => "compacted",
            })
            .collect();
        assert_eq!(kinds, ["you", "claude", "plan", "steps", "action", "compacted", "action", "action", "claude"]);
        let Entry::Action { tool, what, .. } = &c.entries[7] else { panic!() };
        assert_eq!((tool.as_str(), what.as_str()), ("Bash", "Run the tests"));
        let Entry::Claude { text, .. } = &c.entries[8] else { panic!() };
        assert!(text.contains("Open index.html.") && text.contains("Done, key"), "consecutive answers joined: {text}");
        assert!(!text.contains("abcdefghijklmnop"), "secret hidden: {text}");
        let all = serde_json::to_string(&c).unwrap();
        assert!(!all.contains("secret thoughts") && !all.contains("sub-agent talk") && !all.contains("hidden") && !all.contains("File written"));
        assert_eq!(c.files.len(), 1);
        assert!(c.files[0].written && c.files[0].edits == 1 && c.files[0].exists);
    }

    #[test]
    fn a_conversation_belongs_where_it_really_worked() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let start = tmp.path().join("Desktop").join("Python");
        let game = tmp.path().join("Game");
        let assets = game.join("Assets");
        for d in [&start, &assets] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Started in Python, then worked in Game and mostly in Game\Assets.
        let mut lines = vec![json!({ "type": "custom-title", "customTitle": "my game" }), user(&start, json!("let's go"), "2026-12-01T10:00:00Z")];
        lines.extend((0..30).map(|_| claude(&game, json!([{ "type": "text", "text": "x" }]), "2026-12-01T10:00:01Z")));
        lines.extend((0..60).map(|_| claude(&assets, json!([{ "type": "text", "text": "y" }]), "2026-12-01T10:00:02Z")));
        write(&history, &start, "c-1", &lines);
        write(&history, &start, "p-2", &[user(&start, json!("todo list app"), "2026-12-02T10:00:00Z")]);

        let index = refresh(&history, &Index::default(), &no_hide());
        let c1 = index.files.iter().find(|f| f.id == "c-1").unwrap();
        assert_eq!(c1.folder.as_deref(), Some(game.to_string_lossy().as_ref()));

        let projects = vec![start.to_string_lossy().into_owned(), game.to_string_lossy().into_owned()];
        let ids = |p: &Path| list(&index, &p.to_string_lossy(), &projects, &HashMap::new()).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(&game), ["c-1"]);
        assert_eq!(ids(&start), ["p-2"]);
        // The closest project takes it: Game, not the folder around everything.
        let nested = vec![tmp.path().to_string_lossy().into_owned(), game.to_string_lossy().into_owned()];
        assert!(list(&index, &tmp.path().to_string_lossy(), &nested, &HashMap::new()).iter().all(|c| c.id != "c-1"));
        assert_eq!(list(&index, &game.to_string_lossy(), &nested, &HashMap::new())[0].id, "c-1");

        // Not a project yet: offered once, as the top folder.
        let offered = suggestions(&index, &[start.to_string_lossy().into_owned()], &no_hide());
        assert_eq!(offered.len(), 1);
        assert_eq!((offered[0].name.as_str(), offered[0].conversations, offered[0].title.as_deref()), ("Game", 1, Some("my game")));
    }

    #[test]
    fn the_files_it_wrote_tell_where_it_worked() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let start = tmp.path().join("Python");
        let game = tmp.path().join("Game");
        let scripts = game.join("Assets").join("Scripts");
        let scratch = tmp.path().join("temp");
        for d in [&start, &scripts, &game.join(".git"), &scratch] {
            std::fs::create_dir_all(d).unwrap();
        }
        let edit = |f: PathBuf| claude(&start, json!([{ "type": "tool_use", "name": "Edit", "input": { "file_path": f.to_string_lossy(), "old_string": "a", "new_string": "b" } }]), "2026-12-01T10:00:02Z");
        // Every line ran in Python, the edits went to the game (and notes to the temporary folder).
        let mut lines: Vec<serde_json::Value> = (0..50).map(|_| user(&start, json!("go on"), "2026-12-01T10:00:00Z")).collect();
        lines.push(edit(scripts.join("Player.cs")));
        lines.push(edit(scripts.join("Map.cs")));
        lines.extend((0..5).map(|i| edit(scratch.join(format!("note{i}.md")))));
        write(&history, &start, "g", &lines);
        // Started in Python, then went to work in another folder without a repository.
        let site = tmp.path().join("site");
        std::fs::create_dir_all(&site).unwrap();
        let mut moved: Vec<serde_json::Value> = (0..60).map(|_| user(&start, json!("x"), "2026-12-01T10:00:00Z")).collect();
        moved.extend((0..30).map(|_| claude(&site, json!([{ "type": "text", "text": "y" }]), "2026-12-01T10:00:01Z")));
        write(&history, &start, "s", &moved);
        let hide = Hide { roots: vec![normalize_path(&scratch)], ..Default::default() };
        let index = refresh(&history, &Index::default(), &hide);
        let folder = |id: &str| index.files.iter().find(|f| f.id == id).unwrap().folder.clone().unwrap();
        assert_eq!(normalize_path(Path::new(&folder("g"))), normalize_path(&game));
        assert_eq!(normalize_path(Path::new(&folder("s"))), normalize_path(&site));
    }

    #[test]
    fn suggestions_leave_out_what_is_gone_known_temporary_or_too_big() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let home = tmp.path().join("home");
        let known = home.join("known");
        let scratch = tmp.path().join("temp").join("run-1");
        let kept = home.join("kept");
        for d in [&known, &scratch, &kept] {
            std::fs::create_dir_all(d).unwrap();
        }
        let gone = home.join("deleted");
        for (i, place) in [&gone, &known, &scratch, &home, &kept].into_iter().enumerate() {
            write(&history, place, &format!("c{i}"), &[user(place, json!("hi"), "2026-12-01T10:00:00Z")]);
        }
        // Another spelling of the same folder (older Claude Code versions lower-cased it on
        // Windows): one entry, both conversations counted.
        let other = if cfg!(windows) { PathBuf::from(kept.to_string_lossy().to_uppercase()) } else { kept.clone() };
        write(&history, &other.join("x").with_file_name("kept-2"), "c9", &[user(&other, json!("again"), "2026-12-02T10:00:00Z")]);
        let hide = Hide { known: Vec::new(), roots: vec![normalize_path(&tmp.path().join("temp"))], exact: vec![normalize_path(&home)] };
        let index = refresh(&history, &Index::default(), &hide);
        let offered = suggestions(&index, &[known.to_string_lossy().into_owned()], &hide);
        assert_eq!(offered.len(), 1, "{offered:?}");
        assert_eq!(normalize_path(Path::new(&offered[0].path)), normalize_path(&kept));
        assert_eq!(offered[0].conversations, 2);
    }

    #[test]
    fn same_titles_are_told_apart_and_baguette_tasks_are_marked() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let p = tmp.path().join("game");
        std::fs::create_dir_all(&p).unwrap();
        for (id, last) in [("a", "add the paladins"), ("b", "fix the map")] {
            write(&history, &p, id, &[json!({ "type": "custom-title", "customTitle": "my game" }), user(&p, json!("hi"), "2026-12-01T10:00:00Z"), json!({ "type": "last-prompt", "lastPrompt": last })]);
        }
        write(&history, &p, "t", &[user(&p, json!("long generated prompt"), "2026-12-03T09:00:00Z")]);
        let index = refresh(&history, &Index::default(), &no_hide());
        let tasks = HashMap::from([("t".to_string(), ("task-1".to_string(), "Add a contact page".to_string()))]);
        let projects = vec![p.to_string_lossy().into_owned()];
        let l = list(&index, &p.to_string_lossy(), &projects, &tasks);
        let a = l.iter().find(|c| c.id == "a").unwrap();
        assert_eq!((a.title.as_str(), a.subtitle.as_deref()), ("my game", Some("add the paladins")));
        let t = l.iter().find(|c| c.id == "t").unwrap();
        assert_eq!((t.title.as_str(), t.task_id.as_deref()), ("Add a contact page", Some("task-1")));
    }

    #[test]
    fn the_index_rereads_only_changed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let p = tmp.path().join("site");
        std::fs::create_dir_all(&p).unwrap();
        let f = write(&history, &p, "a", &[user(&p, json!("first"), "2026-12-01T10:00:00Z")]);
        let mut old = refresh(&history, &Index::default(), &no_hide());
        old.files[0].title = Some("kept from the cache".into());
        assert_eq!(refresh(&history, &old, &no_hide()).files[0].title.as_deref(), Some("kept from the cache"));
        std::fs::write(&f, format!("{}\n{}\n", user(&p, json!("first"), "2026-12-01T10:00:00Z"), json!({ "type": "ai-title", "aiTitle": "Site" }))).unwrap();
        assert_eq!(refresh(&history, &old, &no_hide()).files[0].title.as_deref(), Some("Site"));
    }

    #[test]
    fn git_bash_paths_are_the_same_folder() {
        if cfg!(windows) {
            assert_eq!(native("/c/Game/docs"), "C:\\Game\\docs");
            assert_eq!(native("/c"), "C:\\");
            let cwds = HashMap::from([("C:\\Game".to_string(), 10), ("/c/Game".to_string(), 10), ("C:\\Users\\me\\Python".to_string(), 15)]);
            assert_eq!(place_of_work(&cwds, None, &HashMap::new(), &Hide::default(), &mut HashMap::new()).as_deref(), Some("C:\\Game"));
        }
        assert_eq!(string_after(r#"{"cwd":"C:\\a \"b\"","x":1}"#, "\"cwd\":\"").as_deref(), Some("C:\\a \"b\""));
    }

    #[test]
    fn keep_days_reads_and_changes_only_that_setting() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(keep_days(tmp.path()), DEFAULT_KEEP_DAYS);
        std::fs::write(tmp.path().join("settings.json"), r#"{"model":"opus","cleanupPeriodDays":7}"#).unwrap();
        assert_eq!(keep_days(tmp.path()), 7);
        set_keep_days(tmp.path(), 365).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!((v["model"].as_str(), v["cleanupPeriodDays"].as_u64()), (Some("opus"), Some(365)));
        std::fs::write(tmp.path().join("settings.json"), "{ broken").unwrap();
        assert!(set_keep_days(tmp.path(), 365).is_err());
        assert_eq!(std::fs::read_to_string(tmp.path().join("settings.json")).unwrap(), "{ broken");
    }
}
