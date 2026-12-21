//! Baguette in the terminal: everything the window does, by conversation (`baguette`) or one
//! command at a time (`baguette run "…"`). The engine, the data and the words are the window's.

mod account;
mod app;
mod args;
mod flow;
mod manage;
mod page;
mod term;
mod text;
mod update;

use app::{blue, caution, faint, strong, Choice, Cli, Res, Screen, Stop};
use args::Args;
use baguette_app::AppState;
use baguette_core::engine::task::{TaskKind, TaskRecord, TaskStatus};
use baguette_core::engine::verify::Verdict;
use baguette_core::secrets::{KeyringStore, SecretStore};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use term::Ui;

/// Every command and how it is written. Its description: `cli.help.<name>`.
const COMMANDS: &[(&str, &str)] = &[
    ("run", "run <text | -> [--yes] [--quote] [--night] [--not-urgent] [--later window|tomorrow] [--model M] [--effort E] [--turns N]"),
    ("ask", "ask <text | -> [--not-urgent] [--later window|tomorrow]"),
    ("task", "task [<n | id | last>] [show | run | retry | resume | verify | continue <text> | full | undo | night | engine --model M --effort E --turns N | prompt [edit | --file F] | approve <n> | tick <n> yes|no | shots | share [--out F.gif] [--no-logo] | price] [--answer A]… [--yes]"),
    ("history", "history [--all]"),
    ("project", "project [list | new [name] [--in FOLDER] | open <n | folder> | hide <n> | stop <n> | delete <n> [--files] [--yes] | memory | forget <n> | past [--all]]"),
    ("conversations", "conversations [list [alone|baguette] [words] [--all] | search <words> | show <n> [--all] | plans <n> | files <n> | file <n> <f> | reveal <n> <f> | rename <n> [name] | pin|unpin|hide|unhide <n> | continue|restart <n> <text> | thread [--all] | keep <days>]"),
    ("timeline", "timeline [restore <n>]"),
    ("waiting", "waiting [send <n> | edit <n> <text> | remove <n> | anyway | watch]"),
    ("night", "night [add <task> | remove|up|down <n> | start [--budget B] [--stop-at 07:00] [--no-retry] | report]"),
    ("skills", "skills [install <n | all> | find <name | github link> | get <n> [--everywhere] | installed | remove <n> | updates | update <n | all> | scan <folder> | add <folder> [--everywhere]]"),
    ("connectors", "connectors [list [--last] | add <name> <https address> [--everywhere | --account] | sign-in <n> | remove <n> [--yes]]"),
    ("data", "data [log | backup | mirror <folder | off> | export <file> | import <file> [--yes]] [--all]"),
    ("client", "client [edit | set <field> <value> | statement [2026-12] [--csv F] [--pdf F] | time <task> <minutes>]"),
    ("settings", "settings [<name> [<value>]]"),
    ("connect", "connect [subscription | key | login | remove-key]"),
    ("health", "health [fix <n>]"),
    ("status", "status"),
    ("spending", "spending"),
    ("licence", "licence"),
    ("update", "update [install]"),
    ("feedback", "feedback"),
    ("call", "call <command> ['{\"json\": …}']"),
    ("help", "help [command]"),
    ("quit", "quit"),
];

impl Cli {
    fn help(&self, about: Option<&str>) {
        if let Some((name, usage)) = about.and_then(|n| COMMANDS.iter().find(|(c, _)| *c == n)) {
            self.title(self.t(&format!("cli.help.{name}")));
            self.say(format!("  baguette {usage}"));
            return;
        }
        self.title(format!("{} {}", baguette_core::product::PRODUCT_NAME, baguette_app::VERSION));
        self.hint(self.t("app.tagline"));
        self.ui().gap();
        for (name, _) in COMMANDS {
            self.say(format!("  {} {}", blue(format!("{name:<14}")), self.t(&format!("cli.help.{name}"))));
        }
        self.ui().gap();
        self.say(self.t("cli.helpMore"));
        self.hint(format!("  baguette help task\n  --project <folder>   {}\n  --json   {}", self.t("cli.optionProject"), self.t("cli.optionJson")));
    }

