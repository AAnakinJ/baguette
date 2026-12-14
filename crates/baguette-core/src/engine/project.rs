//! Fast, read-only look at a project folder (size, stack) for prompts and quotes.

use serde::{Deserialize, Serialize};
use std::path::Path;

const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".next", ".nuxt", ".venv", "venv", "__pycache__", ".idea", ".vscode", "vendor", ".gradle", "out", "coverage",
];
const MAX_ENTRIES: u64 = 20_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectStats {
    pub files: u64,
    pub bytes: u64,
    pub stack: Vec<String>,
    pub top_level: Vec<String>,
    pub is_git: bool,
    pub has_claude_md: bool,
    pub truncated: bool,
}

impl ProjectStats {
    pub fn is_empty_project(&self) -> bool {
        self.files == 0
    }

    pub fn size_factor(&self) -> f64 {
        crate::quote::project_factor(self.files)
    }

    pub fn summary(&self) -> String {
        if self.is_empty_project() {
            return "Empty folder: the project starts from scratch.".into();
        }
        let mut s = format!(
            "{}{} files ({} KB). Stack: {}. Top level: {}.",
            self.files,
            if self.truncated { "+" } else { "" },
            self.bytes / 1024,
            if self.stack.is_empty() { "unknown".to_string() } else { self.stack.join(", ") },
            self.top_level.iter().take(25).cloned().collect::<Vec<_>>().join(", ")
        );
        if self.is_git {
            s.push_str(" Git repository.");
        }
        if self.has_claude_md {
            s.push_str(" Has a CLAUDE.md with project instructions.");
        }
        s
    }
}

fn detect_stack(root: &Path, stack: &mut Vec<String>) {
    let has = |f: &str| root.join(f).exists();
    if has("package.json") {
        stack.push("node".into());
        if let Ok(txt) = std::fs::read_to_string(root.join("package.json")) {
            for (needle, name) in [
                ("\"react\"", "react"),
                ("\"next\"", "next.js"),
                ("\"vue\"", "vue"),
                ("\"svelte\"", "svelte"),
                ("\"vite\"", "vite"),
                ("\"express\"", "express"),
                ("\"electron\"", "electron"),
                ("\"@tauri-apps/api\"", "tauri"),
                ("\"typescript\"", "typescript"),
            ] {
                if txt.contains(needle) {
                    stack.push(name.into());
                }
            }
        }
    }
    for (file, name) in [
        ("Cargo.toml", "rust"),
        ("pyproject.toml", "python"),
        ("requirements.txt", "python"),
        ("go.mod", "go"),
        ("pom.xml", "java"),
        ("build.gradle", "java"),
        ("build.gradle.kts", "kotlin"),
        ("composer.json", "php"),
        ("Gemfile", "ruby"),
        ("pubspec.yaml", "flutter"),
        ("setup.py", "python"),
        ("Pipfile", "python"),
        ("CMakeLists.txt", "c/c++ (cmake)"),
        ("meson.build", "c/c++ (meson)"),
        ("Package.swift", "swift"),
        ("project.godot", "godot"),
        ("platformio.ini", "embedded (platformio)"),
        ("Makefile", "make"),
        ("index.html", "static-web"),
    ] {
        if has(file) && !stack.iter().any(|s| s == name) {
            stack.push(name.into());
        }
    }
    fn push(stack: &mut Vec<String>, name: &str) {
        if !stack.iter().any(|s| s == name) {
            stack.push(name.into());
        }
    }
    if super::unity::is_project(root) {
        push(stack, "unity (c#)");
    } else if has_ext(root, &["sln", "slnx", "csproj", "fsproj"]) {
        push(stack, ".net");
    }
    if has_ext(root, &["ino"]) {
        push(stack, "arduino");
    }
    if has_ext(root, &["ipynb"]) {
        push(stack, "jupyter");
    }
    if has_ext(root, &["py"]) {
        push(stack, "python");
    }
    if stack.is_empty() && has_ext(root, &["md", "docx", "odt", "txt", "tex"]) {
        push(stack, "documents");
    }
}

/// A file with one of these extensions directly in `root`.
pub fn has_ext(root: &Path, exts: &[&str]) -> bool {
    std::fs::read_dir(root).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            e.path().is_file() && e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| exts.iter().any(|w| x.eq_ignore_ascii_case(w)))
        })
    })
}

