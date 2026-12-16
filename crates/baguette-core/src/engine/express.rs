//! Express path for small, precise requests in projects that have tests.
//!
//! No preparation call to a model (that call takes ~12-14 s): the brief is built here, the
//! request goes to Claude Code as written with its own defaults, and the only success criterion
//! is the project's test command. No AI reviewer, no screenshots.
//!
//! The old "direct mode" (2026-11-25) still made the preparation call and once let a CSV escaping
//! bug through. The express prompt therefore asks for a test per edge case the request implies,
//! and the project's tests decide.

use super::spec::{Check, Criterion, TaskSpec};
use crate::quote::TaskSize;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// Longer requests usually carry several features: they get the full preparation.
const MAX_REQUEST_CHARS: usize = 1200;

/// The project's own test command, when there is one Baguette may run.
pub fn test_command(dir: &Path) -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(dir.join("package.json")) {
        let json: serde_json::Value = serde_json::from_str(&text).ok()?;
        let script = json["scripts"]["test"].as_str().unwrap_or("").trim();
        // npm init writes a placeholder that always fails.
        if !script.is_empty() && !script.contains("no test specified") {
            return Some("npm test".into());
        }
        return None;
    }
    if dir.join("Cargo.toml").exists() {
        return Some("cargo test".into());
    }
    if dir.join("go.mod").exists() {
        return Some("go test ./...".into());
    }
    let py = dir.join("pytest.ini").exists()
        || dir.join("conftest.py").exists()
        || std::fs::read_to_string(dir.join("pyproject.toml")).is_ok_and(|t| t.contains("[tool.pytest"))
        || dir.join("tests").is_dir() && has_python_tests(&dir.join("tests"));
    if py {
        return Some("pytest".into());
    }
    if dir.join("deno.json").exists() || dir.join("deno.jsonc").exists() {
        return Some("deno test".into());
    }
    // A game made with Unity: its scripts must compile (Unity opened without a window).
    if super::unity::is_project(dir) {
        return super::unity::editor(dir).map(|_| super::unity::COMPILE.to_string());
    }
    if super::project::has_ext(dir, &["sln", "slnx", "csproj", "fsproj"]) {
        return Some(if dotnet_has_tests(dir) { "dotnet test" } else { "dotnet build" }.into());
    }
    if dir.join("Package.swift").exists() {
        return Some("swift test".into());
    }
    if dir.join("pubspec.yaml").exists() && dir.join("test").is_dir() {
        return Some("flutter test".into());
    }
    if dir.join("pom.xml").exists() {
        return Some("mvn test".into());
    }
    if std::fs::read_to_string(dir.join("Makefile")).is_ok_and(|t| t.lines().any(|l| l.starts_with("test:"))) {
        return Some("make test".into());
    }
    None
}

/// A .NET solution with a test project (one that uses the test SDK).
fn dotnet_has_tests(dir: &Path) -> bool {
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                if depth < 2 && !name.starts_with('.') && !["bin", "obj", "node_modules"].contains(&name.as_str()) {
                    stack.push((p, depth + 1));
                }
            } else if name.ends_with("proj") && std::fs::read_to_string(&p).is_ok_and(|t| t.contains("Microsoft.NET.Test.Sdk")) {
                return true;
            }
        }
    }
    false
}

fn has_python_tests(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|rd| rd.flatten().any(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.starts_with("test_") && n.ends_with(".py")
    })).unwrap_or(false)
}

/// A request is precise when it names code: `code`, a function call, a file or a command.
/// These markers do not depend on the user's language.
pub fn is_precise(request: &str) -> bool {
    static MARKERS: OnceLock<Regex> = OnceLock::new();
    let re = MARKERS.get_or_init(|| {
        Regex::new(concat!(
            r"`[^`\n]+`",                                    // `code`
            r"|\b[A-Za-z_][A-Za-z0-9_]*\([^()\n]{0,80}\)",   // done(todos, id)
            r"|\b[\w-]+\.(?:js|mjs|cjs|ts|tsx|jsx|py|rs|go|rb|php|java|kt|cs|c|cpp|h|css|scss|html|json|toml|ya?ml|csv|sql|sh)\b", // todo.js
            r"|(?:^|\s)(?:npm|npx|node|cargo|pytest|python|go|deno|pnpm|yarn) [a-z-]+", // npm test
        ))
        .unwrap()
    });
    let r = request.trim();
    !r.is_empty() && r.chars().count() <= MAX_REQUEST_CHARS && re.is_match(r)
}