    /// One command, the same typed after `baguette` or after `/` in conversation mode.
    async fn dispatch(&mut self, a: &Args) -> Res<Option<TaskRecord>> {
        let name = a.word(0).unwrap_or_default();
        if a.has("help") {
            self.help(Some(name));
            return Ok(None);
        }
        match name {
            "run" => {
                let r = self.request(a, 1, "run")?;
                let run = Box::pin(self.run(r.clone(), a)).await;
                return self.or_hold(run, r, false).await;
            }
            "ask" => {
                let r = self.request(a, 1, "ask")?;
                let run = Box::pin(self.ask(r.clone(), a)).await;
                return self.or_hold(run, r, true).await;
            }
            "task" => return Box::pin(self.task(a)).await,
            "conversations" => return Box::pin(self.conversations(a)).await,
            "history" => self.history(a)?,
            "project" => Box::pin(self.projects(a)).await?,
            "timeline" => Box::pin(self.timeline(a)).await?,
            "waiting" => Box::pin(self.waiting(a)).await?,
            "night" => Box::pin(self.night(a)).await?,
            "skills" => Box::pin(self.skills(a)).await?,
            "connectors" => Box::pin(self.connectors(a)).await?,
            "data" => Box::pin(self.data(a)).await?,
            "client" => Box::pin(self.client(a)).await?,
            "settings" => Box::pin(self.change_settings(a)).await?,
            "connect" => Box::pin(self.connect(a)).await?,
            "health" => Box::pin(self.health(a)).await?,
            "status" => Box::pin(self.status()).await?,
            "spending" => self.spending()?,
            "update" => Box::pin(self.update(a)).await?,
            "feedback" => self.feedback().await?,
            "licence" => self.licence()?,
            "help" => self.help(a.word(1)),
            "quit" | "exit" => return Err(Stop::Quit),
            // For programs: any function of the engine by its name, as the window calls it.
            "call" => {
                let Some(command) = a.word(1) else {
                    baguette_app::COMMANDS.iter().for_each(|c| println!("{c}"));
                    return Ok(None);
                };
                let data = match a.rest(2) {
                    s if s.is_empty() => serde_json::json!({}),
                    s => serde_json::from_str(&s).map_err(|e| Stop::Said(e.to_string()))?,
                };
                let r = baguette_app::call(&self.state, command, data).await?;
                self.ui().json(&r);
            }
            other => return Err(Stop::Said(self.tv("cli.unknown", &[("value", other)]))),
        }
        Ok(None)
    }

    /// Today's share is used up: the request can wait instead of being lost.
    async fn or_hold(&mut self, r: Res<Option<TaskRecord>>, text: String, question: bool) -> Res<Option<TaskRecord>> {
        match r {
            Err(Stop::Failed(e)) if e.code == "daily_limit" && self.ui().interactive => {
                self.warn(self.explain(&e));
                self.say(self.t("waiting.hold"));
                let choice = self.choose(&[self.t("waiting.fiveHour"), self.t("waiting.nextDay"), self.t("cli.notNow")], false).await?;
                if let Choice::Number(n @ (0 | 1)) = choice {
                    let p = self.project()?.id;
                    self.hold(&p, text, question, flow::later(if n == 0 { "window" } else { "tomorrow" })?)?;
                }
                Ok(None)
            }
            r => r,
        }
    }

    /// Says what stopped a command, and the number the program ends with.
    fn stopped(&self, e: Stop) -> u8 {
        match e {
            Stop::Quit => 130,
            Stop::Failed(e) => {
                if self.ui().quiet {
                    self.ui().json(&serde_json::json!({ "error": e }));
                } else {
                    self.ui().error(&app::bad(self.explain(&e)));
                }
                1
            }
            Stop::Said(why) => {
                if self.ui().quiet {
                    self.ui().json(&serde_json::json!({ "error": { "code": "refused", "message": why } }));
                } else {
                    self.ui().error(&caution(why));
                }
                1
            }
            Stop::Usage(command) => {
                let usage = COMMANDS.iter().find(|(c, _)| *c == command).map_or(command, |(_, u)| u);
                self.ui().error(&format!("{}\n  baguette {usage}", self.t("cli.usage")));
                2
            }
        }
    }