const KEY_FILES: &[(&str, usize)] = &[("CLAUDE.md", 2500), ("package.json", 1500), ("Cargo.toml", 1000), ("pyproject.toml", 1000), ("go.mod", 600), ("README.md", 1200)];
const SOURCE_EXT: &[&str] = &["js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "rs", "go", "java", "kt", "rb", "php", "html", "css", "vue", "svelte", "cs"];
const SMALL_PROJECT_FILES: u64 = 30;
const EXCERPT_BUDGET: usize = 12_000;

/// Real excerpts of the project (key config files, and the sources of small projects) so the
/// brief never guesses technical facts. Benchmark 2026-11-24: without them the brief invented
/// "CommonJS" for an ES-module project. Secrets are redacted.
pub fn key_excerpts(root: &Path, stats: &ProjectStats) -> String {
    let mut out = String::new();
    let push = |name: &str, txt: &str, max_chars: usize, out: &mut String| {
        if out.len() >= EXCERPT_BUDGET {
            return;
        }
        let cut: String = txt.chars().take(max_chars.min(EXCERPT_BUDGET - out.len())).collect();
        out.push_str(&format!("\n--- {name} ---\n{}\n", crate::redact::redact(&cut)));
    };
    for (name, max) in KEY_FILES {
        if let Ok(txt) = std::fs::read_to_string(root.join(name)) {
            push(name, &txt, *max, &mut out);
        }
    }
    if stats.files > 0 && stats.files <= SMALL_PROJECT_FILES {
        let mut files = Vec::new();
        let mut dirs = vec![(root.to_path_buf(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    if depth < 2 && !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                        dirs.push((p, depth + 1));
                    }
                } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| SOURCE_EXT.contains(&x.to_ascii_lowercase().as_str())) {
                    files.push(p);
                }
            }
        }
        files.sort();
        for f in files {
            if let Ok(txt) = std::fs::read_to_string(&f) {
                let head: String = txt.lines().take(80).collect::<Vec<_>>().join("\n");
                let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
                push(&rel, &head, 4000, &mut out);
            }
        }
    }
    out
}

/// Summary + excerpts, as given to the grill and the brief.
pub fn context(root: &Path, stats: &ProjectStats) -> String {
    let ex = key_excerpts(root, stats);
    if ex.is_empty() {
        stats.summary()
    } else {
        format!("{}\n\nExcerpts of the project files:{ex}", stats.summary())
    }
}

/// Names of the project's files (relative, sorted): at most `max`, and how many more there are.
/// Hidden files and the folders of tools are left out.
pub fn file_names(root: &Path, max: usize) -> (Vec<String>, usize) {
    let mut names = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    let mut seen = 0u64;
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if seen > MAX_ENTRIES || ft.is_symlink() || name.starts_with('.') {
                continue;
            }
            if ft.is_dir() && !SKIP_DIRS.contains(&name.as_str()) {
                dirs.push(e.path());
            } else if ft.is_file() {
                names.push(e.path().strip_prefix(root).unwrap_or(&e.path()).to_string_lossy().replace('\\', "/"));
            }
        }
    }
    names.sort();
    let more = names.len().saturating_sub(max);
    names.truncate(max);
    (names, more)
}

/// Files that say nothing of the project, or nothing that can be read as text.
const NOT_TEXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "avif", "svg", "woff", "woff2", "ttf", "otf", "eot", "mp3", "mp4", "wav", "ogg", "webm", "mov", "pdf", "zip", "gz", "7z", "lock", "map",
];
/// Names that mean "a secret is in here": not sent, and not read for a question without tools.
const SECRET_EXT: &[&str] = &["pem", "key", "p12", "pfx", "keystore", "jks", "kdbx"];

/// Every text file of a small project, complete, and the names of the others. None as soon as
/// something would be missing (too big, too many files, unreadable): an answer must not rest on
/// half a project. Hidden files (.env) are never part of it, and secrets are masked.
pub fn whole_text(root: &Path, max_bytes: usize) -> Option<String> {
    let (names, more) = file_names(root, 200);
    if more > 0 || names.is_empty() {
        return None;
    }
    let (mut text, mut others) = (String::new(), Vec::new());
    for name in &names {
        let lower = name.to_ascii_lowercase();
        let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
        let generated = ["-lock.json", "-lock.yaml", ".min.js", ".min.css"].iter().any(|e| lower.ends_with(e));
        if generated || NOT_TEXT.contains(&ext) || SECRET_EXT.contains(&ext) {
            others.push(name.as_str());
            continue;
        }
        let path = root.join(name);
        if text.len() as u64 + std::fs::metadata(&path).ok()?.len() > max_bytes as u64 {
            return None;
        }
        let content = std::fs::read_to_string(&path).ok().filter(|t| !t.contains('\0'))?;
        text.push_str(&format!("--- {name} ---\n{}\n", crate::redact::redact(content.trim_end())));
    }
    if text.is_empty() {
        return None;
    }
    if !others.is_empty() {
        text.push_str(&format!("(Not shown, names only: {})\n", others.join(", ")));
    }
    Some(text)
}

