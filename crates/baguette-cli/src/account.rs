//! Settings, connection to Claude, health, the client of a project, licence.

use crate::app::{blue, caution, faint, mark, reveal, strong, Choice, Cli, Cost, Res, Stop};
use crate::args::Args;
use crate::manage::expand;
use crate::page::{self, escape};
use crate::text::{self, minutes, LANGUAGES};
use baguette_app::AppStatus;
use baguette_core::claude::ConnectionMode;
use baguette_core::doctor::{Fix, Item, State};
use baguette_core::engine::freelance::{Profile, Statement};
use baguette_core::settings::Settings;
use baguette_core::setup::Tool;
use serde_json::{json, Value};

/// What a setting accepts.
enum Kind {
    Switch,
    /// (value, translation key of its name; empty = shown as it is).
    OneOf(&'static [(&'static str, &'static str)]),
    Language,
    /// An amount in the person's currency, or "off".
    Cap,
    /// Percent of the weekly limit per day, or "off".
    Share,
}

/// One setting: its name here, where it is kept, its name and explanation in the window.
struct Setting {
    name: &'static str,
    at: &'static str,
    label: &'static str,
    help: &'static str,
    kind: Kind,
}

const fn set(name: &'static str, at: &'static str, label: &'static str, help: &'static str, kind: Kind) -> Setting {
    Setting { name, at, label, help, kind }
}

const SETTINGS: &[Setting] = &[
    set("language", "/language", "settings.language", "settings.help.language", Kind::Language),
    set("currency", "/currency", "settings.currency", "settings.help.currency", Kind::OneOf(&[("eur", ""), ("usd", "")])),
    set("mode", "/ui_mode", "settings.mode", "settings.modeHelp", Kind::OneOf(&[("beginner", "mode.beginner"), ("expert", "mode.expert")])),
    set("theme", "/theme", "settings.theme", "settings.help.theme", Kind::OneOf(&[("auto", "settings.themeAuto"), ("light", "settings.themeLight"), ("black", "settings.themeBlack")])),
    set("notify", "/notify", "settings.notify", "settings.notifyHelp", Kind::Switch),
    set("skills", "/skill_suggest", "skills.suggest.mode", "skills.suggest.settingHelp", Kind::OneOf(&[("off", "skills.suggest.off"), ("suggest", "skills.suggest.suggest"), ("auto", "skills.suggest.auto")])),
    set("skill-policy", "/skill_policy", "skills.policy", "skills.policyHelp", Kind::OneOf(&[("strict", "skills.policyStrict"), ("standard", "skills.policyStandard"), ("open", "skills.policyOpen")])),
    set("autonomy", "/autonomy", "settings.autonomy", "settings.help.autonomy", Kind::OneOf(&[("careful", "settings.careful"), ("balanced", "settings.balanced"), ("autopilot", "settings.autopilot")])),
    set("per-task", "/caps/per_task_usd", "settings.perTask", "settings.help.perTask", Kind::Cap),
    set("per-day", "/caps/per_day_usd", "settings.perDay", "settings.help.perDay", Kind::Cap),
    set("per-month", "/caps/per_month_usd", "settings.perMonth", "settings.help.perMonth", Kind::Cap),
    set("spend-alert", "/spend_alert_usd", "settings.spendAlert", "settings.spendAlertHelp", Kind::Cap),
    set("daily-share", "/daily_week_pct", "settings.dailyShareLabel", "settings.dailyShareHelp", Kind::Share),
    set("finish-cheaper", "/cheaper_near_cap", "settings.cheaperNearCap", "settings.cheaperNearCapHelp", Kind::Switch),
    set("resume-after-limit", "/resume_after_limit", "settings.resumeAfterLimit", "settings.resumeAfterLimitHelp", Kind::Switch),
    set("not-urgent", "/batch", "batch.setting", "batch.settingMore", Kind::Switch),
    set("screenshots", "/screenshots", "settings.screenshots", "settings.screenshotsHelp", Kind::Switch),
    set("auto-retry", "/auto_retry", "settings.autoRetry", "settings.autoRetryHelp", Kind::Switch),
    set("express", "/express", "settings.express", "settings.expressHelp", Kind::Switch),
    set("lean", "/lean", "settings.lean", "settings.leanHelp", Kind::Switch),
    set("connectors", "/connectors_when_needed", "settings.connectors", "settings.connectorsHelp", Kind::Switch),
    set("skills-needed", "/skills_when_needed", "settings.skillsNeeded", "settings.skillsNeededHelp", Kind::Switch),
    set("fallback", "/fallback_model", "settings.fallback", "settings.fallbackHelp", Kind::Switch),
    set("allow-push", "/irreversible/allow_git_push", "settings.allowGitPush", "settings.help.allowGitPush", Kind::Switch),
    set("allow-deploy", "/irreversible/allow_deploy", "settings.allowDeploy", "settings.help.allowDeploy", Kind::Switch),
    set("allow-publish", "/irreversible/allow_publish", "settings.allowPublish", "settings.help.allowPublish", Kind::Switch),
    set("allow-delete", "/irreversible/allow_destructive_delete", "settings.allowDelete", "settings.help.allowDelete", Kind::Switch),
    set("connection", "/connection_mode", "settings.connection", "settings.help.connection", Kind::OneOf(&[("subscription", "onboarding.subscription"), ("api_key", "onboarding.apiKey")])),
    set("plan", "/plan", "settings.plan", "settings.help.plan", Kind::OneOf(&[("pro", ""), ("max5x", ""), ("max20x", ""), ("ultra", ""), ("team", "")])),
];

fn switch(v: &str) -> Option<bool> {
    match v {
        "on" | "yes" | "true" | "1" => Some(true),
        "off" | "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

impl Cli {
    // ---------- settings ----------

    /// Title of a setting: in Expert mode, its technical name when it has one.
    fn setting_name(&self, s: &Setting) -> String {
        let pro = format!("pro.{}", s.label);
        self.t(if self.expert() && self.text().find(&pro).is_some() { &pro } else { s.label })
    }

    /// What a setting accepts, written for the person.
    fn accepted(&self, s: &Setting) -> String {
        match s.kind {
            Kind::Switch => "on, off".into(),
            Kind::OneOf(l) => l.iter().map(|(v, _)| *v).collect::<Vec<_>>().join(", "),
            Kind::Language => LANGUAGES.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(", "),
            Kind::Cap => "2.50, off".into(),
            Kind::Share => "1 – 100, off".into(),
        }
    }

    fn shown(&self, s: &Setting, all: &Value) -> String {
        let v = all.pointer(s.at).unwrap_or(&Value::Null);
        match (&s.kind, v) {
            (Kind::Switch, v) => {
                let on = v.as_bool().unwrap_or(false);
                format!("{} {}", mark(on), if on { "on" } else { "off" })
            }
            (Kind::OneOf(l), Value::String(v)) => match l.iter().find(|(x, _)| x == v) {
                Some((_, key)) if !key.is_empty() => format!("{v} {}", faint(format!("({})", self.t(key)))),
                _ => v.clone(),
            },
            (Kind::Cap, Value::Number(n)) => self.money(n.as_f64().unwrap_or(0.0)),
            (Kind::Share, Value::Number(n)) => self.text().percent(n.as_f64().unwrap_or(0.0)),
            (Kind::Cap, _) => format!("off {}", faint(format!("({})", self.t("settings.noCap")))),
            (_, Value::String(v)) => v.clone(),
            _ => "off".into(),
        }
    }

    fn typed(&self, s: &Setting, v: &str, now: &Settings) -> Res<Value> {
        let bad = || Stop::Said(self.tv("cli.values", &[("values", &self.accepted(s))]));
        Ok(match &s.kind {
            Kind::Switch => switch(v).ok_or_else(bad)?.into(),
            Kind::OneOf(l) => l.iter().find(|(x, _)| *x == v).ok_or_else(bad)?.0.into(),
            Kind::Language => LANGUAGES.iter().find(|(c, _)| *c == v).ok_or_else(bad)?.0.into(),
            Kind::Cap | Kind::Share if switch(v) == Some(false) && v != "0" => Value::Null,
            // Caps are kept in dollars, typed in the person's currency.
            Kind::Cap => (self.amount_typed(v)? / self.rate(now)).into(),
            Kind::Share => v.trim_end_matches('%').trim().parse::<f64>().ok().filter(|p| (1.0..=100.0).contains(p)).ok_or_else(bad)?.into(),
        })
    }

    pub async fn change_settings(&self, a: &Args) -> Res {
        let now = self.settings();
        let all = serde_json::to_value(&now).unwrap_or_default();
        let Some(which) = a.word(1) else {
            if self.json(&now) {
                return Ok(());
            }
            self.title(self.t("settings.title"));
            for s in SETTINGS {
                self.say(format!("  {} {} {}", blue(format!("{:<14}", s.name)), self.shown(s, &all), faint(format!("· {}", self.setting_name(s)))));
            }
            if self.subscription() {
                self.hint(format!("\n{}", self.t("settings.capsSubscription")));
            }
            self.hint(format!("\n{}", self.t("cli.settingsHint")));
            return Ok(());
        };
        let s = self.found(SETTINGS.iter().find(|s| s.name == which), which)?;
        let mut value = a.rest(2);
        if value.is_empty() {
            if self.ui().quiet {
                self.ui().json(all.pointer(s.at).unwrap_or(&Value::Null));
                return Ok(());
            }
            self.title(self.setting_name(s));
            let help = if s.name == "skills" && all.pointer(s.at) == Some(&"auto".into()) { "skills.suggest.autoHelp" } else { s.help };
            self.say(self.t(help));
            if s.name == "not-urgent" {
                self.hint(self.t("batch.settingHelp"));
                if self.subscription() {
                    self.warn(self.t("batch.needsKey"));
                }
            }
            self.say(format!("\n{} = {}", blue(s.name), self.shown(s, &all)));
            self.hint(self.tv("cli.values", &[("values", &self.accepted(s))]));
            if !self.ui().interactive {
                return Ok(());
            }
            value = self.ui().prompt(&format!("{} ", blue("›"))).await.ok_or(Stop::Quit)?;
            if value.is_empty() {
                return Ok(());
            }
        }
        let value = self.typed(s, &value, &now)?;
        if s.name == "not-urgent" && value == true && self.subscription() {
            return Err(Stop::Said(self.t("batch.needsKey")));
        }
        let mut all = all;
        if let Some(v) = all.pointer_mut(s.at) {
            *v = value;
        }
        let new: Settings = serde_json::from_value(all).map_err(|e| Stop::Said(e.to_string()))?;
        let new = self.save(new)?;
        if !self.json(&new) {
            self.ok(format!("{}{} = {}", self.label("settings.saved"), s.name, self.shown(s, &serde_json::to_value(&new).unwrap_or_default())));
        }
        Ok(())
    }

    fn save(&self, s: Settings) -> Res<Settings> {
        let s = baguette_app::save_settings(&self.state, s)?;
        self.reload();
        Ok(s)
    }

    // ---------- connection ----------

    pub async fn status_now(&self) -> Res<AppStatus> {
        self.work(&self.t("app.loading"), "", Cost::default(), baguette_app::app_status(&self.state)).await
    }

    pub async fn connect(&self, a: &Args) -> Res {
        let mode = |m| {
            let mut s = self.settings();
            s.connection_mode = m;
            self.save(s).map(|_| ())
        };
        let how = match a.word(1) {
            Some(h) => h.to_string(),
            None if self.ui().interactive => {
                self.title(self.t("onboarding.connectTitle"));
                let line = |t: &str, d: &str| format!("{} {}", strong(self.t(t)), faint(self.t(d)));
                match self.choose(&[line("onboarding.subscription", "onboarding.subscriptionDesc"), line("onboarding.apiKey", "onboarding.apiKeyDesc")], false).await? {
                    Choice::Number(0) => "subscription",
                    Choice::Number(_) => "key",
                    _ => return Ok(()),
                }
                .to_string()
            }
            None => return Err(Stop::Usage("connect")),
        };
        match how.as_str() {
            "subscription" => {
                let st = self.status_now().await?;
                if !st.subscription_mode_enabled {
                    return Err(Stop::Said(self.t("onboarding.subscriptionOff")));
                }
                mode(ConnectionMode::Subscription)?;
                if !st.claude.subscription_signed_in {
                    return self.sign_in().await;
                }
                let plan = st.claude.plan.map_or(String::new(), |p| crate::flow::name(p).to_uppercase());
                self.ok(self.tv("onboarding.signedIn", &[("plan", &plan)]));
            }
            "login" => self.sign_in().await?,
            "key" => {
                // Never as an argument: it would stay in the history of the shell.
                let key = if self.ui().interactive {
                    self.hint(self.t("onboarding.keyHelp"));
                    self.hint(format!("{}https://console.anthropic.com/settings/keys", self.label("onboarding.getKey")));
                    self.ui().secret(&format!("{} {} ", self.t("onboarding.keyLabel"), blue("›"))).await.ok_or(Stop::Quit)?
                } else {
                    let mut k = String::new();
                    let _ = std::io::stdin().read_line(&mut k);
                    k.trim().to_string()
                };
                baguette_app::set_api_key(&self.state, key)?;
                mode(ConnectionMode::ApiKey)?;
                self.ok(self.t("onboarding.keySaved"));
            }
            "remove-key" => {
                if self.confirm(&self.t("settings.removeKey"), a).await? {
                    baguette_app::clear_api_key(&self.state)?;
                    self.ok(self.t("health.done"));
                }
            }
            _ => return Err(Stop::Usage("connect")),
        }
        Ok(())
    }

    /// Anthropic's own sign-in page, through Claude Code: nothing of it passes through here.
    async fn sign_in(&self) -> Res {
        let mut done = self.screen.login.subscribe();
        done.borrow_and_update();
        baguette_app::start_login(&self.state).await?;
        self.say(self.t("onboarding.signInWaiting"));
        let mut stops = self.ui().stops();
        stops.borrow_and_update();
        let ok = tokio::select! {
            _ = done.changed() => done.borrow().unwrap_or(false),
            _ = stops.changed() => false,
        };
        if !ok {
            return Err(Stop::Said(self.t("errors.not_signed_in")));
        }
        self.ok(self.t("doctor.signedIn"));
        Ok(())
    }

    /// First start: language, Claude Code, how Claude is paid.
    pub async fn welcome(&self) -> Res {
        let mut s = self.settings();
        self.title(self.t("onboarding.welcomeTitle"));
        self.say(self.t("onboarding.welcomeText"));
        self.title(self.t("onboarding.language"));
        let names: Vec<String> = LANGUAGES.iter().map(|(c, n)| if *c == s.language { format!("{n} {}", blue("⏎")) } else { n.to_string() }).collect();
        if let Choice::Number(n) = self.choose(&names, false).await? {
            s.language = LANGUAGES[n].0.into();
            self.save(s)?;
        }
        let st = self.status_now().await?;
        if !st.claude.found {
            self.warn(self.t("onboarding.claudeMissingAuto"));
            if let Choice::Number(0) = self.choose(&[self.t("setup.autoInstall"), self.t("cli.notNow")], false).await? {
                self.install(Tool::ClaudeCode, false).await?;
            }
        }
        self.connect(&Args::default()).await?;
        let s = Settings { onboarded: true, ..self.settings() };
        self.save(s)?;
        self.ok(self.t("onboarding.doneTitle"));
        Ok(())
    }

    // ---------- health ----------

    async fn install(&self, tool: Tool, update: bool) -> Res {
        let ok = self.work(&self.t("health.installing"), "", Cost::default(), baguette_app::setup_run(&self.state, tool, update)).await?;
        if !ok {
            return Err(Stop::Said(self.t("health.failed")));
        }
        self.ok(self.t("health.done"));
        Ok(())
    }

    pub async fn health(&self, a: &Args) -> Res {
        let items = self.work(&self.t("health.checking"), "", Cost::default(), baguette_app::doctor_run(&self.state)).await?;
        let fixes: Vec<(&Item, &Fix)> = items.iter().flat_map(|i| i.fixes.iter().map(move |f| (i, f))).collect();
        let label = |i: &Item| if i.id == "mcp" { i.name.clone() } else { self.text().find(&format!("health.label.{}", i.id)).unwrap_or(&i.name).to_string() };
        let fix_name = |f: &Fix| self.t(&format!("health.fix.{}", json!(f)["kind"].as_str().unwrap_or_default()));
        let chosen = match a.word(1) {
            Some("fix") => {
                let n = a.word(2).ok_or(Stop::Usage("health"))?;
                Some(*self.found(n.parse::<usize>().ok().and_then(|n| fixes.get(n.checked_sub(1)?)), n)?)
            }
            Some(_) => return Err(Stop::Usage("health")),
            None => {
                if self.json(&items) {
                    return Ok(());
                }
                self.title(self.t("health.title"));
                let mut n = 0;
                for i in &items {
                    let icon = match i.state {
                        State::Ok => mark(true),
                        State::Warn => caution("!"),
                        State::Error => mark(false),
                    };
                    self.say(format!("{icon} {} {}", strong(label(i)), faint(self.t(&i.detail))));
                    if !self.ui().interactive {
                        for f in &i.fixes {
                            n += 1;
                            self.say(format!("    {n}. {}  {}", fix_name(f), faint(format!("baguette health fix {n}"))));
                        }
                    }
                }
                if items.iter().all(|i| i.state == State::Ok) {
                    self.ok(self.t("health.allOk"));
                }
                if fixes.is_empty() || !self.ui().interactive {
                    return Ok(());
                }
                self.ui().gap();
                let lines: Vec<String> = fixes.iter().map(|(i, f)| format!("{} {}", fix_name(f), faint(label(i)))).collect();
                match self.choose(&lines, false).await? {
                    Choice::Number(n) => Some(fixes[n]),
                    _ => None,
                }
            }
        };
        match chosen.map(|(_, f)| f) {
            None => Ok(()),
            Some(Fix::InstallClaude) => self.install(Tool::ClaudeCode, false).await,
            Some(Fix::UpdateClaude) => self.install(Tool::ClaudeCode, true).await,
            Some(Fix::SignIn) => self.sign_in().await,
            Some(Fix::AddApiKey) => self.connect(&Args { words: vec!["connect".into(), "key".into()], ..Args::default() }).await,
            Some(Fix::OpenUrl { url }) => {
                self.open(url);
                Ok(())
            }
            Some(Fix::InstallGit) => {
                let notice = if cfg!(windows) { "setup.gitLicense" } else if cfg!(target_os = "macos") { "setup.macTools" } else { "setup.adminPrompt" };
                if self.confirm(&self.t(notice), a).await? { self.install(Tool::Git, false).await } else { Ok(()) }
            }
            Some(Fix::RemoveMcp { name }) => {
                if self.confirm(&self.tv("health.confirmRemove", &[("name", name)]), a).await? {
                    let ok = baguette_app::mcp_remove(&self.state, name.clone()).await?;
                    if !ok {
                        return Err(Stop::Said(self.t("health.failed")));
                    }
                    self.ok(self.t("health.done"));
                }
                Ok(())
            }
        }
    }

    // ---------- status, licence, feedback ----------

    pub async fn status(&self) -> Res {
        let st = self.status_now().await?;
        if self.json(&st) {
            return Ok(());
        }
        self.title(format!("{} {}", st.product, st.version));
        let c = &st.claude;
        let (ok, what) = if !c.found {
            (false, self.t("status.missing"))
        } else if !c.version_ok {
            (false, self.tv("onboarding.claudeOld", &[("version", c.version.as_deref().unwrap_or("?"))]))
        } else if self.subscription() && !c.subscription_signed_in {
            (false, self.t("status.signedOut"))
        } else if !self.subscription() && !st.api_key_set {
            (false, self.t("status.noKey"))
        } else {
            (true, format!("{} {}", self.t("status.ready"), faint(c.version.as_deref().unwrap_or_default())))
        };
        self.say(format!("{} {what}", mark(ok)));
        self.say(self.connection_name());
        let api = if self.subscription() { format!(" ({})", self.t("status.apiValue")) } else { String::new() };
        self.say(format!("{}{} · {}{}{}", self.label("status.today"), self.money(st.spent.today_usd), self.label("status.month"), self.money(st.spent.month_usd), faint(api)));
        if self.subscription() {
            self.show_usage(&baguette_app::waiting_get(&self.state)?);
        }
        Ok(())
    }

    /// Where the money went: this month, the last months, and this month by project, model and step.
    pub fn spending(&self) -> Res {
        let s = baguette_app::spending(&self.state)?;
        if self.json(&s) {
            return Ok(());
        }
        self.title(self.t("spending.title"));
        self.say(format!("{}{} · {}{}", self.label("status.today"), self.money(s.today_usd), self.label("status.month"), self.money(s.month_usd)));
        if self.subscription() {
            self.hint(self.t("spending.subscriptionNote"));
        }
        match self.settings().spend_alert_usd {
            Some(a) if s.month_usd >= a => self.warn(self.tv("spending.alertReached", &[("amount", &self.money(a))])),
            Some(a) => self.say(self.tv("spending.alert", &[("amount", &self.money(a))])),
            None => self.hint(format!("{} (baguette settings spend-alert 20)", self.t("spending.alertNone"))),
        }
        let top = s.months.iter().map(|m| m.usd).fold(0.0_f64, f64::max);
        self.ui().gap();
        self.say(strong(self.t("spending.months")));
        for m in &s.months {
            let bar = if top > 0.0 { "█".repeat(((m.usd / top) * 24.0).round() as usize) } else { String::new() };
            self.say(format!("  {}  {:>10}  {}", m.key, self.money(m.usd), blue(bar)));
        }
        let lines = |title: &str, list: &[baguette_core::store::SpendLine], name: &dyn Fn(&str) -> String| {
            if list.is_empty() {
                return;
            }
            self.ui().gap();
            self.say(strong(self.t(title)));
            for l in list {
                let count = self.tv("spending.tasks", &[("count", &l.tasks.to_string())]);
                self.say(format!("  {:>10}  {}  {}", self.money(l.usd), name(&l.key), faint(count)));
            }
        };
        if s.month_usd <= 0.0 {
            self.ui().gap();
            self.hint(self.t("spending.empty"));
            return Ok(());
        }
        lines("spending.byProject", &s.by_project, &|k| if k.is_empty() { self.t("spending.noProject") } else { k.to_string() });
        lines("spending.byModel", &s.by_model, &|k| if k.is_empty() { self.t("spending.unknownModel") } else { baguette_core::pricing::display_name(k) });
        lines("spending.byStep", &s.by_step, &|k| self.t(&format!("spending.step.{k}")));
        Ok(())
    }

    pub fn licence(&self) -> Res {
        let v = baguette_app::licence_get(&self.state)?;
        if self.json(&v) {
            return Ok(());
        }
        self.title(self.t("licence.title"));
        if v.early_access {
            self.ok(self.t("licence.earlyTitle"));
            self.say(self.t("licence.earlyText"));
            return Ok(());
        }
        let s = &v.status;
        self.say(match (crate::flow::name(s.kind).as_str(), crate::flow::name(s.plan).as_str()) {
            ("lifetime", _) => self.t("licence.lifetime"),
            (_, "pro") => self.tv("licence.proUntil", &[("date", &s.until.map_or("—".into(), text::day))]),
            (_, "trial") => self.tv("licence.trialLeft", &[("count", &s.days_left.unwrap_or(0).to_string())]),
            _ => self.t("licence.free"),
        });
        self.hint(v.site_url);
        Ok(())
    }

    /// The same form as the window: version and system filled in, sent by the person only.
    pub async fn feedback(&self) -> Res {
        let st = self.status_now().await?;
        let s = &st.settings;
        let fields = [
            ("template", "feedback.yml".to_string()),
            ("app", st.version.to_string()),
            ("system", st.os.clone()),
            ("claude", st.claude.version.clone().unwrap_or_default()),
            ("language", s.language.clone()),
            ("mode", crate::flow::name(s.ui_mode)),
        ];
        let query: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={}", url_encode(v))).collect();
        self.hint(self.t("feedback.hint"));
        self.open(&format!("{}/issues/new?{}", st.repo_url.trim_end_matches('/'), query.join("&")));
        Ok(())
    }

    // ---------- the client of the project ----------

    pub async fn client(&mut self, a: &Args) -> Res {
        let p = self.project()?;
        let saved = baguette_app::freelance_get(&self.state, p.id.clone())?;
        let exists = saved.is_some();
        let mut f = saved.unwrap_or_else(|| Profile {
            client_name: String::new(),
            client_details: String::new(),
            freelancer_name: String::new(),
            hourly_rate: 50.0,
            bill_ai_costs: !self.subscription(),
            markup_pct: 0.0,
            review_minutes: 15,
            footer: String::new(),
        });
        match a.word(1) {
            None => {
                if self.json(&exists.then_some(&f)) {
                    return Ok(());
                }
                self.title(format!("{} · {}", self.t("freelance.title"), p.name));
                if !exists {
                    self.hint(self.t("freelance.intro"));
                }
                for (field, label, _) in CLIENT {
                    self.say(format!("  {} {} {}", blue(format!("{field:<8}")), self.field(&f, field), faint(format!("· {}", self.t(label)))));
                }
                self.hint(self.t("freelance.localOnly"));
            }
            Some("set") => {
                let field = a.word(2).ok_or(Stop::Usage("client"))?;
                let field = self.found(CLIENT.iter().find(|c| c.0 == field), field)?.0;
                self.set_field(&mut f, field, &a.rest(3))?;
                let f = baguette_app::freelance_save(&self.state, p.id, f)?;
                if !self.json(&f) {
                    self.ok(format!("{}{field} = {}", self.label("settings.saved"), self.field(&f, field)));
                }
            }
            Some("edit") if self.ui().interactive => {
                for (field, label, help) in CLIENT {
                    self.title(self.t(label));
                    if !help.is_empty() {
                        self.hint(self.t(help));
                    }
                    loop {
                        let typed = self.ui().prompt_text(&format!("{} {} ", faint(format!("[{}]", self.field(&f, field))), blue("›"))).await.ok_or(Stop::Quit)?;
                        match if typed.is_empty() { Ok(()) } else { self.set_field(&mut f, field, &typed) } {
                            Err(Stop::Said(why)) => self.warn(why),
                            r => break r?,
                        }
                    }
                }
                baguette_app::freelance_save(&self.state, p.id, f)?;
                self.ok(self.t("settings.saved"));
            }
            Some("time") => {
                let t = self.find_task(Some(a.word(2).ok_or(Stop::Usage("client"))?))?;
                let m: u32 = a.word(3).and_then(|m| m.parse().ok()).ok_or(Stop::Usage("client"))?;
                baguette_app::freelance_set_minutes(&self.state, t.id, m)?;
                self.ok(minutes(m));
            }
            Some("statement") => {
                let (from, to, month) = text::month(a.word(2)).ok_or_else(|| Stop::Said(self.tv("cli.values", &[("values", "2026-12")])))?;
                let s = baguette_app::freelance_statement(&self.state, p.id, from, to)?;
                if let Some(file) = a.value("csv") {
                    let file = expand(file);
                    std::fs::write(&file, self.csv(&s)).map_err(|e| Stop::Said(format!("{}: {e}", file.display())))?;
                    self.ok(self.tv("cli.written", &[("path", &file.display().to_string())]));
                }
                if let Some(file) = a.value("pdf") {
                    let file = expand(file);
                    if !page::pdf(self.statement_page(&s, &month), &file).await {
                        return Err(Stop::Said(self.t("cli.needsBrowser")));
                    }
                    self.ok(self.tv("cli.written", &[("path", &file.display().to_string())]));
                    if self.ui().interactive {
                        let _ = reveal(&file);
                    }
                }
                if a.value("csv").is_none() && a.value("pdf").is_none() && !self.json(&s) {
                    self.show_statement(&s, &month);
                }
            }
            _ => return Err(Stop::Usage("client")),
        }
        Ok(())
    }

    fn field(&self, f: &Profile, field: &str) -> String {
        let w = self.text();
        match field {
            "client" => f.client_name.clone(),
            "name" => f.freelancer_name.clone(),
            "details" => f.client_details.clone(),
            "rate" => format!("{}/h", w.amount(f.hourly_rate, self.settings().currency)),
            "minutes" => minutes(f.review_minutes),
            "bill-ai" => if f.bill_ai_costs { "on" } else { "off" }.into(),
            "markup" => w.percent(f.markup_pct),
            _ => f.footer.clone(),
        }
    }

    fn set_field(&self, f: &mut Profile, field: &str, v: &str) -> Res {
        let values = |v: &str| Stop::Said(self.tv("cli.values", &[("values", v)]));
        let number = |example: &str| v.trim_end_matches(['%', '€', '$', ' ']).replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| values(example));
        match field {
            "client" => f.client_name = v.into(),
            "name" => f.freelancer_name = v.into(),
            "details" => f.client_details = v.into(),
            "rate" => f.hourly_rate = number("50")?,
            "minutes" => f.review_minutes = v.parse().map_err(|_| values("15"))?,
            "bill-ai" => f.bill_ai_costs = switch(v).ok_or_else(|| values("on, off"))?,
            "markup" => f.markup_pct = number("10")?,
            _ => f.footer = v.into(),
        }
        Ok(())
    }

    fn show_statement(&self, s: &Statement, month: &str) {
        let w = self.text();
        let a = |v: f64| w.amount(v, s.currency);
        self.title(self.t("freelance.statementTitle"));
        let names: Vec<&str> = [s.profile.freelancer_name.as_str(), &s.profile.client_name].into_iter().filter(|n| !n.is_empty()).collect();
        if !names.is_empty() {
            self.say(names.join(" → "));
        }
        self.hint(self.tv("freelance.statementFor", &[("period", month), ("project", &s.project_name)]));
        if s.lines.is_empty() {
            self.hint(self.t("freelance.noWork"));
            return;
        }
        for l in &s.lines {
            let proof = if l.criteria_total > 0 { format!("✓ {}/{}", l.criteria_passed, l.criteria_total) } else { "—".into() };
            self.say(format!("{}  {}  {}", text::day(l.finished_at), strong(a(l.total)), l.title));
            let ai = if s.profile.bill_ai_costs { format!(" · {} {}", self.t("freelance.col.ai"), a(l.ai_billed)) } else { String::new() };
            self.hint(format!("            {proof} · {} · {} {}{ai} · {}", minutes(l.human_minutes), self.t("freelance.col.labour"), a(l.labour), crate::app::short(&l.task_id)));
        }
        self.say(format!("{}{} {}", self.label("freelance.total"), strong(a(s.total)), faint(minutes(s.human_minutes))));
        self.hint(self.tv("freelance.proofNote", &[("agent", &minutes(s.agent_minutes))]));
        self.hint(self.t("freelance.notInvoice"));
    }

    /// Columns of the statement: header, the lines, the total (texts ready to show).
    fn table(&self, s: &Statement, amount: impl Fn(f64) -> String, time: impl Fn(u32) -> String) -> Vec<Vec<String>> {
        let ai = s.profile.bill_ai_costs;
        let row = |date: String, task: String, proof: String, m: u32, labour: f64, billed: f64, total: f64| {
            let mut r = vec![date, task, proof, time(m), amount(labour)];
            if ai {
                r.push(amount(billed));
            }
            r.push(amount(total));
            r
        };
        let mut out = vec![["date", "task", "proof", "time", "labour", "ai", "total"].iter().filter(|c| ai || **c != "ai").map(|c| self.t(&format!("freelance.col.{c}"))).collect::<Vec<_>>()];
        out.extend(s.lines.iter().map(|l| row(text::day(l.finished_at), l.title.clone(), format!("{}/{}", l.criteria_passed, l.criteria_total), l.human_minutes, l.labour, l.ai_billed, l.total)));
        out.push(row(String::new(), self.t("freelance.total"), String::new(), s.human_minutes, s.labour, s.ai_billed, s.total));
        out
    }

    /// Opens in columns in the spreadsheet of the person's country.
    fn csv(&self, s: &Statement) -> String {
        let w = self.text();
        let comma = w.number(0.5, 1).contains(',');
        let cell = |c: &String| {
            // A text that a spreadsheet would run as a formula is kept as a text.
            let c = if c.starts_with(['=', '+', '-', '@']) && c.parse::<f64>().is_err() { format!("'{c}") } else { c.clone() };
            if c.contains(['"', ';', ',', '\n']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c }
        };
        let sep = if comma { ";" } else { "," };
        let amount = |v: f64| if comma { format!("{v:.2}").replace('.', ",") } else { format!("{v:.2}") };
        let rows: Vec<String> = self.table(s, amount, |m| m.to_string()).iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join(sep)).collect();
        format!("\u{feff}{}\r\n", rows.join("\r\n"))
    }

    fn statement_page(&self, s: &Statement, month: &str) -> String {
        let w = self.text();
        let p = &s.profile;
        let rows = self.table(s, |v| w.amount(v, s.currency), minutes);
        let last = rows.len() - 1;
        let body: String = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let tag = if i == 0 { "th" } else { "td" };
                let cells: String = r.iter().enumerate().map(|(n, c)| format!("<{tag}{}>{}</{tag}>", if n > 2 { " class=r" } else { "" }, escape(c))).collect();
                format!("<tr{}>{cells}</tr>", if i == last { " class=total" } else { "" })
            })
            .collect();
        format!(
            "<!doctype html><html lang=\"{}\" dir=\"{}\"><meta charset=\"utf-8\"><title>{}</title><style>\
             @page{{margin:18mm}}body{{font:11pt system-ui,'Segoe UI',sans-serif;color:#111}}header{{display:flex;justify-content:space-between;margin-bottom:8mm}}\
             .b{{font-size:15pt;font-weight:600}}.m{{color:#666;font-size:9pt}}.w{{white-space:pre-wrap}}table{{width:100%;border-collapse:collapse;font-size:10pt}}\
             th,td{{text-align:start;padding:2mm 1.5mm;border-bottom:.3mm solid #ddd;vertical-align:top}}.r{{text-align:end;white-space:nowrap}}.total td{{font-weight:600;border-bottom:0}}</style>\
             <header><div><div class=b>{}</div><div class=m>{}</div></div><div><div>{}</div><div class=\"m w\">{}</div></div></header>\
             <table>{body}</table><p class=m>{}</p><p class=\"m w\">{}</p><p class=m>{}</p></html>",
            w.lang,
            if w.lang == "ar" { "rtl" } else { "ltr" },
            escape(&self.t("freelance.statementTitle")),
            escape(&p.freelancer_name),
            escape(&self.tv("freelance.statementFor", &[("period", month), ("project", &s.project_name)])),
            escape(&p.client_name),
            escape(&p.client_details),
            escape(&self.tv("freelance.proofNote", &[("agent", &minutes(s.agent_minutes))])),
            escape(&p.footer),
            escape(&self.t("freelance.notInvoice")),
        )
    }
}