    /// `baguette` alone: what is typed is a request, `?` asks a question, `/` gives a command.
    async fn converse(&mut self) -> Res {
        if !self.settings().onboarded {
            Box::pin(self.welcome()).await?;
        }
        self.title(format!("{} {}", baguette_core::product::PRODUCT_NAME, baguette_app::VERSION));
        self.hint(format!("{} {}", self.t("app.tagline"), self.connection_name()));
        self.choose_folder().await?;
        if let Err(e) = Box::pin(self.skills_banner()).await {
            self.stopped(e);
        }
        self.hint(self.t("cli.intro"));

        // As while the window is open: the requests whose time has come go out.
        let state = self.state.clone();
        let waiting = tokio::spawn(async move {
            loop {
                baguette_app::waiting_tick(&state).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        // A private data folder is a test: nothing goes out then.
        if std::env::var_os("BAGUETTE_DATA_DIR").is_none() {
            let screen = self.screen.clone();
            tokio::spawn(async move {
                if let Ok(Some(version)) = update::newer().await {
                    let t = screen.text();
                    let line = t.tv("update.available", &[("product", baguette_core::product::PRODUCT_NAME), ("version", &version)]);
                    screen.ui.line(blue(format!("● {line}  → /update")));
                }
            });
        }
        let r = self.listen().await;
        waiting.abort();
        r
    }

    /// The folder Baguette works in is never a surprise.
    async fn choose_folder(&mut self) -> Res {
        loop {
            let known = baguette_app::list_projects(&self.state)?;
            let here = std::path::absolute(&self.folder).unwrap_or_default();
            if known.iter().any(|p| same_folder(&p.path, &here)) {
                let p = self.project()?;
                self.say(format!("\n{} {}", strong(&p.name), faint(&p.path)));
                return Ok(());
            }
            self.title(self.t("project.pickTitle"));
            let possible = !app::not_a_project(&here);
            let mut options: Vec<String> = if possible { vec![format!("{} {}", self.t("cli.thisFolder"), faint(here.display().to_string()))] } else { vec![] };
            let recent: Vec<_> = known.iter().take(8).collect();
            options.extend(recent.iter().map(|p| format!("{} {}", p.name, faint(&p.path))));
            // Last: a new empty project, made in Documents/Baguette.
            let new = options.len();
            options.push(format!("+ {}", self.t("nav.newProject")));
            self.hint(self.t("cli.typeFolder"));
            let folder = match self.choose(&options, true).await? {
                Choice::Number(n) if n == new => {
                    let made = baguette_app::new_project(&self.state, self.t("project.newName"), None)?;
                    self.hint(self.t("project.newDone"));
                    PathBuf::from(made.project.path)
                }
                Choice::Number(0) if possible => here,
                Choice::Number(n) => PathBuf::from(&recent[n - usize::from(possible)].path),
                Choice::Text(f) => std::path::absolute(manage::expand(f.trim_matches('"'))).unwrap_or_default(),
                Choice::Nothing => continue,
            };
            match self.change_project(folder) {
                Ok(_) => {}
                Err(Stop::Quit) => return Err(Stop::Quit),
                Err(e) => {
                    self.stopped(e);
                }
            }
        }
    }

    async fn listen(&mut self) -> Res {
        loop {
            self.ui().gap();
            let line = match self.next.take() {
                Some(l) => l,
                None => match self.ui().prompt_text(&format!("{} {} ", self.t("cli.prompt"), blue("›"))).await {
                    Some(l) => l,
                    None => return Ok(()),
                },
            };
            if line.is_empty() {
                continue;
            }
            let parsed = match line.split_at(1) {
                // Only the first word of a command is split off by `/`; the text after it is kept.
                ("/", rest) => Args::parse(args::split(rest)),
                ("?", question) => Args::parse(["ask".to_string(), "--".to_string(), question.trim().to_string()]),
                _ => Args::parse(["run".to_string(), "--".to_string(), line.clone()]),
            };
            let r = match parsed {
                Ok(a) if a.words.is_empty() => Ok(None),
                Ok(a) => self.dispatch(&a).await,
                Err(option) => Err(Stop::Said(self.tv("cli.unknown", &[("value", &option)]))),
            };
            if let Err(e) = r {
                // Leaving a menu with Ctrl-C comes back here; `/quit` and a closed window leave.
                let leaves = matches!(e, Stop::Quit) && (line.starts_with("/quit") || line.starts_with("/exit") || *self.ui().stops().borrow() >= term::LEAVE);
                if leaves {
                    return Ok(());
                }
                self.stopped(e);
            }
            self.reload();
        }
    }
}

fn same_folder(a: &str, b: &std::path::Path) -> bool {
    let a = std::path::Path::new(a);
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// 0: done. 130: stopped. 3: something is left to do (questions, a check that did not pass).
fn outcome(t: &TaskRecord) -> u8 {
    match t.status {
        TaskStatus::Planned => 0,
        TaskStatus::Stopped => 130,
        TaskStatus::Done if t.kind == TaskKind::Question => 0,
        TaskStatus::Done if t.report.as_ref().is_none_or(|r| r.verdict != Verdict::Failure) => 0,
        _ => 3,
    }
}

async fn program() -> u8 {
    update::clean();
    let parsed = Args::parse(std::env::args().skip(1));
    let quiet = parsed.as_ref().is_ok_and(|a| a.has("json"));
    let screen = Arc::new(Screen::new(Ui::new(quiet), &text::system_language()));
    let a = match parsed {
        Ok(a) => a,
        Err(option) => {
            screen.ui.error(&screen.text().tv("cli.unknown", &[("value", &option)]));
            return 2;
        }
    };
    if a.has("version") {
        println!("{} {}", baguette_core::product::PRODUCT_SLUG, baguette_app::VERSION);
        return 0;
    }
    let events = screen.clone();
    let opened = app::data_dir().ok_or_else(|| "HOME".to_string()).and_then(|dir| {
        let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::default());
        AppState::open(&dir, secrets, Arc::new(move |name, v| events.event(name, v)), Arc::new(app::reveal)).map_err(|e| format!("{}: {e}", dir.display()))
    });
    let state = match opened {
        Ok(s) => Arc::new(s),
        Err(why) => {
            screen.ui.error(&why);
            return 1;
        }
    };
    let folder = a.value("project").map_or_else(|| std::env::current_dir().unwrap_or_default(), |p| std::path::absolute(manage::expand(p)).unwrap_or_default());
    let mut cli = Cli::new(state, screen, folder);
    // The very first time, the language of the computer.
    if cli.state.first_start() {
        let s = baguette_core::settings::Settings { language: text::system_language(), ..cli.settings() };
        let _ = baguette_app::save_settings(&cli.state, s);
        cli.reload();
    }
    if !a.has("json") {
        cli.whats_new();
    }
    // The data was put back from a copy, or an import is now in use: said once, whatever the command.
    if a.word(0) != Some("data") && !a.has("json") {
        if let Ok(d) = baguette_app::data_safety(&cli.state) {
            if let Some(day) = &d.opened.restored_from {
                cli.warn(cli.tv("data.restored", &[("day", day)]));
            }
            if d.opened.imported {
                cli.ok(cli.t("data.imported"));
            }
        }
    }
    let r = if a.words.is_empty() && !a.has("help") {
        if !cli.ui().interactive {
            cli.help(None);
            return 2;
        }
        cli.converse().await.map(|_| None)
    } else if a.words.is_empty() {
        cli.help(None);
        Ok(None)
    } else {
        cli.dispatch(&a).await
    };
    cli.ui().status(None);
    match r {
        Ok(t) => {
            if let Some(t) = &t {
                cli.json(t);
            }
            t.as_ref().map_or(0, outcome)
        }
        Err(e) => cli.stopped(e),
    }
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    baguette_core::claude::locate::adopt_login_shell_path();
    // On a thread of its own: the first one is too small on Windows for this much work.
    let work = || {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(8 << 20).build().expect("runtime");
        let code = rt.block_on(program());
        // The thread that reads the keyboard may still be waiting for a line.
        rt.shutdown_timeout(Duration::from_secs(2));
        code
    };
    let code = std::thread::Builder::new().stack_size(16 << 20).spawn(work).expect("thread").join().unwrap_or(1);
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Access to absolutely every feature": a function added to the engine must be used here.
    #[test]
    fn every_feature_of_the_window_is_here() {
        // Not shown by the window either: the licence server is not used during early access.
        // They are still there with `baguette call`.
        let only_call = ["licence_install", "licence_refresh_request", "licence_trial_refused", "licence_forget", "flags_apply"];
        assert!(baguette_core::product::EARLY_ACCESS, "paid plans are open: the licence commands are needed in the terminal");
        let source = [include_str!("account.rs"), include_str!("app.rs"), include_str!("flow.rs"), include_str!("manage.rs")].join("\n");
        let missing: Vec<_> = baguette_app::COMMANDS.iter().filter(|c| !only_call.contains(c) && !source.contains(&format!("baguette_app::{c}("))).collect();
        assert!(missing.is_empty(), "not in the terminal version: {missing:?}");
    }

    #[test]
    fn every_command_is_explained() {
        let en = text::Text::new("en");
        for (name, usage) in COMMANDS {
            assert!(en.find(&format!("cli.help.{name}")).is_some(), "{name}");
            assert!(usage.starts_with(name));
            // Every option written in the help exists.
            for option in usage.split(|c: char| !(c.is_ascii_lowercase() || c == '-')).filter(|w| w.starts_with("--")) {
                assert!(Args::parse([option.to_string(), "x".to_string()]).is_ok(), "{option}");
            }
        }
    }

    /// Every sentence asked for in the code exists.
    #[test]
    fn no_sentence_is_missing() {
        let en = text::Text::new("en");
        let source = [include_str!("account.rs"), include_str!("app.rs"), include_str!("flow.rs"), include_str!("main.rs"), include_str!("manage.rs"), include_str!("update.rs")].join("\n");
        let mut seen = 0;
        for (start, _) in source.match_indices(".t(\"").map(|(i, s)| (i + s.len(), s)).chain(source.match_indices(".tv(\"").map(|(i, s)| (i + s.len(), s))) {
            let key = source[start..].split('"').next().unwrap_or_default();
            if key.contains('.') {
                seen += 1;
                assert!(en.find(key).is_some(), "{key}");
            }
        }
        assert!(seen > 200, "{seen}");
    }
}
