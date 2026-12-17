//! Unity projects: Baguette checks that the game's scripts compile by starting the project's own
//! Unity editor without a window (`-batchmode`), the way a build server does. Nothing is built
//! or published; Unity only imports and compiles, as when the project is opened.

use super::verify::ItemStatus;
use crate::claude::command::base_command;
use crate::redact::redact;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// The check command Baguette understands for Unity projects (not a real program).
pub const COMPILE: &str = "unity compile";
/// Importing a large project the first time takes a while.
const MIN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const MAX_ERRORS: usize = 20;

/// A Unity project: `Assets` and `ProjectSettings/ProjectVersion.txt`.
pub fn is_project(dir: &Path) -> bool {
    dir.join("Assets").is_dir() && dir.join("ProjectSettings").join("ProjectVersion.txt").is_file()
}

/// "6000.3.23f1", from `ProjectSettings/ProjectVersion.txt`.
pub fn editor_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("ProjectSettings").join("ProjectVersion.txt")).ok()?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("m_EditorVersion:"))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'))
}

/// Where Unity Hub installs editors (its default folders, and the one chosen in the Hub).
fn hub_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramW6432"] {
            if let Some(p) = std::env::var_os(var) {
                out.push(PathBuf::from(p).join("Unity").join("Hub").join("Editor"));
            }
        }
    } else if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/Applications/Unity/Hub/Editor"));
    }
    if let Some(home) = dirs_home() {
        out.push(home.join("Unity").join("Hub").join("Editor"));
    }
    // The folder chosen in Unity Hub ("Installs location"), kept as a JSON string.
    let config = if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("UnityHub"))
    } else if cfg!(target_os = "macos") {
        dirs_home().map(|h| h.join("Library").join("Application Support").join("UnityHub"))
    } else {
        dirs_home().map(|h| h.join(".config").join("UnityHub"))
    };
    if let Some(text) = config.and_then(|c| std::fs::read_to_string(c.join("secondaryInstallPath.json")).ok()) {
        if let Ok(path) = serde_json::from_str::<String>(text.trim()) {
            if !path.trim().is_empty() {
                out.push(PathBuf::from(path));
            }
        }
    }
    out
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn editor_in(folder: &Path, version: &str) -> PathBuf {
    let root = folder.join(version);
    if cfg!(windows) {
        root.join("Editor").join("Unity.exe")
    } else if cfg!(target_os = "macos") {
        root.join("Unity.app").join("Contents").join("MacOS").join("Unity")
    } else {
        root.join("Editor").join("Unity")
    }
}

/// The editor of the project's own Unity version. `BAGUETTE_UNITY_EDITOR` overrides it (tests,
/// unusual installs).
pub fn editor(dir: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BAGUETTE_UNITY_EDITOR").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let version = editor_version(dir)?;
    hub_folders().into_iter().map(|f| editor_in(&f, &version)).find(|p| p.is_file())
}

/// Unity is open on the project: it keeps `Temp/UnityLockfile` locked (Windows), or the file
/// is there (elsewhere; Unity removes it when it closes).
pub fn is_open(dir: &Path) -> bool {
    let lock = dir.join("Temp").join("UnityLockfile");
    if !lock.exists() {
        return false;
    }
    if cfg!(windows) {
        std::fs::OpenOptions::new().write(true).open(&lock).is_err()
    } else {
        true
    }
}

/// The compiler errors in a Unity log ("Assets/Player.cs(12,5): error CS0103: ...").
fn compile_errors(log: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for line in log.lines().map(str::trim) {
        if line.contains(": error CS") && !seen.iter().any(|s: &String| s == line) {
            seen.push(line.to_string());
            if seen.len() >= MAX_ERRORS {
                break;
            }
        }
    }
    seen
}

fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Opens the project in Unity without a window, lets it compile the scripts, and reads its log.
pub async fn compile(dir: &Path, timeout: Duration) -> (ItemStatus, String) {
    let Some(editor) = editor(dir) else {
        let version = editor_version(dir).unwrap_or_else(|| "?".into());
        return (ItemStatus::Error, format!("Unity {version} is not installed where Unity Hub puts it: the scripts could not be checked."));
    };
    if is_open(dir) {
        return (ItemStatus::Error, "Unity is open on this project: close it, then check again (Unity cannot open the same project twice).".into());
    }
    run(&editor, dir, timeout).await
}

