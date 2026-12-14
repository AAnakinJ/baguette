//! The screen and the keyboard. Everything shown goes through `Ui::line`: text that comes from
//! Claude, from files or from the web can then never drive the terminal (escape sequences).

use std::io::{BufRead, IsTerminal, Write};
use std::sync::Mutex;
use tokio::sync::mpsc;

// Styles are marked with characters that mean nothing, turned into colours at the very end.
const MARKS: &[(char, &str)] = &[
    ('\u{f0000}', "\x1b[0m"),
    ('\u{f0001}', "\x1b[1m"),
    ('\u{f0002}', "\x1b[2m"),
    ('\u{f0003}', "\x1b[32m"),
    ('\u{f0004}', "\x1b[33m"),
    ('\u{f0005}', "\x1b[31m"),
    ('\u{f0006}', "\x1b[36m"),
];

fn style(n: usize, s: &str) -> String {
    format!("{}{s}{}", MARKS[n].0, MARKS[0].0)
}
pub fn bold(s: impl AsRef<str>) -> String {
    style(1, s.as_ref())
}
pub fn dim(s: impl AsRef<str>) -> String {
    style(2, s.as_ref())
}
pub fn green(s: impl AsRef<str>) -> String {
    style(3, s.as_ref())
}
pub fn yellow(s: impl AsRef<str>) -> String {
    style(4, s.as_ref())
}
pub fn red(s: impl AsRef<str>) -> String {
    style(5, s.as_ref())
}
pub fn cyan(s: impl AsRef<str>) -> String {
    style(6, s.as_ref())
}

/// What may be shown: no control character but the line break and the tab.
pub fn paint(s: &str, colors: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match MARKS.iter().find(|(m, _)| *m == c) {
            Some((_, code)) if colors => out.push_str(code),
            Some(_) => {}
            None if c.is_control() && c != '\n' && c != '\t' => {}
            None => out.push(c),
        }
    }
    out
}

