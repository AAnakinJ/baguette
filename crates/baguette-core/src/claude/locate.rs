use std::path::PathBuf;

/// Environment variable to force a specific binary (used by tests and the fake CLI).
pub const OVERRIDE_VAR: &str = "BATON_CLAUDE_BIN";

fn exe_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    }
}

/// Finds the official Claude Code binary: override variable, PATH, then the native
/// installer's default locations.
pub fn find_claude() -> Option<PathBuf> {
    if let Ok(p) = std::env::var(OVERRIDE_VAR) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in exe_names() {
                let c = dir.join(n);
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let home = PathBuf::from(home);
    let mut dirs: Vec<PathBuf> = [".local/bin", ".claude/local", ".npm-global/bin"].iter().map(|rel| home.join(rel)).collect();
    // Homebrew (Apple silicon, then Intel Macs and some Linux setups).
    if !cfg!(windows) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    for dir in dirs {
        for n in exe_names() {
            let c = dir.join(n);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

const PATH_START: &str = "__BAGUETTE_PATH__";
const PATH_END: &str = "__BAGUETTE_END__";

/// The PATH printed between the markers, then the folders of `current` it lacks, in order.
pub fn merged_path(shell_output: &str, current: &str) -> Option<String> {
    let start = shell_output.find(PATH_START)? + PATH_START.len();
    let len = shell_output[start..].find(PATH_END)?;
    let shell = shell_output[start..start + len].trim();
    if shell.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for p in shell.split(':').chain(current.split(':')) {
        if !p.is_empty() && !parts.contains(&p) {
            parts.push(p);
        }
    }
    Some(parts.join(":"))
}

/// An app opened from the macOS Finder gets a bare PATH (/usr/bin:/bin:/usr/sbin:/sbin): neither
/// Claude Code nor the tools it runs (node, git, python from Homebrew...) would be found. The
/// PATH of the user's login shell is taken once, at start, as a terminal would have it. Its
/// output is read between markers, so whatever the shell prints when it starts is ignored.
pub fn adopt_login_shell_path() {
    let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    let script = format!("printf '%s%s%s' '{PATH_START}' \"$PATH\" '{PATH_END}'");
    let Ok(mut child) = std::process::Command::new(&shell)
        .args(["-ilc", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    let mut stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(s) = stdout.as_mut() {
            let _ = std::io::Read::read_to_string(s, &mut out);
        }
        let _ = tx.send(out);
    });
    // A shell that waits for something must not hold the app back.
    let out = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    if let Some(path) = merged_path(&out, &std::env::var("PATH").unwrap_or_default()) {
        std::env::set_var("PATH", path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_path_comes_first_and_nothing_twice() {
        let out = "Welcome!\n__BAGUETTE_PATH__/opt/homebrew/bin:/usr/bin:/bin__BAGUETTE_END__";
        assert_eq!(merged_path(out, "/usr/bin:/bin:/usr/sbin:/sbin").as_deref(), Some("/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"));
        assert_eq!(merged_path("no markers", "/usr/bin"), None);
        assert_eq!(merged_path("__BAGUETTE_PATH____BAGUETTE_END__", "/usr/bin"), None, "an empty PATH changes nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_login_shell_gives_its_path() {
        if !std::path::Path::new("/bin/sh").exists() {
            return;
        }
        let out = std::process::Command::new("/bin/sh").args(["-c", &format!("printf '%s%s%s' '{PATH_START}' \"$PATH\" '{PATH_END}'")]).output().unwrap();
        let merged = merged_path(&String::from_utf8_lossy(&out.stdout), "/nowhere").unwrap();
        assert!(merged.ends_with(":/nowhere") || merged == "/nowhere", "{merged}");
    }
}