async fn run(editor: &Path, dir: &Path, timeout: Duration) -> (ItemStatus, String) {
    let log = std::env::temp_dir().join(format!("baguette-unity-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let mut cmd = base_command(editor);
    cmd.args(["-batchmode", "-nographics", "-quit", "-projectPath"])
        .arg(dir)
        .arg("-logFile")
        .arg(&log)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (ItemStatus::Error, format!("could not start Unity: {e}")),
    };
    let limit = timeout.max(MIN_TIMEOUT);
    let status = match tokio::time::timeout(limit, child.wait_with_output()).await {
        Err(_) => return (ItemStatus::Failed, format!("Unity did not finish within {} min", limit.as_secs() / 60)),
        Ok(Err(e)) => return (ItemStatus::Error, e.to_string()),
        Ok(Ok(out)) => out.status,
    };
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    let errors = compile_errors(&text);
    if !errors.is_empty() {
        return (ItemStatus::Failed, redact(&format!("The scripts do not compile:\n{}", errors.join("\n"))).into_owned());
    }
    if status.success() {
        return (ItemStatus::Passed, format!("The scripts compile (Unity {}).", editor_version(dir).unwrap_or_default()));
    }
    // No compiler error, but Unity stopped: licence, package or import problem.
    (ItemStatus::Error, redact(&format!("Unity stopped (exit code {}):\n{}", status.code().map_or("?".into(), |c| c.to_string()), tail(&text, 15))).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unity_project(version: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("Assets")).unwrap();
        std::fs::create_dir_all(d.path().join("ProjectSettings")).unwrap();
        std::fs::write(d.path().join("ProjectSettings").join("ProjectVersion.txt"), format!("m_EditorVersion: {version}\nm_EditorVersionWithRevision: {version} (abc)\n")).unwrap();
        d
    }

    #[test]
    fn reads_the_project_and_its_unity_version() {
        let d = unity_project("6000.3.23f1");
        assert!(is_project(d.path()));
        assert_eq!(editor_version(d.path()).as_deref(), Some("6000.3.23f1"));
        assert!(!is_project(tempfile::tempdir().unwrap().path()));
        let windows = if cfg!(windows) { r"C:\Hub\Editor\6000.3.23f1\Editor\Unity.exe" } else if cfg!(target_os = "macos") { "/Hub/Editor/6000.3.23f1/Unity.app/Contents/MacOS/Unity" } else { "/Hub/Editor/6000.3.23f1/Editor/Unity" };
        let hub = if cfg!(windows) { r"C:\Hub\Editor" } else { "/Hub/Editor" };
        assert_eq!(editor_in(Path::new(hub), "6000.3.23f1"), PathBuf::from(windows));
    }

    #[test]
    fn finds_compiler_errors_in_the_log() {
        let log = "Refreshing native plugins\nAssets/Player.cs(12,5): error CS0103: The name 'speed' does not exist\nAssets/Player.cs(12,5): error CS0103: The name 'speed' does not exist\nScripts have compiler errors.\n";
        assert_eq!(compile_errors(log), vec!["Assets/Player.cs(12,5): error CS0103: The name 'speed' does not exist".to_string()]);
        assert!(compile_errors("warning CS0168: unused\nExiting batchmode successfully now!").is_empty());
    }

    /// A stand-in for Unity: writes `log` to the file after -logFile, exits with `code`.
    fn fake_editor(dir: &Path, name: &str, log: &str, code: i32) -> PathBuf {
        if cfg!(windows) {
            let p = dir.join(format!("{name}.cmd"));
            let lines: String = log.lines().map(|l| format!("echo {l}>> \"%~7\"\r\n")).collect();
            std::fs::write(&p, format!("@echo off\r\n{lines}exit /b {code}\r\n")).unwrap();
            p
        } else {
            let p = dir.join(format!("{name}.sh"));
            let lines: String = log.lines().map(|l| format!("echo '{l}' >> \"$7\"\n")).collect();
            std::fs::write(&p, format!("#!/bin/sh\n{lines}exit {code}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        }
    }

    /// Linux can refuse to start a script just written while another test starts a program
    /// at the same moment ("Text file busy"): tried again then.
    async fn run(editor: &Path, project: &Path, limit: Duration) -> (ItemStatus, String) {
        for _ in 0..20 {
            let r = super::run(editor, project, limit).await;
            if !r.1.contains("Text file busy") {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        super::run(editor, project, limit).await
    }

    #[tokio::test]
    async fn a_failed_compile_shows_the_errors() {
        let d = unity_project("6000.3.23f1");
        let tools = tempfile::tempdir().unwrap();
        let ok = fake_editor(tools.path(), "ok", "Exiting batchmode successfully now", 0);
        let (status, text) = run(&ok, d.path(), Duration::from_secs(60)).await;
        assert_eq!(status, ItemStatus::Passed, "{text}");
        let ko = fake_editor(tools.path(), "ko", "Assets/Player.cs(12,5): error CS0103: The name speed does not exist\nScripts have compiler errors.", 1);
        let (status, text) = run(&ko, d.path(), Duration::from_secs(60)).await;
        assert_eq!(status, ItemStatus::Failed, "{text}");
        assert!(text.contains("Player.cs(12,5): error CS0103"), "{text}");
        let broken = fake_editor(tools.path(), "broken", "No valid Unity licence", 1);
        assert_eq!(run(&broken, d.path(), Duration::from_secs(60)).await.0, ItemStatus::Error);
    }
}