/// Characters a terminal may show on one line of `width` columns (wide ones count double).
fn fit(s: &str, width: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in s.chars() {
        let styled = MARKS.iter().any(|(m, _)| *m == c);
        let w = if styled { 0 } else if (c as u32) >= 0x1100 && !matches!(c as u32, 0x2000..=0x2E7F) { 2 } else { 1 };
        if used + w > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

enum Read {
    Line,
    /// A pasted text of several lines comes as one.
    Block,
}

struct Input {
    ask: std::sync::mpsc::Sender<Read>,
    got: mpsc::UnboundedReceiver<Option<String>>,
    /// A line was asked for and has not come yet.
    pending: bool,
}

pub struct Ui {
    /// Someone is at the keyboard.
    pub interactive: bool,
    colors: bool,
    /// The lines that come and go (what is being done, the elapsed time).
    live: bool,
    /// `--json`: only the result goes to the standard output, the rest is not shown.
    pub quiet: bool,
    bottom: Mutex<Option<String>>,
    input: tokio::sync::Mutex<Input>,
    signals: tokio::sync::watch::Receiver<u32>,
}

impl Ui {
    pub fn new(quiet: bool) -> Ui {
        let forced = std::env::var_os("BAGUETTE_INTERACTIVE").is_some();
        let (tty_in, tty_out) = (std::io::stdin().is_terminal(), std::io::stdout().is_terminal());
        let vt = tty_out && enable_colors();
        let (ask, asked) = std::sync::mpsc::channel::<Read>();
        let (tx, got) = mpsc::unbounded_channel();
        // Reads only when asked: what is typed for another program (an editor, git) stays its own.
        std::thread::spawn(move || {
            while let Ok(kind) = asked.recv() {
                if tx.send(read(matches!(kind, Read::Block))).is_err() {
                    break;
                }
            }
        });
        Ui {
            interactive: !quiet && (forced || (tty_in && tty_out)),
            colors: vt && std::env::var_os("NO_COLOR").is_none(),
            live: vt && !quiet,
            quiet,
            bottom: Mutex::new(None),
            input: tokio::sync::Mutex::new(Input { ask, got, pending: false }),
            signals: watch_signals(),
        }
    }

    pub fn line(&self, s: impl AsRef<str>) {
        if self.quiet {
            return;
        }
        let mut out = std::io::stdout().lock();
        let bottom = self.bottom.lock().expect("lock");
        if bottom.is_some() && self.live {
            let _ = write!(out, "\r\x1b[2K");
        }
        // `head`, a closed window: nobody reads any more, which is not a reason to crash.
        let _ = writeln!(out, "{}", paint(s.as_ref(), self.colors));
        if let Some(b) = bottom.as_ref() {
            let _ = write!(out, "{}", paint(b, self.colors));
        }
        let _ = out.flush();
    }

    pub fn gap(&self) {
        self.line("");
    }

    /// The result of a command asked with `--json`.
    pub fn json(&self, v: &serde_json::Value) {
        let _ = writeln!(std::io::stdout().lock(), "{}", serde_json::to_string_pretty(v).unwrap_or_default());
    }

    /// Errors go to the error output, so that a script can tell them apart.
    pub fn error(&self, s: &str) {
        self.status(None);
        let _ = writeln!(std::io::stderr().lock(), "{}", paint(s, self.colors && std::io::stderr().is_terminal()));
    }

    /// The line at the bottom that changes in place. None: gone.
    pub fn status(&self, s: Option<&str>) {
        if !self.live {
            return;
        }
        let mut out = std::io::stdout().lock();
        let mut bottom = self.bottom.lock().expect("lock");
        if s.is_none() && bottom.is_none() {
            return;
        }
        *bottom = s.map(|s| fit(s, columns().saturating_sub(1)));
        let _ = write!(out, "\r\x1b[2K{}", paint(bottom.as_deref().unwrap_or(""), self.colors));
        let _ = out.flush();
    }

    pub fn bell(&self) {
        if self.live {
            let _ = write!(std::io::stdout().lock(), "\x07");
            let _ = std::io::stdout().flush();
        }
    }

    /// How many times the person asked to stop (Ctrl-C, or closed the window).
    pub fn stops(&self) -> tokio::sync::watch::Receiver<u32> {
        self.signals.clone()
    }

    async fn answer(&self, kind: Read) -> Option<String> {
        let mut i = self.input.lock().await;
        if !i.pending {
            let _ = i.ask.send(kind);
            i.pending = true;
        }
        let r = i.got.recv().await.flatten();
        i.pending = false;
        r
    }

    async fn ask(&self, prompt: &str, kind: Read) -> Option<String> {
        let mut stops = self.stops();
        stops.borrow_and_update();
        {
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "{}", paint(prompt, self.colors));
            let _ = out.flush();
            *self.bottom.lock().expect("lock") = Some(prompt.to_string());
        }
        let r = tokio::select! {
            r = self.answer(kind) => r,
            _ = stops.changed() => None,
        };
        *self.bottom.lock().expect("lock") = None;
        if r.is_none() {
            println!();
        }
        r
    }

    /// One line typed by the person. None: end of input, or Ctrl-C.
    pub async fn prompt(&self, prompt: &str) -> Option<String> {
        self.ask(prompt, Read::Line).await.map(|s| s.trim().to_string())
    }

    /// A request: several lines when pasted, or when a line ends with `\`.
    pub async fn prompt_text(&self, prompt: &str) -> Option<String> {
        self.ask(prompt, Read::Block).await.map(|s| s.trim().to_string())
    }

    /// Typed without being shown.
    pub async fn secret(&self, prompt: &str) -> Option<String> {
        let quiet = Echo::off();
        let r = self.ask(prompt, Read::Line).await.map(|s| s.trim().to_string());
        if quiet.changed {
            println!();
        }
        r
    }

    /// Enter pressed while something is under way.
    pub async fn enter(&self) {
        if self.answer(Read::Line).await.is_none() {
            // No keyboard: never answers.
            std::future::pending::<()>().await;
        }
    }
}

fn read(block: bool) -> Option<String> {
    let mut all = String::new();
    loop {
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => return (!all.is_empty()).then_some(all),
            Ok(_) => {}
        }
        let text = line.trim_end_matches(['\r', '\n']);
        let goes_on = text.ends_with('\\');
        all.push_str(text.strip_suffix('\\').unwrap_or(text));
        if !block || !(goes_on || more_typed()) {
            return Some(all);
        }
        all.push('\n');
    }
}

