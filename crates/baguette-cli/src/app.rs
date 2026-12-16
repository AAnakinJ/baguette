//! What every command needs: the shared engine, the words, the live display of the work.

use crate::args::Args;
use crate::term::{self, bold, cyan, dim, green, red, yellow, Ui};
use crate::text::{self, Text};
use baguette_app::{AppState, CmdResult};
use baguette_core::claude::ConnectionMode;
use baguette_core::error::ErrorPayload;
use baguette_core::settings::{Settings, UiMode};
use baguette_core::store::Project;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Why a command ends before its end.
#[derive(Debug)]
pub enum Stop {
    /// The person left.
    Quit,
    Failed(ErrorPayload),
    /// Already explained on screen, or the sentence to show.
    Said(String),
    /// Written the wrong way: how it is written.
    Usage(&'static str),
}

pub type Res<T = ()> = Result<T, Stop>;

impl From<ErrorPayload> for Stop {
    fn from(e: ErrorPayload) -> Stop {
        Stop::Failed(e)
    }
}

/// What the work under way shows at the bottom of the screen.
#[derive(Default)]
struct Live {
    running: bool,
    label: String,
    since: Option<Instant>,
    /// Only the events of this task (a waiting request may run behind).
    task: Option<String>,
    spent: Option<f64>,
    /// Money, or a share of the 5-hour window (subscription).
    share: Option<f64>,
    cap: Option<f64>,
    /// A deferred request waits: the key that sends it now.
    hurry: Option<String>,
    paused: bool,
}

/// What the engine's events need, whatever thread they come from.
pub struct Screen {
    pub ui: Ui,
    text: RwLock<Arc<Text>>,
    settings: RwLock<Settings>,
    live: Mutex<Live>,
    pub login: tokio::sync::watch::Sender<Option<bool>>,
}

impl Screen {
    pub fn new(ui: Ui, lang: &str) -> Screen {
        Screen { ui, text: RwLock::new(Arc::new(Text::new(lang))), settings: RwLock::default(), live: Mutex::default(), login: tokio::sync::watch::channel(None).0 }
    }

    pub fn text(&self) -> Arc<Text> {
        self.text.read().expect("lock").clone()
    }

    pub fn event(&self, name: &str, v: Value) {
        let t = self.text();
        match name {
            "task-event" => self.task_event(&t, &v),
            "batch-event" => {
                let waiting = v["waiting"].as_bool().unwrap_or(false);
                let mut live = self.live.lock().expect("lock");
                if !live.running {
                    return;
                }
                live.hurry = waiting.then(|| v["key"].as_str().unwrap_or_default().to_string());
                drop(live);
                if waiting {
                    self.ui.line(yellow(format!("⏳ {}", t.t("batch.waiting"))));
                    if self.ui.interactive {
                        self.ui.line(dim(format!("   ⏎ {}", t.t("batch.dontWait"))));
                    }
                }
            }
            "notice" => {
                let (kind, title) = (v["kind"].as_str().unwrap_or_default(), v["title"].as_str().unwrap_or_default());
                let live = self.live.lock().expect("lock");
                let (busy, long) = (live.running, live.since.is_some_and(|s| s.elapsed() > Duration::from_secs(10)));
                drop(live);
                if self.settings.read().expect("lock").notify && (long || !busy) {
                    self.ui.bell();
                }
                if kind == "share_near" {
                    let left = t.percent(title.parse().unwrap_or_default());
                    self.ui.line(yellow(format!("● {}", t.tv("notice.share_near", &[("left", &left)]))));
                } else if kind == "spend_alert" {
                    let usd: f64 = title.parse().unwrap_or_default();
                    let amount = t.money(usd, &self.settings.read().expect("lock"));
                    self.ui.line(yellow(format!("● {}", t.tv("notice.spend_alert", &[("amount", &amount)]))));
                } else if !busy || kind.starts_with("waiting_") {
                    self.ui.line(cyan(format!("● {}: {title}", t.tv(&format!("notice.{kind}"), &[("count", title)]))));
                }
            }
            "night-event" => self.night_event(&t, &v),
            "setup-log" => self.ui.line(dim(format!("  {}", v.as_str().unwrap_or_default()))),
            "login-url" => self.ui.line(format!("  {}: {}", t.t("onboarding.signInLink"), v.as_str().unwrap_or_default())),
            "login-finished" => {
                self.login.send_replace(v.as_bool());
            }
            _ => {}
        }
    }

