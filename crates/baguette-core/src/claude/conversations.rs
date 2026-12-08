//! Every conversation Claude Code kept for a folder, with or without Baguette, read from its
//! own history (`~/.claude/projects/<folder>/<id>.jsonl`). Read-only: Claude Code's files are
//! never changed, except its own "keep conversations N days" setting when the user asks.
//!
//! A conversation is shown in plain words: what the person typed, what Claude answered, the
//! plans and step lists, one short line per action ("edited index.html"), and the files it
//! wrote. Tool outputs, hidden reasoning and system notes are left out; secrets are hidden.

use super::history::{encode, home, modified, read_head, tidy, typed};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Longest text kept for one message, plan or action line.
const TEXT_CHARS: usize = 40_000;
const ACTION_CHARS: usize = 160;
/// A very long conversation keeps its newest entries.
const MAX_ENTRIES: usize = 4_000;
/// Claude Code's own default when its setting is absent.
pub const DEFAULT_KEEP_DAYS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    /// Unix seconds: first message, and last change of the file.
    pub started_at: i64,
    pub updated_at: i64,
    pub size_bytes: u64,
    /// The Baguette task that ran this conversation; None = Claude Code alone.
    pub task_id: Option<String>,
}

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
    pub entries: Vec<Entry>,
    pub files: Vec<FileTouched>,
    /// Older entries left out of a very long conversation.
    pub skipped: usize,
}

/// Claude Code's own folder (`$CLAUDE_CONFIG_DIR`, else `~/.claude`).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(home()?.join(".claude"))
}

/// A conversation id as Claude Code writes it: letters, digits and "-" only (no path).
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The history folders of `project`: Claude Code names them after the folder, with letters
/// that can differ in case on Windows.
fn folders_of(projects_dir: &Path, project: &str) -> Vec<PathBuf> {
    let want = encode(project.trim_end_matches(['/', '\\'])).to_lowercase();
    let Ok(rd) = std::fs::read_dir(projects_dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_string_lossy().to_lowercase() == want)
        .map(|e| e.path())
        .collect()
}

/// The file of conversation `id`: in the project's folders first, else anywhere in the
/// history (a Baguette task that ran in another folder).
fn find(projects_dir: &Path, project: &str, id: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let name = format!("{id}.jsonl");
    folders_of(projects_dir, project)
        .into_iter()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
        .or_else(|| std::fs::read_dir(projects_dir).ok()?.flatten().map(|e| e.path().join(&name)).find(|p| p.is_file()))
}

fn unix(ts: &serde_json::Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts.as_str()?).ok().map(|d| d.timestamp())
}

/// The time of the first line that has one.
fn first_time(file: &Path) -> Option<i64> {
    let f = std::fs::File::open(file).ok()?;
    for line in BufReader::new(f).split(b'\n').map_while(Result::ok).take(200) {
        let Ok(line) = std::str::from_utf8(&line) else { continue };
        if !line.contains("\"timestamp\"") {
            continue;
        }
        if let Some(t) = serde_json::from_str::<serde_json::Value>(line).ok().and_then(|v| unix(&v["timestamp"])) {
            return Some(t);
        }
    }
    None
}

