//! "Launch": starts what a task made, the way Claude said at the end of its work (or the
//! project's own start script). The command runs in a terminal window of its own, in the project
//! folder, where the person sees it and closes it; the address opens in their browser once it
//! answers. Only on a click, and only what the task's record holds.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// What to open: a web address, or a file inside the project folder. Anything else is refused.
pub fn target(dir: &Path, open: &str) -> Option<String> {
    let open = open.trim();
    if open.is_empty() {
        return None;
    }
    let lower = open.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        // It is given to the system's command line: nothing that could end the address there.
        let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '^');
        return (!open.contains(odd)).then(|| open.to_string());
    }
    if lower.contains("://") {
        return None;
    }
    let path = if Path::new(open).is_absolute() { PathBuf::from(open) } else { dir.join(open) };
    // The usual form: many programs do not open the \\?\ one of Windows.
    let path = crate::dunce_canonical(&path).ok()?;
    let root = crate::dunce_canonical(dir).ok()?;
    path.starts_with(&root).then(|| path.display().to_string())
}

/// Host and port of a local address, to wait until it answers.
fn local_port(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let host = rest.split(['/', '?', '#']).next()?;
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) => (n, p.to_string()),
        None => (host, if url.starts_with("https") { "443".into() } else { "80".into() }),
    };
    matches!(name, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]").then(|| format!("127.0.0.1:{port}"))
}

/// Opens an address or a file with what the system uses for it.
pub fn open_with_system(what: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("cmd").raw_arg(format!("/c start \"\" \"{what}\"")).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).spawn()?;
    }
    #[cfg(target_os = "macos")]
    Command::new("open").arg(what).stdin(Stdio::null()).spawn()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    Command::new("xdg-open").arg(what).stdin(Stdio::null()).spawn()?;
    Ok(())
}

/// Runs a command in a new terminal window, in the project folder; the window stays open.
pub fn run_in_window(dir: &Path, title: &str, command: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let title: String = title.chars().filter(|c| !matches!(c, '"' | '&' | '|' | '<' | '>' | '^')).collect();
        // The command stays inside quotes for the first cmd (so && and | are not its own), the
        // second one takes them away and runs it.
        Command::new("cmd")
            .raw_arg(format!("/c start \"{title}\" cmd /k \"{command}\""))
            .current_dir(dir)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = title;
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let line = format!("cd '{}' && {}", dir.display().to_string().replace('\'', "'\\''"), command);
        Command::new("osascript")
            .arg("-e")
            .arg(format!("tell application \"Terminal\" to do script \"{}\"", esc(&line)))
            .arg("-e")
            .arg("tell application \"Terminal\" to activate")
            .stdin(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = title;
        let script = format!("{command}; echo; exec \"${{SHELL:-sh}}\"");
        for (term, args) in [
            ("x-terminal-emulator", vec!["-e", "sh", "-c"]),
            ("gnome-terminal", vec!["--", "sh", "-c"]),
            ("konsole", vec!["-e", "sh", "-c"]),
            ("xfce4-terminal", vec!["-x", "sh", "-c"]),
            ("xterm", vec!["-e", "sh", "-c"]),
        ] {
            if Command::new(term).args(&args).arg(&script).current_dir(dir).stdin(Stdio::null()).spawn().is_ok() {
                return Ok(());
            }
        }
        // No terminal found: it still runs, without a window.
        Command::new("sh").arg("-c").arg(command).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        Ok(())
    }
}

/// Starts the command (if any), then opens the address once it answers (two minutes at most,
/// a dependency install can take that long), or the file right away.
pub async fn start(dir: PathBuf, title: String, command: String, open: Option<String>) -> std::io::Result<()> {
    if !command.trim().is_empty() {
        run_in_window(&dir, &title, command.trim())?;
    }
    let Some(open) = open else { return Ok(()) };
    if command.trim().is_empty() {
        return open_with_system(&open);
    }
    tokio::spawn(async move {
        if let Some(addr) = local_port(&open) {
            for _ in 0..120 {
                // A local port refuses at once while nothing listens on it.
                if addr.parse().is_ok_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(500)).is_ok()) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        } else {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let _ = open_with_system(&open);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_and_files_of_the_project_open() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<p>hi</p>").unwrap();
        assert_eq!(target(dir.path(), "http://localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert!(target(dir.path(), "index.html").is_some_and(|p| p.ends_with("index.html")));
        assert_eq!(target(dir.path(), "http://localhost:3000/?a=1&b=2").as_deref(), Some("http://localhost:3000/?a=1&b=2"));
        assert_eq!(target(dir.path(), "http://localhost\" & calc \""), None);
        assert_eq!(target(dir.path(), "file:///etc/passwd"), None);
        assert_eq!(target(dir.path(), "../outside.html"), None);
        assert_eq!(target(dir.path(), "missing.html"), None);
        assert_eq!(target(dir.path(), ""), None);
    }

    #[test]
    fn a_local_address_is_waited_for() {
        assert_eq!(local_port("http://localhost:3000/game").as_deref(), Some("127.0.0.1:3000"));
        assert_eq!(local_port("http://127.0.0.1:5173").as_deref(), Some("127.0.0.1:5173"));
        assert_eq!(local_port("https://example.com/x"), None);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// Half a minute at most: opening a window is slow on a busy computer.
    fn wait_for(file: &Path) -> bool {
        (0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            file.is_file()
        })
    }

    /// Really starts things: the windows close by themselves.
    #[test]
    fn a_file_opens_and_a_command_runs_in_the_project_folder() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("My project");
        std::fs::create_dir(&project).unwrap();
        // What opening gives to Windows: a plain path, as a person would write it.
        std::fs::write(project.join("page.cmd"), "@echo ok> \"%~dp0opened.txt\"\r\n@exit\r\n").unwrap();
        let page = target(&project, "page.cmd").unwrap();
        assert!(!page.starts_with(r"\\?\"), "{page}");
        open_with_system(&page).unwrap();
        assert!(wait_for(&project.join("opened.txt")), "file not opened: {page}");
        // An absolute path, as Claude may write it.
        let absolute = project.join("page.cmd").display().to_string();
        assert!(target(&project, &absolute).is_some());
        run_in_window(&project, "Test & co", "echo one> one.txt && echo two> \"two words.txt\" && exit").unwrap();
        assert!(wait_for(&project.join("two words.txt")), "command not run");
        assert!(project.join("one.txt").is_file());
    }
}