    fn task_event(&self, t: &Text, v: &Value) {
        {
            let mut live = self.live.lock().expect("lock");
            let id = v["task_id"].as_str().unwrap_or_default();
            if !live.running || live.task.as_deref().is_some_and(|task| task != id) {
                return;
            }
            live.spent = v["cost_so_far_usd"].as_f64();
        }
        let ev = &v["event"];
        let s = |k: &str| ev[k].as_str().unwrap_or_default();
        match s("kind") {
            "tool_use" if s("name") != "StructuredOutput" => {
                let key = format!("event.{}", s("name"));
                let target = text::one_line(s("summary"), 120);
                let what = if t.find(&key).is_some() { t.tv(&key, &[("target", &target)]) } else { t.tv("event.other", &[("name", s("name"))]) };
                self.ui.line(dim(format!("  · {what}")));
            }
            "text" if !s("text").trim().is_empty() => {
                self.ui.line(format!("  {}", s("text").trim().replace('\n', "\n  ")));
            }
            "rate_limit" if ev["info"]["status"] == "rejected" => {
                if let Some(at) = ev["info"]["resets_at"].as_i64() {
                    self.ui.line(yellow(format!("  ! {}", t.tv("event.rateLimited", &[("time", &text::moment(at))]))));
                }
            }
            "retry" => self.ui.line(yellow(format!("  ! {}", t.t(baguette_core::claude::stream::retry_key(s("reason")))))),
            "model_switched" => self.ui.line(yellow(format!("  ! {}", t.tv("event.modelSwitched", &[("model", s("model"))])))),
            _ => {}
        }
    }

    fn night_event(&self, t: &Text, v: &Value) {
        let s = |k: &str| v[k].as_str().unwrap_or_default();
        let mut live = self.live.lock().expect("lock");
        match s("kind") {
            "task_started" => {
                live.task = Some(s("task_id").to_string());
                live.spent = None;
                live.label = t.tv("night.working", &[("title", s("title"))]);
                let line = bold(format!("\n▶ {}", s("title")));
                drop(live);
                self.ui.line(line);
            }
            "task_finished" => {
                let i = &v["item"];
                drop(live);
                self.ui.line(format!("  {} — {}", t.t(&format!("night.outcome.{}", i["outcome"].as_str().unwrap_or_default())), i["title"].as_str().unwrap_or_default()));
            }
            "paused" => {
                live.paused = true;
                live.label = t.tv("night.paused", &[("time", &text::moment(v["until"].as_i64().unwrap_or_default()))]);
                let line = yellow(format!("  ⏸ {}", live.label));
                drop(live);
                self.ui.line(line);
            }
            "resumed" => live.paused = false,
            _ => {}
        }
    }

    /// "⠹ Working… · 1 min 12 s · 0.12 € / 3.00 € · Ctrl-C: stop"
    fn status_line(&self, frame: usize) -> String {
        const SPIN: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let t = self.text();
        let live = self.live.lock().expect("lock");
        let mut parts = vec![live.label.clone(), text::duration(live.since.map_or(0, |s| s.elapsed().as_millis() as u64))];
        let s = self.settings.read().expect("lock");
        let show = |usd: f64| live.share.map_or_else(|| t.money(usd, &s), |p| t.percent(usd * p));
        if let Some(spent) = live.spent.filter(|v| *v > 0.0) {
            parts.push(live.cap.map_or_else(|| show(spent), |c| format!("{} / {}", show(spent), show(c))));
        }
        parts.push(t.t("cli.stopHint"));
        format!("{} {}", cyan(SPIN[frame % SPIN.len()].to_string()), dim(parts.join(" · ")))
    }
}

/// How the cost of the work under way is shown.
#[derive(Default, Clone)]
pub struct Cost {
    pub task: Option<String>,
    pub share: Option<f64>,
    pub cap: Option<f64>,
}

pub struct Cli {
    pub state: Arc<AppState>,
    pub screen: Arc<Screen>,
    /// The folder the command works in (`--project`, else the current one).
    pub folder: PathBuf,
    /// A command or a question typed in the menu of a task: it is done next.
    pub next: Option<String>,
    project: Option<Project>,
}

/// Where the window keeps its data: the terminal uses the same folder.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("BAGUETTE_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(d.into());
    }
    const ID: &str = "dev.baguette.desktop";
    let var = |v: &str| std::env::var_os(v).filter(|d| !d.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").map(|d| d.join(ID))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|d| d.join("Library/Application Support").join(ID))
    } else {
        var("XDG_DATA_HOME").filter(|d| d.is_absolute()).or_else(|| var("HOME").map(|h| h.join(".local/share"))).map(|d| d.join(ID))
    }
}