/// The conversations of `project`, newest first. `tasks` maps a conversation id to the
/// Baguette task that ran it and that task's request (its title here).
pub fn list(projects_dir: &Path, project: &str, tasks: &HashMap<String, (String, String)>) -> Vec<ConversationSummary> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for dir in folders_of(projects_dir, project) {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for p in rd.flatten().map(|e| e.path()) {
            if p.extension().is_some_and(|x| x == "jsonl") && p.is_file() {
                if let Some(id) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) {
                    files.entry(id).or_insert(p);
                }
            }
        }
    }
    for id in tasks.keys() {
        if !files.contains_key(id) {
            if let Some(p) = find(projects_dir, project, id) {
                files.insert(id.clone(), p);
            }
        }
    }
    let mut out = Vec::new();
    for (id, path) in files {
        let folder = path.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let head = read_head(&path, &folder);
        let task = tasks.get(&id);
        let title = task
            .map(|(_, request)| request.clone())
            .or(head.custom_title)
            .or(head.ai_title)
            .or(head.summary)
            .or(head.first_prompt);
        // Nothing typed and no name: an empty or broken file.
        let Some(title) = title else { continue };
        let updated_at = modified(&path);
        out.push(ConversationSummary {
            title: tidy(&title),
            started_at: first_time(&path).unwrap_or(updated_at),
            updated_at,
            size_bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
            task_id: task.map(|(t, _)| t.clone()),
            id,
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    out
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

/// The short name shown for a tool: "Bash", "Write", "browser" for "mcp__Claude_Browser__navigate".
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

/// Adds Claude's text to the last entry when it also came from Claude.
fn push_claude(entries: &mut Vec<Entry>, text: String, at: i64) {
    if let Some(Entry::Claude { text: last, .. }) = entries.last_mut() {
        last.push_str("\n\n");
        last.push_str(&text);
        return;
    }
    entries.push(Entry::Claude { text, at });
}

/// One conversation of `project`, in plain words. None when it is not found.
pub fn read(projects_dir: &Path, project: &str, id: &str, title: Option<String>) -> Option<Conversation> {
    let path = find(projects_dir, project, id)?;
    let folder = path.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let head = read_head(&path, &folder);
    let f = std::fs::File::open(&path).ok()?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut files: BTreeMap<String, FileTouched> = BTreeMap::new();
    let mut started_at = None;
    for line in BufReader::new(f).split(b'\n').map_while(Result::ok) {
        let Ok(line) = std::str::from_utf8(&line) else { continue };
        let user = line.contains("\"type\":\"user\"");
        if !user && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v["isSidechain"] == true || v["isMeta"] == true || v["isCompactSummary"] == true {
            continue;
        }
        let at = unix(&v["timestamp"]).unwrap_or(0);
        started_at = started_at.or(Some(at).filter(|t| *t > 0));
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
    let skipped = entries.len().saturating_sub(MAX_ENTRIES);
    if skipped > 0 {
        entries.drain(..skipped);
    }
    let files = files
        .into_values()
        .map(|mut f| {
            f.exists = Path::new(&f.path).is_file();
            f.path = crate::redact::redact(&f.path).into_owned();
            f
        })
        .collect();
    let updated_at = modified(&path);
    let title = title.or(head.custom_title).or(head.ai_title).or(head.summary).or(head.first_prompt).unwrap_or_else(|| id.to_string());
    Some(Conversation { id: id.to_string(), title: tidy(&title), started_at: started_at.unwrap_or(updated_at), updated_at, entries, files, skipped })
}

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

    fn write(history: &Path, project: &Path, id: &str, lines: &[serde_json::Value]) -> PathBuf {
        let dir = history.join(encode(&project.to_string_lossy()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(format!("{id}.jsonl"));
        std::fs::write(&f, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        f
    }

    fn user(text: serde_json::Value, ts: &str) -> serde_json::Value {
        json!({ "type": "user", "timestamp": ts, "message": { "role": "user", "content": text } })
    }

    fn claude(parts: serde_json::Value, ts: &str) -> serde_json::Value {
        json!({ "type": "assistant", "timestamp": ts, "message": { "role": "assistant", "content": parts } })
    }

    fn sample(project: &Path) -> Vec<serde_json::Value> {
        let page = project.join("index.html").to_string_lossy().into_owned();
        vec![
            json!({ "type": "ai-title", "aiTitle": "Bakery site" }),
            user(json!("Make a site for my bakery"), "2026-12-01T10:00:00Z"),
            user(json!([{ "type": "text", "text": "<system-reminder>hidden</system-reminder>" }]), "2026-12-01T10:00:01Z"),
            claude(json!([{ "type": "thinking", "thinking": "secret thoughts" }, { "type": "text", "text": "Here is the plan." }]), "2026-12-01T10:00:02Z"),
            claude(json!([{ "type": "tool_use", "name": "ExitPlanMode", "input": { "plan": "# Plan\n1. Home page" } }]), "2026-12-01T10:00:03Z"),
            claude(json!([{ "type": "tool_use", "name": "TodoWrite", "input": { "todos": [{ "content": "Write the page", "status": "completed" }, { "content": "Check it", "status": "in_progress" }] } }]), "2026-12-01T10:00:04Z"),
            claude(json!([{ "type": "tool_use", "name": "Write", "input": { "file_path": page, "content": "<html>" } }]), "2026-12-01T10:00:05Z"),
            user(json!([{ "type": "tool_result", "content": "File written" }]), "2026-12-01T10:00:06Z"),
            claude(json!([{ "type": "tool_use", "name": "Edit", "input": { "file_path": page, "old_string": "a", "new_string": "b" } }]), "2026-12-01T10:00:07Z"),
            claude(json!([{ "type": "tool_use", "name": "Bash", "input": { "command": "npm test", "description": "Run the tests" } }]), "2026-12-01T10:00:08Z"),
            claude(json!([{ "type": "tool_use", "name": "mcp__ccd_turn__wrap_up", "input": { "recap": "x" } }]), "2026-12-01T10:00:09Z"),
            json!({ "type": "assistant", "isSidechain": true, "timestamp": "2026-12-01T10:00:10Z", "message": { "content": [{ "type": "text", "text": "sub-agent talk" }] } }),
            claude(json!([{ "type": "text", "text": "Done, key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 removed." }]), "2026-12-01T10:00:11Z"),
            claude(json!([{ "type": "text", "text": "Open index.html." }]), "2026-12-01T10:00:12Z"),
        ]
    }

    #[test]
    fn reads_a_conversation_in_plain_words() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let project = tmp.path().join("bakery");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("index.html"), "<html>").unwrap();
        write(&history, &project, "abc-1", &sample(&project));

        let c = read(&history, &project.to_string_lossy(), "abc-1", None).unwrap();
        assert_eq!(c.title, "Bakery site");
        assert_eq!(c.started_at, 1_796_119_200);
        let kinds: Vec<&str> = c
            .entries
            .iter()
            .map(|e| match e {
                Entry::You { .. } => "you",
                Entry::Claude { .. } => "claude",
                Entry::Plan { .. } => "plan",
                Entry::Steps { .. } => "steps",
                Entry::Action { .. } => "action",
            })
            .collect();
        assert_eq!(kinds, ["you", "claude", "plan", "steps", "action", "action", "action", "claude"]);
        let Entry::Action { tool, what, .. } = &c.entries[6] else { panic!() };
        assert_eq!((tool.as_str(), what.as_str()), ("Bash", "Run the tests"));
        let Entry::Claude { text, .. } = &c.entries[7] else { panic!() };
        assert!(text.contains("Open index.html.") && text.contains("Done, key"), "consecutive answers joined: {text}");
        assert!(!text.contains("abcdefghijklmnop"), "secret hidden: {text}");
        let all = serde_json::to_string(&c).unwrap();
        assert!(!all.contains("secret thoughts") && !all.contains("sub-agent talk") && !all.contains("hidden") && !all.contains("File written"));
        assert_eq!(c.files.len(), 1);
        assert!(c.files[0].written && c.files[0].edits == 1 && c.files[0].exists);
    }

    #[test]
    fn lists_conversations_newest_first_and_marks_baguette_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        let project = tmp.path().join("bakery");
        std::fs::create_dir_all(&project).unwrap();
        let old = write(&history, &project, "old-1", &sample(&project));
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_400)).unwrap();
        write(&history, &project, "new-2", &[user(json!("Fix the menu"), "2026-12-02T09:00:00Z")]);
        write(&history, &project, "empty-3", &[json!({ "type": "file-history-snapshot" })]);
        // A Baguette task whose conversation ran in another folder.
        let other = tmp.path().join("copy");
        write(&history, &other, "task-4", &[user(json!("long generated prompt"), "2026-12-03T09:00:00Z")]);
        let tasks = HashMap::from([("task-4".to_string(), ("t1".to_string(), "Add a contact page".to_string()))]);

        let list = list(&history, &project.to_string_lossy(), &tasks);
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        assert_eq!(*ids.last().unwrap(), "old-1");
        let task = list.iter().find(|c| c.id == "task-4").unwrap();
        assert_eq!((task.title.as_str(), task.task_id.as_deref()), ("Add a contact page", Some("t1")));
        assert_eq!(list.iter().find(|c| c.id == "new-2").unwrap().title, "Fix the menu");
        assert_eq!(list.iter().find(|c| c.id == "old-1").unwrap().title, "Bakery site");
    }

    #[test]
    fn never_reads_outside_the_history() {
        let tmp = tempfile::tempdir().unwrap();
        let history = tmp.path().join("history");
        std::fs::create_dir_all(&history).unwrap();
        std::fs::write(tmp.path().join("secret.jsonl"), "{}").unwrap();
        assert!(read(&history, "x", "../secret", None).is_none());
        assert!(read(&history, "x", "..\\secret", None).is_none());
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
