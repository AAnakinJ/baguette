//! The "Memory" page: what Baguette remembers of a project (the answers given to its questions)
//! and what Claude Code remembers of it (its own memory folder, one file per fact), read
//! together. A fact both remember is shown once; forgetting it forgets it on both sides.

use crate::store::MemoryItem;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// One fact of Claude Code's memory folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaudeFact {
    pub file: String,
    pub name: String,
    pub description: String,
    pub body: String,
}

/// One fact on the page, from Baguette, from Claude Code, or from both.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fact {
    pub text: String,
    /// Where it came from, or more of it.
    pub detail: String,
    pub baguette_key: Option<String>,
    pub claude_file: Option<String>,
}

/// Claude Code's folder name for a working folder: every character other than a letter or a
/// digit becomes "-".
pub fn folder_name(path: &Path) -> String {
    path.display().to_string().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Claude Code's memory folder for a project, if it has one.
pub fn claude_dir(projects_dir: &Path, project: &Path) -> Option<PathBuf> {
    let dir = projects_dir.join(folder_name(project)).join("memory");
    dir.is_dir().then_some(dir)
}

fn front(text: &str) -> (Vec<(String, String)>, String) {
    let mut fields = Vec::new();
    let Some(rest) = text.strip_prefix("---") else { return (fields, text.trim().to_string()) };
    let Some((head, body)) = rest.split_once("\n---") else { return (fields, text.trim().to_string()) };
    for line in head.lines() {
        if let Some((k, v)) = line.split_once(':') {
            fields.push((k.trim().to_string(), v.trim().trim_matches('"').to_string()));
        }
    }
    (fields, body.trim_start_matches(['\r', '\n', '-']).trim().to_string())
}

/// The facts of the memory folder (its index, MEMORY.md, left out).
pub fn read_claude(dir: &Path) -> Vec<ClaudeFact> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut out: Vec<ClaudeFact> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "md") && e.file_name() != "MEMORY.md")
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            let (fields, body) = front(&text);
            let get = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let file = e.file_name().to_string_lossy().to_string();
            let name = Some(get("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| file.trim_end_matches(".md").to_string());
            Some(ClaudeFact { file, name, description: get("description"), body })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Forgets a fact of the memory folder: its file, and its line in the index.
pub fn forget_claude(dir: &Path, file: &str) -> std::io::Result<()> {
    let safe = !file.is_empty() && !file.contains(['/', '\\', ':']) && file.ends_with(".md") && file != "MEMORY.md";
    if !safe {
        return Err(std::io::Error::other("not a memory file"));
    }
    let path = dir.join(file);
    if path.is_file() {
        std::fs::remove_file(&path)?;
    }
    let index = dir.join("MEMORY.md");
    if let Ok(text) = std::fs::read_to_string(&index) {
        let link = format!("({file})");
        let kept: Vec<&str> = text.lines().filter(|l| !l.contains(&link)).collect();
        let mut out = kept.join("\n");
        if text.ends_with('\n') {
            out.push('\n');
        }
        std::fs::write(&index, out)?;
    }
    Ok(())
}

fn words(text: &str) -> HashSet<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(str::to_string).collect()
}

/// The same fact told twice: the answer is found in Claude's text, or most words are shared.
fn same(b: &MemoryItem, c: &ClaudeFact) -> bool {
    let claude = format!("{} {} {}", c.name, c.description, c.body);
    let answer = words(&b.answer);
    let theirs = words(&claude);
    if !answer.is_empty() && answer.len() >= 2 && answer.iter().all(|w| theirs.contains(w)) {
        return true;
    }
    let ours = words(&format!("{} {}", b.question, b.answer));
    let shared = ours.intersection(&theirs).count();
    let smaller = ours.len().min(theirs.len());
    smaller >= 3 && shared * 10 >= smaller * 6
}

/// Both memories as one list: a fact both hold is one entry.
pub fn merge(baguette: &[MemoryItem], claude: &[ClaudeFact]) -> Vec<Fact> {
    let mut used = vec![false; claude.len()];
    let mut out = Vec::new();
    for b in baguette {
        let twin = claude.iter().enumerate().find(|(i, c)| !used[*i] && same(b, c)).map(|(i, _)| i);
        if let Some(i) = twin {
            used[i] = true;
        }
        out.push(Fact {
            text: format!("{} → {}", b.question.trim(), b.answer.trim()),
            detail: twin.map(|i| claude[i].description.clone()).unwrap_or_default(),
            baguette_key: Some(b.key.clone()),
            claude_file: twin.map(|i| claude[i].file.clone()),
        });
    }
    for (i, c) in claude.iter().enumerate().filter(|(i, _)| !used[*i]) {
        let _ = i;
        let text = if c.description.is_empty() { c.name.clone() } else { c.description.clone() };
        out.push(Fact { text, detail: c.body.chars().take(600).collect(), baguette_key: None, claude_file: Some(c.file.clone()) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(file: &str, description: &str, body: &str) -> ClaudeFact {
        ClaudeFact { file: file.into(), name: file.trim_end_matches(".md").into(), description: description.into(), body: body.into() }
    }

    #[test]
    fn a_fact_both_remember_is_shown_once() {
        let ours = vec![
            MemoryItem { key: "audience".into(), question: "Pour qui est le site ?".into(), answer: "Les clients de la boulangerie à Lyon".into() },
            MemoryItem { key: "color".into(), question: "Quelle couleur ?".into(), answer: "Bleu".into() },
        ];
        let theirs = vec![fact("audience.md", "Site pour les clients de la boulangerie", "Le site vise les clients de la boulangerie, à Lyon."), fact("deploy.md", "Hébergé sur un serveur gratuit", "Pas de budget.")];
        let all = merge(&ours, &theirs);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].baguette_key.as_deref(), all[0].claude_file.as_deref()), (Some("audience"), Some("audience.md")));
        assert_eq!((all[1].baguette_key.as_deref(), all[1].claude_file.as_deref()), (Some("color"), None));
        assert_eq!((all[2].baguette_key.as_deref(), all[2].claude_file.as_deref()), (None, Some("deploy.md")));
    }

    #[test]
    fn claude_facts_are_read_and_forgotten_with_their_index_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("deploy.md"), "---\nname: deploy\ndescription: Hébergé gratuitement\nmetadata:\n  type: project\n---\n\nPas de budget.\n").unwrap();
        std::fs::write(dir.path().join("MEMORY.md"), "- [Deploy](deploy.md) — free host\n- [Other](other.md) — x\n").unwrap();
        let facts = read_claude(dir.path());
        assert_eq!(facts, vec![fact("deploy.md", "Hébergé gratuitement", "Pas de budget.")]);
        forget_claude(dir.path(), "deploy.md").unwrap();
        assert!(read_claude(dir.path()).is_empty());
        assert_eq!(std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap(), "- [Other](other.md) — x\n");
        assert!(forget_claude(dir.path(), "../x.md").is_err());
        assert!(forget_claude(dir.path(), "MEMORY.md").is_err());
        assert_eq!(folder_name(Path::new("C:\\Users\\Ana\\My site")), "C--Users-Ana-My-site");
    }
}