impl Cli {
    pub fn new(state: Arc<AppState>, screen: Arc<Screen>, folder: PathBuf) -> Cli {
        let cli = Cli { state, screen, folder, next: None, project: None };
        cli.reload();
        cli
    }

    /// Takes the saved settings into account (language, currency...).
    pub fn reload(&self) {
        let s = self.settings();
        if self.text().lang != s.language {
            *self.screen.text.write().expect("lock") = Arc::new(Text::new(&s.language));
        }
        *self.screen.settings.write().expect("lock") = s;
    }

    pub fn settings(&self) -> Settings {
        self.state.settings().unwrap_or_default()
    }

    pub fn text(&self) -> Arc<Text> {
        self.screen.text()
    }

    pub fn t(&self, key: &str) -> String {
        self.text().t(key)
    }

    pub fn tv(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.text().tv(key, vars)
    }

    /// "Total: " or, in French, "Total : ".
    pub fn label(&self, key: &str) -> String {
        let t = self.text();
        format!("{}{}: ", t.t(key), if t.lang == "fr" { "\u{a0}" } else { "" })
    }

    pub fn ui(&self) -> &Ui {
        &self.screen.ui
    }

    pub fn say(&self, s: impl AsRef<str>) {
        self.ui().line(s);
    }

    pub fn title(&self, s: impl AsRef<str>) {
        self.ui().line(format!("\n{}", bold(s.as_ref())));
    }

    pub fn hint(&self, s: impl AsRef<str>) {
        self.ui().line(dim(s.as_ref()));
    }

    pub fn ok(&self, s: impl AsRef<str>) {
        self.ui().line(green(format!("✓ {}", s.as_ref())));
    }

    pub fn warn(&self, s: impl AsRef<str>) {
        self.ui().line(yellow(format!("! {}", s.as_ref())));
    }

    pub fn expert(&self) -> bool {
        self.settings().ui_mode == UiMode::Expert
    }

    pub fn subscription(&self) -> bool {
        self.settings().connection_mode == ConnectionMode::Subscription
    }

    pub fn money(&self, usd: f64) -> String {
        self.text().money(usd, &self.settings())
    }

    /// With `--json`, prints the result and says that there is nothing else to show.
    pub fn json(&self, v: &impl Serialize) -> bool {
        if self.ui().quiet {
            self.ui().json(&serde_json::to_value(v).unwrap_or_default());
        }
        self.ui().quiet
    }

    /// What went wrong, in the person's language.
    pub fn explain(&self, e: &ErrorPayload) -> String {
        let t = self.text();
        // Precise reasons the window also explains where they happen.
        let key = match e.message.trim_start_matches("invalid input: ") {
            "api_key_format" => "onboarding.keyInvalid".to_string(),
            "night_running" => "night.runningTitle".to_string(),
            _ => format!("errors.{}", e.code),
        };
        let mut s = t.find(&key).map_or_else(|| t.t("errors.unknown"), str::to_string);
        if key == format!("errors.{}", e.code) && !matches!(e.code.as_str(), "not_signed_in" | "no_api_key" | "claude_not_found" | "daily_limit" | "budget") {
            s.push_str(&format!("\n{}", dim(format!("  ({})", e.message))));
        }
        let help = match e.code.as_str() {
            "not_signed_in" | "no_api_key" | "subscription_disabled" => Some("baguette connect"),
            "claude_not_found" => Some("baguette health"),
            "daily_limit" => Some("baguette waiting"),
            _ => None,
        };
        if let Some(h) = help {
            s.push_str(&format!("\n{}", dim(format!("  → {h}"))));
        }
        s
    }