/// The brief for the express path, or None when the request needs the full preparation.
pub fn plan(request: &str, dir: &Path) -> Option<TaskSpec> {
    if !is_precise(request) {
        return None;
    }
    let command = test_command(dir)?;
    Some(TaskSpec {
        title: title(request),
        role: String::new(),
        context: String::new(),
        objective: request.trim().to_string(),
        constraints: vec![],
        deliverables: vec![],
        // The command itself is the description: it reads the same in every language.
        success_criteria: vec![Criterion { id: "tests".into(), description: format!("`{command}`"), check: Check::Command { command } }],
        output_format: String::new(),
        size: TaskSize::Small,
        risks: vec![],
        direct: true,
        express: true,
        connectors: false,
        skills: false,
    })
}

/// The brief of a correction ("Continue this task"): the session already knows the project and
/// what was done, so the user's words are enough. Only checks a correction cannot contradict are
/// kept from the parent: its commands and its files, not the texts it looked for (the correction
/// may be about them). The user has the last word on the rest.
pub fn follow_up(request: &str, parent: &TaskSpec, dir: &Path) -> Option<TaskSpec> {
    if request.trim().is_empty() || request.chars().count() > MAX_REQUEST_CHARS {
        return None;
    }
    let mut criteria: Vec<Criterion> = parent.success_criteria.iter().filter(|c| matches!(c.check, Check::Command { .. } | Check::FileExists { .. })).cloned().collect();
    if let Some(command) = test_command(dir) {
        if !criteria.iter().any(|c| matches!(c.check, Check::Command { .. })) {
            criteria.push(Criterion { id: "tests".into(), description: format!("`{command}`"), check: Check::Command { command } });
        }
    }
    criteria.push(Criterion { id: "you".into(), description: title(request), check: Check::Manual });
    Some(TaskSpec {
        title: title(request),
        role: String::new(),
        context: String::new(),
        objective: request.trim().to_string(),
        constraints: vec![],
        deliverables: vec![],
        success_criteria: criteria,
        output_format: String::new(),
        size: TaskSize::Small,
        risks: vec![],
        direct: true,
        express: true,
        connectors: false,
        skills: false,
    })
}

/// A few words that only ask to go on with what was being done ("reprends", "continue le
/// projet", "keep going"…), in the window's languages.
pub fn is_go_on(request: &str) -> bool {
    let r = request.trim().to_lowercase();
    if r.is_empty() || r.chars().count() > 60 || r.split_whitespace().count() > 8 {
        return false;
    }
    const WORDS: &[&str] = &[
        "reprend", "continu", "poursui", "vas-y", "vas y", "on y va", "keep going", "carry on", "go on", "resume", "sigue", "seguir", "prosigue",
        "weiter", "fortsetz", "続け", "続き", "再開", "계속", "이어서", "जारी", "आगे बढ़", "تابع", "أكمل", "واصل", "lanjut", "teruskan",
    ];
    WORDS.iter().any(|w| r.contains(w))
}