/// More text is already there, right behind this line: it was pasted.
fn more_typed() -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GetStdHandle, PeekConsoleInputW, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE};
        let mut events: [INPUT_RECORD; 256] = unsafe { std::mem::zeroed() };
        let mut n = 0u32;
        let ok = unsafe { PeekConsoleInputW(GetStdHandle(STD_INPUT_HANDLE), events.as_mut_ptr(), events.len() as u32, &mut n) };
        ok != 0
            && events[..n as usize].iter().any(|e| {
                e.EventType == KEY_EVENT as u16 && unsafe { e.Event.KeyEvent.bKeyDown != 0 && e.Event.KeyEvent.uChar.UnicodeChar != 0 }
            })
    }
    #[cfg(unix)]
    {
        let mut p = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, 0) > 0 && p.revents & libc::POLLIN != 0 }
    }
}

/// The keys typed are not shown until this is dropped.
struct Echo {
    changed: bool,
    #[cfg(windows)]
    mode: u32,
}

impl Echo {
    fn off() -> Echo {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE};
            let h = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            let changed = GetConsoleMode(h, &mut mode) != 0 && SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) != 0;
            Echo { changed, mode }
        }
        #[cfg(unix)]
        Echo { changed: std::io::stdin().is_terminal() && std::process::Command::new("stty").arg("-echo").status().is_ok_and(|s| s.success()) }
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        if !self.changed {
            return;
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Console::{GetStdHandle, SetConsoleMode, STD_INPUT_HANDLE};
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), self.mode);
        }
        #[cfg(unix)]
        let _ = std::process::Command::new("stty").arg("echo").status();
    }
}

/// Colours and lines that change in place: built in everywhere but in the older Windows console.
fn enable_colors() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE};
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(h, &mut mode) != 0 && SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
    #[cfg(unix)]
    std::env::var("TERM").is_ok_and(|t| t != "dumb")
}

pub fn columns() -> usize {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{GetConsoleScreenBufferInfo, GetStdHandle, CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE};
        let mut i: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut i) != 0 {
            return (i.srWindow.Right - i.srWindow.Left + 1).max(20) as usize;
        }
    }
    #[cfg(unix)]
    unsafe {
        let mut w: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut w) == 0 && w.ws_col > 0 {
            return (w.ws_col as usize).max(20);
        }
    }
    80
}

/// Counts the requests to stop. Closing the terminal window counts as two: stop and leave.
fn watch_signals() -> tokio::sync::watch::Receiver<u32> {
    let (tx, rx) = tokio::sync::watch::channel(0);
    tokio::spawn(async move {
        #[cfg(unix)]
        let mut gone = {
            use tokio::signal::unix::{signal, SignalKind};
            (signal(SignalKind::hangup()).expect("signal"), signal(SignalKind::terminate()).expect("signal"))
        };
        #[cfg(windows)]
        let mut gone = (tokio::signal::windows::ctrl_close().expect("signal"), tokio::signal::windows::ctrl_shutdown().expect("signal"));
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => tx.send_modify(|n| *n += 1),
                _ = gone.0.recv() => tx.send_modify(|n| *n += LEAVE),
                _ = gone.1.recv() => tx.send_modify(|n| *n += LEAVE),
            }
        }
    });
    rx
}

pub const LEAVE: u32 = 1000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_outside_cannot_drive_the_terminal() {
        assert_eq!(paint("a\x1b]0;title\x07b\x1b[2Jc\u{9b}31m\r\nd", true), "a]0;titleb[2Jc31m\nd");
        assert_eq!(paint(&red("x"), true), "\x1b[31mx\x1b[0m");
        assert_eq!(paint(&red("x"), false), "x");
    }

    #[test]
    fn a_status_line_never_wraps() {
        assert_eq!(fit("abcdef", 4), "abcd");
        assert_eq!(fit("日本語", 5), "日本");
        assert_eq!(paint(&fit(&bold("abc"), 2), false), "ab");
    }
}