    /// The project of this folder (added to the list on first use).
    pub fn project(&mut self) -> Res<Project> {
        if let Some(p) = &self.project {
            return Ok(p.clone());
        }
        if not_a_project(&self.folder) {
            return Err(Stop::Said(self.t("cli.badFolder")));
        }
        let p = baguette_app::open_project(&self.state, self.folder.display().to_string())?.project;
        self.project = Some(p.clone());
        Ok(p)
    }

    pub fn change_project(&mut self, folder: PathBuf) -> Res<Project> {
        let before = (self.project.take(), std::mem::replace(&mut self.folder, folder));
        self.project().inspect_err(|_| (self.project, self.folder) = before)
    }

    /// Runs something that takes time: what is going on at the bottom of the screen, Ctrl-C to
    /// stop it (twice to leave), Enter when a deferred request should not wait.
    pub async fn work<T>(&self, label: &str, cancel: &str, cost: Cost, f: impl Future<Output = CmdResult<T>>) -> Res<T> {
        *self.screen.live.lock().expect("lock") =
            Live { running: true, label: label.to_string(), since: Some(Instant::now()), task: cost.task, share: cost.share, cap: cost.cap, ..Live::default() };
        let r = self.watch_over(cancel, f).await;
        *self.screen.live.lock().expect("lock") = Live::default();
        self.ui().status(None);
        r
    }

    async fn watch_over<T>(&self, cancel: &str, f: impl Future<Output = CmdResult<T>>) -> Res<T> {
        let mut f = std::pin::pin!(f);
        let mut stops = self.ui().stops();
        let start = *stops.borrow_and_update();
        let mut tick = tokio::time::interval(Duration::from_millis(120));
        let mut frame = 0;
        loop {
            let hurry = self.screen.live.lock().expect("lock").hurry.clone();
            tokio::select! {
                r = &mut f => return r.map_err(Stop::from),
                _ = tick.tick() => {
                    frame += 1;
                    self.ui().status(Some(&self.screen.status_line(frame)));
                }
                _ = stops.changed() => {
                    let asked = *stops.borrow_and_update() - start;
                    // What cannot be stopped halfway (an installation) is left as it is.
                    if asked >= 2 || !baguette_app::task_cancel(&self.state, cancel.to_string())? {
                        return Err(Stop::Quit);
                    }
                    self.hint(self.t("cli.stopping"));
                }
                _ = self.ui().enter(), if hurry.is_some() && self.ui().interactive => {
                    if let Some(key) = hurry {
                        self.screen.live.lock().expect("lock").hurry = None;
                        baguette_app::batch_hurry(&self.state, key)?;
                    }
                }
            }
        }
    }

    /// A choice by number. `free`: a text is an answer too.
    pub async fn choose(&self, options: &[String], free: bool) -> Res<Choice> {
        for (i, o) in options.iter().enumerate() {
            self.say(format!("  {}  {o}", cyan(format!("{:>2}", i + 1))));
        }
        loop {
            let Some(a) = self.ui().prompt(&format!("{} ", cyan("›"))).await else { return Err(Stop::Quit) };
            match a.parse::<usize>() {
                _ if a.is_empty() => return Ok(Choice::Nothing),
                Ok(0) => return Ok(Choice::Nothing),
                Ok(n) if n <= options.len() => return Ok(Choice::Number(n - 1)),
                _ if free => return Ok(Choice::Text(a)),
                _ => self.hint(self.t("cli.typeNumber")),
            }
        }
    }

    /// Yes or no; no by default. Without a person there: yes only with `--yes`.
    pub async fn confirm(&self, question: &str, args: &Args) -> Res<bool> {
        if args.has("yes") {
            return Ok(true);
        }
        if !self.ui().interactive {
            return Err(Stop::Said(format!("{question}\n{}", self.tv("cli.needsYes", &[("option", "--yes")]))));
        }
        self.warn(question);
        Ok(matches!(self.choose(&[self.t("task.yes"), self.t("task.no")], false).await?, Choice::Number(0)))
    }