pub fn scan(root: &Path) -> ProjectStats {
    let mut st = ProjectStats { is_git: root.join(".git").exists(), has_claude_md: root.join("CLAUDE.md").exists(), ..Default::default() };
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
        names.sort();
        st.top_level = names;
    }
    detect_stack(root, &mut st.stack);

    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0u64;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                st.truncated = true;
                return st;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = entry.file_name();
                if !SKIP_DIRS.contains(&name.to_string_lossy().as_ref()) {
                    stack.push(entry.path());
                }
            } else if ft.is_file() {
                st.files += 1;
                st.bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    st
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_and_skips_heavy_dirs() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("package.json"), r#"{"dependencies":{"react":"19","vite":"8"}}"#).unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/main.tsx"), "x").unwrap();
        std::fs::create_dir_all(d.path().join("node_modules/lib")).unwrap();
        std::fs::write(d.path().join("node_modules/lib/index.js"), "y").unwrap();
        let st = scan(d.path());
        assert_eq!(st.files, 2);
        assert!(st.stack.contains(&"react".to_string()));
        assert!(st.stack.contains(&"node".to_string()));
        assert!(st.summary().contains("react"));
    }

    #[test]
    fn knows_projects_that_are_not_websites() {
        let kind = |files: &[&str]| {
            let d = tempfile::tempdir().unwrap();
            for f in files {
                std::fs::create_dir_all(d.path().join(f).parent().unwrap()).unwrap();
                std::fs::write(d.path().join(f), "m_EditorVersion: 6000.3.23f1").unwrap();
            }
            scan(d.path()).stack
        };
        assert_eq!(kind(&["Assets/Player.cs", "ProjectSettings/ProjectVersion.txt", "Game.slnx"]), vec!["unity (c#)"]);
        assert_eq!(kind(&["Tool.sln"]), vec![".net"]);
        assert_eq!(kind(&["project.godot"]), vec!["godot"]);
        assert_eq!(kind(&["CMakeLists.txt", "main.cpp"]), vec!["c/c++ (cmake)"]);
        assert_eq!(kind(&["blink.ino"]), vec!["arduino"]);
        assert_eq!(kind(&["script.py"]), vec!["python"]);
        assert_eq!(kind(&["novel.md", "chapter1.docx"]), vec!["documents"]);
    }

    #[test]
    fn file_names_leave_out_what_nobody_wrote() {
        let d = tempfile::tempdir().unwrap();
        for p in ["src/a.js", "node_modules/lib/index.js", ".git/HEAD", ".env", "index.html"] {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), "x").unwrap();
        }
        assert_eq!(file_names(d.path(), 9), (vec!["index.html".to_string(), "src/a.js".to_string()], 0));
        assert_eq!(file_names(d.path(), 1), (vec!["index.html".to_string()], 1));
    }

    #[test]
    fn excerpts_show_real_code_and_hide_secrets() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("package.json"), r#"{"type":"module"}"#).unwrap();
        std::fs::write(d.path().join("todo.js"), "import { readFileSync } from \"node:fs\";\nconst KEY = \"sk-ant-api03-abcdefghijklmnopqrstuv\";\n").unwrap();
        let st = scan(d.path());
        let ctx = context(d.path(), &st);
        assert!(ctx.contains("\"type\":\"module\""));
        assert!(ctx.contains("import { readFileSync }"));
        assert!(!ctx.contains("sk-ant-api03"), "secrets are redacted");
    }

    #[test]
    fn empty_folder() {
        let d = tempfile::tempdir().unwrap();
        let st = scan(d.path());
        assert!(st.is_empty_project());
        assert!(st.summary().starts_with("Empty folder"));
    }

    #[test]
    fn a_whole_project_or_nothing() {
        let d = tempfile::tempdir().unwrap();
        let w = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
        assert_eq!(whole_text(d.path(), 1000), None, "nothing to read");
        w("index.html", "<h1>Bakery</h1>\n");
        w(".env", "TOKEN=abc");
        w("logo.png", "x");
        w("server.key", "private");
        let t = whole_text(d.path(), 1000).unwrap();
        assert!(t.contains("--- index.html ---\n<h1>Bakery</h1>\n"));
        assert!(t.contains("names only: logo.png, server.key"), "{t}");
        assert!(!t.contains("TOKEN") && !t.contains(".env") && !t.contains("private"));
        w("app.js", &"a".repeat(2000));
        assert_eq!(whole_text(d.path(), 1000), None, "too big: never half of it");
        std::fs::write(d.path().join("app.js"), [0u8, 159, 146, 150]).unwrap();
        assert_eq!(whole_text(d.path(), 1000), None, "a file that cannot be read");
    }
}