/// Name here, label and explanation in the window.
const CLIENT: &[(&str, &str, &str)] = &[
    ("client", "freelance.clientName", ""),
    ("name", "freelance.freelancerName", ""),
    ("details", "freelance.clientDetails", ""),
    ("rate", "freelance.rate", "freelance.help.rate"),
    ("minutes", "freelance.reviewMinutes", "freelance.help.reviewMinutes"),
    ("bill-ai", "freelance.billAi", "freelance.help.billAi"),
    ("markup", "freelance.markup", "freelance.help.markup"),
    ("footer", "freelance.footer", "freelance.help.footer"),
];

fn url_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Text;
    use baguette_core::settings::Currency;

    /// A setting added to the window must be added here, with its name and explanation.
    #[test]
    fn every_setting_can_be_changed() {
        let all = serde_json::to_value(Settings::default()).unwrap();
        let mut missing = Vec::new();
        for (k, v) in all.as_object().unwrap() {
            let subs: Vec<String> = match v {
                Value::Object(o) => o.keys().map(|s| format!("/{k}/{s}")).collect(),
                _ => vec![format!("/{k}")],
            };
            missing.extend(subs.into_iter().filter(|p| !SETTINGS.iter().any(|s| s.at == p)));
        }
        // The exchange rate follows the currency, "onboarded" is not a choice: the window shows neither.
        // The second folder of the copies is chosen with `baguette data mirror`.
        missing.sort();
        assert_eq!(missing, ["/backup_folder", "/onboarded", "/usd_to_eur"]);
        let en = Text::new("en");
        assert!(SETTINGS.iter().filter(|s| en.find(&format!("pro.{}", s.label)).is_some()).count() > 15, "technical names of Expert mode");
        for s in SETTINGS {
            assert!(all.pointer(s.at).is_some(), "{}", s.name);
            assert!(en.find(s.label).is_some() && en.find(s.help).is_some(), "{}", s.name);
            if let Kind::OneOf(values) = s.kind {
                for (v, label) in values {
                    let mut all = all.clone();
                    *all.pointer_mut(s.at).unwrap() = (*v).into();
                    assert!(serde_json::from_value::<Settings>(all).is_ok(), "{}: {v}", s.name);
                    assert!(label.is_empty() || en.find(label).is_some(), "{label}");
                }
            }
        }
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(url_encode("Windows 11 (x86_64)&a=b"), "Windows%2011%20%28x86_64%29%26a%3Db");
    }

    #[test]
    fn currencies_are_known() {
        assert_eq!(serde_json::to_value(Currency::Eur).unwrap(), "eur");
    }
}