    /// Opens a page or a file with the program of the system. Pages: https only.
    pub fn open(&self, what: &str) {
        self.say(format!("  {}", cyan(what)));
        if self.ui().interactive {
            open_outside(what);
        }
    }

    /// The text of a file edited in the person's editor.
    pub async fn edit(&self, text: &str) -> Res<String> {
        let dir = std::env::temp_dir().join(format!("baguette-{}", std::process::id()));
        let failed = |e: std::io::Error| Stop::Said(e.to_string());
        std::fs::create_dir_all(&dir).map_err(failed)?;
        let file = dir.join("baguette.txt");
        std::fs::write(&file, text).map_err(failed)?;
        let editor = ["VISUAL", "EDITOR"].iter().find_map(|v| std::env::var(v).ok().filter(|e| !e.trim().is_empty())).unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "nano" }.into());
        self.hint(self.t("cli.editing"));
        let mut words = crate::args::split(&editor).into_iter();
        let program = words.next().unwrap_or_default();
        let status = tokio::process::Command::new(&program).args(words).arg(&file).status().await;
        let out = std::fs::read_to_string(&file);
        let _ = std::fs::remove_dir_all(&dir);
        match status {
            Ok(s) if s.success() => out.map_err(failed),
            Ok(_) => Ok(text.to_string()),
            Err(e) => Err(Stop::Said(format!("{program}: {e}"))),
        }
    }
}

pub enum Choice {
    Number(usize),
    Text(String),
    Nothing,
}

/// The home folder and whole disks are not projects: reading all of them would take forever, and
/// Claude Code would have them all in hand.
pub fn not_a_project(dir: &Path) -> bool {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let same = |a: &Path, b: &Path| a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y);
    dir.parent().is_none() || home.is_some_and(|h| same(&h, dir))
}

pub fn open_outside(what: &str) {
    if what.contains("://") && !what.starts_with("https://") {
        return;
    }
    let mut c;
    if cfg!(windows) {
        // Not `cmd /c start`: it would read `&` in an address as another command.
        c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
    } else {
        c = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
    }
    let _ = c.arg(what).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// Shows a file in its folder.
pub fn reveal(path: &Path) -> std::io::Result<()> {
    let mut c;
    if cfg!(windows) {
        c = std::process::Command::new("explorer");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::raw_arg(&mut c, format!("/select,\"{}\"", path.display()));
    } else if cfg!(target_os = "macos") {
        c = std::process::Command::new("open");
        c.arg("-R").arg(path);
    } else {
        c = std::process::Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
    }
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map(|_| ())
}

/// One entry of a list, by its number there or by the start of its identifier.
pub fn pick<'a, T>(list: &'a [T], name: &str, id: impl Fn(&T) -> &str) -> Option<&'a T> {
    if name.len() <= 3 {
        if let Ok(n) = name.parse::<usize>() {
            return n.checked_sub(1).and_then(|i| list.get(i));
        }
    }
    let mut found = list.iter().filter(|x| name.len() >= 4 && id(x).starts_with(name));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// ✓ or ✗ in front of a line.
pub fn mark(ok: bool) -> String {
    if ok { green("✓") } else { red("✗") }
}

pub use term::{bold as strong, cyan as blue, dim as faint, red as bad, yellow as caution};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_by_number_or_by_identifier() {
        let l = ["abcd1111", "abcd2222", "12345678"];
        let get = |n: &str| pick(&l, n, |x| x).copied();
        assert_eq!(get("2"), Some("abcd2222"));
        assert_eq!((get("0"), get("4")), (None, None));
        assert_eq!(get("abcd2"), Some("abcd2222"));
        assert_eq!(get("abcd"), None, "two of them: none is picked");
        assert_eq!(get("1234"), Some("12345678"));
        assert_eq!(get("ab"), None);
    }

    #[test]
    fn a_whole_disk_is_not_a_project() {
        assert!(not_a_project(Path::new(if cfg!(windows) { "C:\\" } else { "/" })));
        assert!(!not_a_project(&std::env::temp_dir().join("x")));
    }
}