/// First line of the request, cut at a word boundary.
fn title(request: &str) -> String {
    let line = request.trim().lines().next().unwrap_or("").trim();
    if line.chars().count() <= 70 {
        return line.to_string();
    }
    let cut: String = line.chars().take(70).collect();
    match cut.rfind(' ') {
        Some(i) if i > 30 => format!("{}…", &cut[..i]),
        _ => format!("{cut}…"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_words_asking_to_go_on_are_recognised() {
        for yes in ["reprends", "Continue le projet", "vas-y, continue", "keep going", "Mach weiter", "続けて", "계속해", "lanjutkan", "sigue"] {
            assert!(is_go_on(yes), "{yes}");
        }
        for no in ["", "Ajoute une page contact", "Change la couleur du bouton en bleu et ajoute un formulaire de contact complet avec validation"] {
            assert!(!is_go_on(no), "{no}");
        }
    }

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (name, body) in files {
            let p = d.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        d
    }

    #[test]
    fn precise_requests_name_code() {
        assert!(is_precise("Add an exported function done(todos, id) and tests."));
        assert!(is_precise("Ajoute une commande `node todo.js export <fichier.csv>`"));
        assert!(is_precise("Fix the bug in invoice.js"));
        assert!(is_precise("Make npm test pass again"));
        assert!(!is_precise("Make me a website for my bakery in Lyon."));
        assert!(!is_precise("My clients complain: the total of my invoices is off by a few cents."));
        assert!(!is_precise(&format!("Add done(todos, id). {}", "More details. ".repeat(100))), "long requests get the full preparation");
    }

    #[test]
    fn finds_the_projects_test_command() {
        assert_eq!(test_command(project(&[("package.json", r#"{"scripts":{"test":"node --test"}}"#)]).path()).as_deref(), Some("npm test"));
        assert_eq!(test_command(project(&[("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#)]).path()), None);
        assert_eq!(test_command(project(&[("package.json", r#"{"name":"x"}"#)]).path()), None);
        assert_eq!(test_command(project(&[("Cargo.toml", "[package]")]).path()).as_deref(), Some("cargo test"));
        assert_eq!(test_command(project(&[("tests/test_api.py", "")]).path()).as_deref(), Some("pytest"));
        assert_eq!(test_command(project(&[("App.sln", ""), ("App/App.csproj", "<Project/>")]).path()).as_deref(), Some("dotnet build"));
        assert_eq!(test_command(project(&[("App.sln", ""), ("Tests/Tests.csproj", "<PackageReference Include=\"Microsoft.NET.Test.Sdk\" />")]).path()).as_deref(), Some("dotnet test"));
        assert_eq!(test_command(project(&[("Package.swift", "")]).path()).as_deref(), Some("swift test"));
        assert_eq!(test_command(project(&[("Makefile", "build:\n\tcc a.c\ntest:\n\t./run\n")]).path()).as_deref(), Some("make test"));
        assert_eq!(test_command(project(&[("Makefile", "build:\n\tcc a.c\n")]).path()), None);
        for c in ["dotnet build", "dotnet test", "swift test", "make test", "unity compile"] {
            assert!(crate::engine::verify::is_safe_command(c), "{c}");
        }
        assert_eq!(test_command(project(&[("index.html", "<h1>")]).path()), None);
    }

    #[test]
    fn the_express_brief_is_checked_by_the_tests_only() {
        let d = project(&[("package.json", r#"{"scripts":{"test":"node --test"}}"#)]);
        let s = plan("Add an exported function done(todos, id), with tests.", d.path()).unwrap();
        assert!(s.express && s.direct);
        assert_eq!(s.success_criteria.len(), 1);
        assert_eq!(s.success_criteria[0].check, Check::Command { command: "npm test".into() });
        assert!(crate::engine::verify::is_safe_command("npm test"));
        assert!(plan("Make me a website", d.path()).is_none());
        assert!(plan("Add done(todos, id)", project(&[("index.html", "")]).path()).is_none(), "no tests, no express");
    }

    #[test]
    fn a_correction_keeps_only_the_checks_it_cannot_contradict() {
        let d = project(&[("index.html", "<h1>")]);
        let mut parent = plan("Add done(todos, id)", project(&[("package.json", r#"{"scripts":{"test":"node --test"}}"#)]).path()).unwrap();
        parent.success_criteria = vec![
            Criterion { id: "c1".into(), description: "page".into(), check: Check::FileExists { path: "index.html".into() } },
            Criterion { id: "c2".into(), description: "hours".into(), check: Check::FileContains { path: "index.html".into(), pattern: "9 am".into() } },
            Criterion { id: "c3".into(), description: "look".into(), check: Check::Judge },
        ];
        let s = follow_up("We open at 10 am, not 9.", &parent, d.path()).unwrap();
        let kinds: Vec<&str> = s.success_criteria.iter().map(|c| c.check.kind()).collect();
        assert_eq!(kinds, ["file_exists", "manual"], "the old hours and the reviewer are not checked again");
        assert!(s.express && s.direct);
        let d = project(&[("package.json", r#"{"scripts":{"test":"node --test"}}"#)]);
        let s = follow_up("Sort it", &parent, d.path()).unwrap();
        assert!(s.success_criteria.iter().any(|c| c.check == Check::Command { command: "npm test".into() }), "the project's tests still decide");
        assert!(follow_up("  ", &parent, d.path()).is_none());
        assert!(follow_up(&"long ".repeat(300), &parent, d.path()).is_none(), "a long request gets the full preparation");
    }

    #[test]
    fn titles_stay_short() {
        assert_eq!(title("Add done(todos, id)"), "Add done(todos, id)");
        let t = title("Add a command `node todo.js export <file.csv>` that exports the tasks as CSV with an exported function toCsv(todos)");
        assert!(t.chars().count() <= 71 && t.ends_with('…'), "{t}");
    }
}
