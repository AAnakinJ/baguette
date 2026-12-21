//! A request from end to end: questions, quote, work, proof. The same steps as in the window.

use crate::app::{self, blue, caution, faint, mark, pick, short, strong, Choice, Cli, Cost, Res, Stop};
use crate::args::Args;
use crate::page;
use crate::text::{self, duration, minutes, one_line};
use baguette_core::budget::CapCheck;
use baguette_core::claude::{ConnectionMode, Effort, StopReason};
use baguette_core::engine::grill::{Answer, Question};
use baguette_core::engine::routing::RouteOverrides;
use baguette_core::engine::spec::Check;
use baguette_core::engine::task::{TaskKind, TaskRecord, TaskStatus};
use baguette_core::engine::verify::{ItemStatus, ReportItem, Verdict};
use baguette_core::usage::When;

/// The word of a value as the engine writes it ("not_run").
pub fn name<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// Share of the 5-hour window per dollar, for a task run with a subscription.
pub fn share(t: &TaskRecord) -> Option<f64> {
    let q = t.quote.as_ref()?;
    let quota = q.quota.as_ref().filter(|_| t.mode == ConnectionMode::Subscription && q.likely_usd > 0.0)?;
    Some(quota.likely_pct / q.likely_usd)
}

pub fn title(t: &TaskRecord) -> &str {
    t.spec.as_ref().map_or(&t.request, |s| &s.title)
}

fn cap(t: &TaskRecord) -> Option<f64> {
    match t.cap_check.as_ref()? {
        CapCheck::Ok { effective_cap_usd } => *effective_cap_usd,
        CapCheck::Warn { effective_cap_usd, .. } => Some(*effective_cap_usd),
        CapCheck::Blocked { .. } => None,
    }
}

pub fn later(v: &str) -> Res<When> {
    match v {
        "window" => Ok(When::FiveHour),
        "tomorrow" => Ok(When::NextDay),
        _ => Err(Stop::Usage("run")),
    }
}

/// Menu keys of the ways to start what a task made (six at most).
const LAUNCH: [&str; 6] = ["launch0", "launch1", "launch2", "launch3", "launch4", "launch5"];

impl Cli {
    /// The request given on the line, or on the standard input with `-`.
    pub fn request(&self, a: &Args, from: usize, usage: &'static str) -> Res<String> {
        let mut r = a.rest(from);
        if r == "-" {
            r.clear();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut r);
        }
        if r.trim().is_empty() { Err(Stop::Usage(usage)) } else { Ok(r.trim().to_string()) }
    }

    /// "Not urgent" only means something when the setting and the API key allow it.
    fn deferred(&self, a: &Args) -> Res<bool> {
        if !a.has("not-urgent") {
            return Ok(false);
        }
        let s = self.settings();
        if s.connection_mode != ConnectionMode::ApiKey {
            return Err(Stop::Said(self.t("batch.needsKey")));
        }
        if !s.batch {
            return Err(Stop::Said(format!("{}\n  → baguette settings not-urgent on", self.t("batch.settingMore"))));
        }
        Ok(true)
    }

    pub async fn run(&mut self, request: String, a: &Args) -> Res<Option<TaskRecord>> {
        let p = self.project()?;
        if let Some(when) = a.value("later") {
            return self.hold(&p.id, request, false, later(when)?).map(|_| None);
        }
        let deferred = self.deferred(a)?;
        let t = self.work(&self.t("task.preparing"), &format!("draft:{}", p.id), Cost::default(), baguette_app::task_start(&self.state, p.id.clone(), request, Some(deferred))).await?;
        self.drive(t, a).await.map(Some)
    }

    pub async fn ask(&mut self, question: String, a: &Args) -> Res<Option<TaskRecord>> {
        let p = self.project()?;
        if let Some(when) = a.value("later") {
            return self.hold(&p.id, question, true, later(when)?).map(|_| None);
        }
        let deferred = self.deferred(a)?;
        let t = self.work(&self.t("ask.reading"), &format!("ask:{}", p.id), Cost::default(), baguette_app::task_ask(&self.state, p.id.clone(), question, Some(deferred))).await?;
        self.show_answer(&t);
        Ok(Some(t))
    }

    /// Takes a task from where it is to its result. With a person there, each step waits for
    /// them; in a script, it stops at what needs a decision, unless `--yes` takes the
    /// recommended answers and accepts the quote.
    pub async fn drive(&mut self, mut t: TaskRecord, a: &Args) -> Res<TaskRecord> {
        let ui = self.ui().interactive;
        let mut chosen = false;
        loop {
            match t.status {
                _ if t.kind == TaskKind::Question => {
                    self.show_answer(&t);
                    return Ok(t);
                }
                TaskStatus::Draft => {
                    let given = a.values("answer");
                    let answers = if a.has("yes") || !given.is_empty() {
                        answers(&t.questions, &given)
                    } else if t.questions.is_empty() {
                        Vec::new()
                    } else if ui {
                        self.questions(&t.questions).await?
                    } else {
                        self.show_questions(&t.questions);
                        self.say(format!("\n{}", self.tv("cli.answerThen", &[("command", &format!("baguette task {} --answer \"…\" --answer \"…\"", short(&t.id)))])));
                        return Ok(t);
                    };
                    t = self.work(&self.t("task.planning"), &t.id, Cost::default(), baguette_app::task_plan(&self.state, t.id.clone(), answers)).await?;
                }
                TaskStatus::Planned | TaskStatus::Blocked => {
                    if !chosen && (a.value("model").is_some() || a.value("effort").is_some() || a.value("turns").is_some()) {
                        t = self.engine(&t, a)?;
                    }
                    chosen = true;
                    self.show_quote(&t)?;
                    self.show_help(&t).await;
                    if a.has("night") {
                        baguette_app::night_enqueue(&self.state, t.id.clone())?;
                        self.ok(self.t("night.queued"));
                        return Ok(t);
                    }
                    let blocked = t.status == TaskStatus::Blocked;
                    if a.has("quote") || (!ui && !a.has("yes")) || (a.has("yes") && blocked) {
                        if !blocked {
                            self.hint(format!("\n{}", self.tv("cli.startThen", &[("command", &format!("baguette task {} run", short(&t.id)))])));
                        }
                        return Ok(t);
                    }
                    if a.has("yes") {
                        t = self.execute(&t, false).await?;
                        continue;
                    }
                    match self.quote_menu(&t).await? {
                        Some(next) => t = next,
                        None => return Ok(t),
                    }
                }
                _ => {
                    self.show_report(&t);
                    if !ui || a.has("yes") {
                        return Ok(t);
                    }
                    match self.report_menu(&t).await? {
                        Some(next) => t = next,
                        None => return Ok(t),
                    }
                }
            }
        }
    }

    /// Runs a quoted task, or goes back to work on what failed.
    pub async fn execute(&self, t: &TaskRecord, retry: bool) -> Res<TaskRecord> {
        let cost = Cost { task: Some(t.id.clone()), share: share(t), cap: cap(t) };
        self.title(self.t("task.liveTitle"));
        let label = self.t("task.running");
        let r = if retry {
            self.work(&label, &t.id, cost, baguette_app::task_retry(&self.state, t.id.clone())).await
        } else {
            self.work(&label, &t.id, cost, baguette_app::task_run(&self.state, t.id.clone())).await
        };
        let Err(Stop::Failed(e)) = r else { return r };
        // What was done before the failure is kept: shown as the window does.
        let now = baguette_app::task_get(&self.state, t.id.clone())?;
        if matches!(now.status, TaskStatus::Planned | TaskStatus::Blocked | TaskStatus::Draft) || now.attempts.len() == t.attempts.len() {
            return Err(Stop::Failed(e));
        }
        self.ui().error(&app::bad(self.explain(&e)));
        Ok(now)
    }

    /// A task cut short goes on in its own session, where it stopped.
    pub async fn resume(&self, t: &TaskRecord) -> Res<TaskRecord> {
        let cost = Cost { task: Some(t.id.clone()), share: share(t), cap: cap(t) };
        self.title(self.t("task.liveTitle"));
        self.work(&self.t("task.running"), &t.id, cost, baguette_app::task_resume(&self.state, t.id.clone())).await
    }

    /// The answers to what Claude asked: the work goes on in its session.
    pub async fn answer(&self, t: &TaskRecord, text: String) -> Res<TaskRecord> {
        let cost = Cost { task: Some(t.id.clone()), share: share(t), cap: cap(t) };
        self.title(self.t("task.liveTitle"));
        self.work(&self.t("task.running"), &t.id, cost, baguette_app::task_answer(&self.state, t.id.clone(), text)).await
    }

    /// Starts what the task made, in a window of its own.
    pub async fn launch(&self, t: &TaskRecord, index: usize) -> Res<()> {
        baguette_app::task_launch(&self.state, t.id.clone(), index as u32).await.map_err(Stop::Failed)?;
        self.hint(self.t("task.launchHint"));
        Ok(())
    }

    pub async fn verify(&self, t: &TaskRecord) -> Res<TaskRecord> {
        self.work(&self.t("task.verifying"), &t.id, Cost { task: Some(t.id.clone()), ..Cost::default() }, baguette_app::task_verify(&self.state, t.id.clone())).await
    }

    pub async fn follow_up(&self, t: &TaskRecord, request: String) -> Res<TaskRecord> {
        self.work(&self.t("task.preparing"), &format!("draft:{}", t.id), Cost::default(), baguette_app::task_follow_up(&self.state, t.id.clone(), request)).await
    }

    pub async fn prepare_fully(&self, t: &TaskRecord) -> Res<TaskRecord> {
        self.work(&self.t("task.preparing"), &format!("draft:{}", t.id), Cost::default(), baguette_app::task_prepare_full(&self.state, t.id.clone())).await
    }

    // ---------- questions ----------

    fn show_questions(&self, list: &[Question]) {
        self.title(self.t("task.grillTitle"));
        for (i, q) in list.iter().enumerate() {
            self.say(format!("{}. {}", i + 1, strong(&q.question)));
            for o in &q.options {
                self.say(format!("   - {} {}", o.label, faint(&o.description)));
            }
        }
    }

    async fn questions(&self, list: &[Question]) -> Res<Vec<Answer>> {
        self.title(self.t("task.grillTitle"));
        self.hint(self.t("task.grillIntro"));
        let mut out = Vec::new();
        for q in list {
            self.title(&q.question);
            if !q.why.is_empty() {
                self.hint(&q.why);
            }
            let answer = if q.open || q.options.is_empty() {
                self.ui().prompt_text(&format!("{} {} ", faint(self.t("task.openPlaceholder")), blue("›"))).await.ok_or(Stop::Quit)?
            } else {
                let mut options: Vec<String> = q
                    .options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| {
                        let reco = if i == 0 { format!(" ({} ⏎)", self.t("task.recommended")) } else { String::new() };
                        format!("{}{} {}", o.label, blue(reco), faint(&o.description))
                    })
                    .collect();
                options.push(format!("{}…", self.t("task.other")));
                match self.choose(&options, true).await? {
                    Choice::Number(n) if n < q.options.len() => q.options[n].label.clone(),
                    Choice::Number(_) => {
                        let typed = self.ui().prompt_text(&format!("{} {} ", self.t("task.otherPlaceholder"), blue("›"))).await.ok_or(Stop::Quit)?;
                        if typed.is_empty() { q.options[0].label.clone() } else { typed }
                    }
                    Choice::Text(s) => s,
                    Choice::Nothing => q.options[0].label.clone(),
                }
            };
            out.push(Answer { key: q.key.clone(), question: q.question.clone(), answer });
        }
        Ok(out)
    }

    // ---------- quote ----------

    /// Skills that may help the task and services it names that are not connected yet.
    pub async fn show_help(&self, t: &TaskRecord) {
        let Ok(h) = baguette_app::task_suggestions(&self.state, t.id.clone()).await else { return };
        if !h.skills.is_empty() {
            let names: Vec<&str> = h.skills.iter().map(|s| s.id.as_str()).collect();
            self.hint(self.tv("help.skills", &[("names", &names.join(", "))]));
        }
        if !h.connectors.is_empty() {
            self.hint(format!("{}  https://claude.ai/settings/connectors", self.tv("help.connectors", &[("names", &h.connectors.join(", "))])));
        }
    }

    pub fn show_quote(&self, t: &TaskRecord) -> Res {
        let (Some(q), Some(spec)) = (&t.quote, &t.spec) else { return Ok(()) };
        let w = self.text();
        self.title(&spec.title);
        self.say(&spec.objective);
        self.title(self.t("task.criteriaTitle"));
        for c in &spec.success_criteria {
            self.say(format!("  • {} {}", c.description, faint(format!("[{}]", self.t(&format!("task.kind.{}", c.check.kind()))))));
        }
        self.title(self.t("task.quoteTitle"));
        let quota = q.quota.as_ref().filter(|_| t.mode == ConnectionMode::Subscription);
        let (likely, low, high) = match quota {
            Some(s) => (self.tv("task.quotaShare", &[("pct", &w.percent(s.likely_pct))]), w.percent(s.low_pct), w.percent(s.high_pct)),
            None => (self.money(q.likely_usd), self.money(q.low_usd), self.money(q.high_usd)),
        };
        self.say(format!("  {} {}", strong(likely), faint(self.tv("task.quoteRange", &[("low", &low), ("high", &high)]))));
        if quota.is_some() {
            self.hint(format!("  {}", self.tv("task.quotaApi", &[("amount", &self.money(q.likely_usd))])));
        }
        let count = q.samples.to_string();
        let based = if q.from_history { "task.calibratedHistory" } else if q.calibrated { "task.calibrated" } else { "task.estimateNote" };
        self.hint(format!("  {}", self.tv(based, &[("count", &count)])));
        if quota.is_some_and(|s| !s.measured) {
            self.hint(format!("  {}", self.t("task.estimateUnmeasured")));
        }
        if spec.express {
            let command = match spec.success_criteria.first().map(|c| &c.check) {
                Some(Check::Command { command }) => command.as_str(),
                _ => "",
            };
            let note = if t.parent_id.is_some() { self.t("express.correction") } else { self.tv("express.hint", &[("command", command)]) };
            self.say(format!("  ⚡ {} · {note}", self.t("express.badge")));
        }
        let per = share(t);
        let show = |usd: f64| per.map_or_else(|| self.money(usd), |p| w.percent(usd * p));
        match &t.cap_check {
            Some(CapCheck::Ok { effective_cap_usd: Some(c) }) => self.hint(format!("  {}", self.tv("task.capOk", &[("cap", &show(*c))]))),
            Some(CapCheck::Warn { effective_cap_usd, .. }) => self.warn(self.tv("task.capWarn", &[("cap", &show(*effective_cap_usd))])),
            Some(CapCheck::Blocked { remaining_usd, .. }) => self.warn(self.tv("task.capBlocked", &[("cap", &show(*remaining_usd))])),
            _ => {}
        }
        self.show_client_price(t)?;
        if self.expert() {
            self.show_engine(t);
        }
        Ok(())
    }

    /// The price to announce to the client, when the project has one.
    pub fn show_client_price(&self, t: &TaskRecord) -> Res<bool> {
        let Some(c) = baguette_app::freelance_quote(&self.state, t.id.clone())? else { return Ok(false) };
        let w = self.text();
        let a = |v: f64| w.amount(v, c.currency);
        self.say(format!("  {}", strong(self.t("freelance.clientPriceLabel"))));
        self.say(format!("  {}", self.tv("freelance.clientPrice", &[("likely", &a(c.total_likely)), ("low", &a(c.total_low)), ("high", &a(c.total_high))])));
        self.hint(format!("  {}", self.tv("freelance.clientPriceDetail", &[("time", &minutes(c.human_minutes)), ("labour", &a(c.labour)), ("ai", &a(c.ai_likely))])));
        Ok(true)
    }

    pub fn show_engine(&self, t: &TaskRecord) {
        let Some(r) = &t.route else { return };
        let model = if r.model == "default" { "auto" } else { &r.model };
        let effort = r.effort.map_or("auto".into(), name);
        self.hint(format!("  {}{} {model} · {} {effort} · {} {}", self.label("task.routeTitle"), self.t("task.model"), self.t("task.effort"), self.t("task.maxTurns"), r.max_turns));
    }

    /// Model, effort and number of steps: those given, the others stay as they are.
    pub fn engine(&self, t: &TaskRecord, a: &Args) -> Res<TaskRecord> {
        let now = t.route.as_ref();
        let values = |v: &str| Stop::Said(self.tv("cli.values", &[("values", v)]));
        let model = a.value("model").map(|m| if m == "auto" { "default" } else { m }.to_string()).or(now.map(|r| r.model.clone()));
        let effort = match a.value("effort") {
            Some("auto") => None,
            Some(e) => Some(serde_json::from_value::<Effort>(e.into()).map_err(|_| values("auto, low, medium, high, xhigh, max"))?),
            None => now.and_then(|r| r.effort),
        };
        let turns = match a.value("turns") {
            Some(n) => Some(n.parse::<u32>().ok().filter(|n| (1..=1000).contains(n)).ok_or_else(|| values("1 – 1000"))?),
            None => now.map(|r| r.max_turns),
        };
        Ok(baguette_app::task_override(&self.state, t.id.clone(), RouteOverrides { model, effort, max_turns: turns })?)
    }

    async fn quote_menu(&mut self, t: &TaskRecord) -> Res<Option<TaskRecord>> {
        let blocked = t.status == TaskStatus::Blocked;
        let mut menu = Vec::new();
        if !blocked {
            menu.push(("run", strong(self.t("task.run"))));
            menu.push(("night", format!("{} {}", self.t("night.add"), faint(self.t("night.addHint")))));
        }
        menu.push(("edit", self.t("task.edit")));
        if t.spec.as_ref().is_some_and(|s| s.express) {
            menu.push(("full", self.t("express.full")));
        }
        menu.push(("engine", self.t("task.routeTitle")));
        menu.push(("prompt", self.t("task.prompt")));
        self.ui().gap();
        let labels: Vec<String> = menu.iter().map(|(_, l)| l.clone()).collect();
        let Choice::Number(n) = self.choose(&labels, false).await? else {
            self.hint(self.tv("cli.startThen", &[("command", &format!("baguette task {} run", short(&t.id)))]));
            return Ok(None);
        };
        Ok(Some(match menu[n].0 {
            "run" => self.execute(t, false).await?,
            "night" => {
                baguette_app::night_enqueue(&self.state, t.id.clone())?;
                self.ok(self.t("night.queued"));
                return Ok(None);
            }
            "edit" => {
                self.hint(format!("\n{}", t.request));
                let Some(text) = self.ui().prompt_text(&format!("{} ", blue("›"))).await else { return Err(Stop::Quit) };
                if text.is_empty() {
                    return Ok(Some(t.clone()));
                }
                let key = format!("draft:{}", t.project_id);
                self.work(&self.t("task.preparing"), &key, Cost::default(), baguette_app::task_start(&self.state, t.project_id.clone(), text, Some(false))).await?
            }
            "full" => self.prepare_fully(t).await?,
            "engine" => {
                self.show_engine(t);
                let mut words = Vec::new();
                for (flag, label, values) in [("model", "task.model", "auto, haiku, sonnet, opus, fable"), ("effort", "task.effort", "auto, low, medium, high, xhigh, max"), ("turns", "task.maxTurns", "1 – 1000")] {
                    let Some(v) = self.ui().prompt(&format!("{} {} {} ", self.t(label), faint(format!("({values})")), blue("›"))).await else { return Err(Stop::Quit) };
                    if !v.is_empty() {
                        words.push(format!("--{flag}={v}"));
                    }
                }
                match Args::parse(words).map_err(|_| Stop::Quit).and_then(|a| self.engine(t, &a)) {
                    Err(Stop::Said(why)) => {
                        self.warn(why);
                        t.clone()
                    }
                    r => r?,
                }
            }
            _ => self.edit_prompt(t, None).await?,
        }))
    }

    pub async fn edit_prompt(&self, t: &TaskRecord, file: Option<&str>) -> Res<TaskRecord> {
        let before = t.prompt.clone().unwrap_or_default();
        let after = match file {
            Some(f) => std::fs::read_to_string(f).map_err(|e| Stop::Said(format!("{f}: {e}")))?,
            None => self.edit(&before).await?,
        };
        if after.trim() == before.trim() {
            return Ok(t.clone());
        }
        let t = baguette_app::task_edit_prompt(&self.state, t.id.clone(), after)?;
        self.ok(self.t("settings.saved"));
        Ok(t)
    }

    // ---------- result ----------

    pub fn show_answer(&self, t: &TaskRecord) {
        let last = t.last_attempt();
        self.title(self.t("ask.answerTitle"));
        self.hint(&t.request);
        match last.filter(|a| t.status == TaskStatus::Done && !a.summary.is_empty()) {
            Some(a) => self.say(format!("\n{}\n", a.summary)),
            None => self.warn(self.t(if t.status == TaskStatus::Stopped { "task.stoppedUser" } else { "ask.failed" })),
        }
        let spent = self.money(t.total_cost_usd);
        let mut foot = vec![if t.mode == ConnectionMode::Subscription { self.tv("task.quotaApi", &[("amount", &spent)]) } else { spent }];
        if let Some(ms) = last.map(|a| a.duration_ms).filter(|ms| *ms > 0) {
            foot.push(duration(ms));
        }
        foot.push(self.t("ask.readOnly"));
        if t.deferred {
            foot.push(if t.saved_usd > 0.0 { self.tv("batch.saved", &[("amount", &self.money(t.saved_usd))]) } else { self.t("batch.direct") });
        }
        self.hint(foot.join(" · "));
    }

    pub fn show_report(&self, t: &TaskRecord) {
        let last = t.last_attempt();
        if let Some(a) = last.filter(|a| !a.questions.is_empty()) {
            self.title(self.t("task.asksTitle"));
            for q in &a.questions {
                self.say(format!("? {q}"));
            }
            if a.stopped == Some(StopReason::Question) {
                self.hint(self.t("task.asksHint"));
            }
        }
        self.title(title(t));
        if t.parent_id.is_some() {
            self.hint(format!("↳ {}", self.t("followUp.badge")));
        }
        if let Some(r) = &t.report {
            let v = self.t(&format!("verdict.{}", name(r.verdict)));
            let v = match r.verdict {
                Verdict::Success => format!("{} {}", mark(true), strong(v)),
                Verdict::Failure => format!("{} {}", mark(false), strong(v)),
                _ => caution(format!("! {v}")),
            };
            self.say(format!("{v}  {}", faint(format!("{} {} · {} {} · {} {}", r.passed, self.t("item.passed"), r.failed, self.t("item.failed"), r.pending, self.t("item.manual")))));
        }
        match last.and_then(|a| a.stopped) {
            Some(StopReason::Budget | StopReason::NearCap) => {
                self.warn(self.t("task.stoppedBudget"));
                if !self.settings().cheaper_near_cap {
                    self.hint(format!("{}  baguette settings finish-cheaper on", self.t("task.stoppedBudgetHint")));
                }
            }
            Some(StopReason::Cancelled) => self.warn(self.t("task.stoppedUser")),
            Some(StopReason::RetryLimit) => self.warn(self.t("task.stoppedRetryLimit")),
            Some(StopReason::Question) => {}
            None if t.report.is_none() => self.say(format!("{} {}", mark(false), self.t("task.failedRun"))),
            None => {}
        }
        if let Some(m) = last.and_then(|a| a.finished_with.as_deref()) {
            self.hint(self.tv("task.finishedWith", &[("model", m)]));
        }
        if let Some(m) = last.and_then(|a| a.fallback.as_deref()) {
            self.hint(self.tv("task.fellBack", &[("model", m)]));
        }
        self.hint(self.cost_line(t));
        if self.expert() && t.timings.run_ms > 0 {
            let m = &t.timings;
            let mut line = self.tv("task.timings", &[("prepare", &duration(m.prepare_ms + m.brief_ms)), ("run", &duration(m.run_ms)), ("verify", &duration(m.screens_ms + m.verify_ms))]);
            if t.attempts.len() > 1 {
                line.push_str(&format!(" · {}", self.tv("task.autoRetried", &[("count", &(t.attempts.len() - 1).to_string())])));
            }
            self.hint(line);
        }
        if let Some(r) = &t.report {
            self.title(self.t("task.criteriaTitle"));
            for (i, it) in r.items.iter().enumerate() {
                let icon = match it.status {
                    ItemStatus::Passed => mark(true),
                    ItemStatus::Failed => mark(false),
                    ItemStatus::NeedsApproval => caution("?"),
                    ItemStatus::Manual => caution("•"),
                    ItemStatus::Error => caution("!"),
                };
                self.say(format!("{icon} {:>2}. {} {}", i + 1, it.description, faint(format!("[{}]", self.t(&format!("item.{}", name(it.status)))))));
                if !it.detail.is_empty() {
                    self.hint(format!("       {}", it.detail));
                }
                if !it.evidence.trim().is_empty() {
                    self.hint(format!("       {}", it.evidence.trim().replace('\n', "\n       ")));
                }
            }
        }
        let Some(a) = last else { return };
        if !a.screenshots.is_empty() {
            self.title(self.t("task.screensTitle"));
            for s in &a.screenshots {
                self.say(format!("  {} ({}×{}): {}", self.t(&format!("task.device.{}", s.device)), s.width, s.height, faint(&s.path)));
            }
        }
        if !a.denials.is_empty() {
            self.title(self.t("task.denialsTitle"));
            self.say(self.t("task.denialsText"));
            for d in &a.denials {
                self.say(format!("  - {}", if d.summary.is_empty() { &d.tool_name } else { &d.summary }));
            }
        }
        if !a.leaks.is_empty() {
            self.title(self.t("task.leaksTitle"));
            self.warn(self.t("task.leaksText"));
            for l in &a.leaks {
                self.say(format!("  {} {}:{} [{}] {}", mark(false), l.path, l.line, self.t(&format!("leak.{}", l.kind)), faint(&l.preview)));
            }
        }
        if !a.changes.is_empty() {
            self.title(self.tv("task.changesTitle", &[("count", &a.changes.len().to_string())]));
            for c in &a.changes {
                self.say(format!("  {} {}", self.t(&format!("task.change.{}", c.change)), c.path));
            }
        }
        if !a.summary.is_empty() {
            self.title(self.t("task.summary"));
            self.say(&a.summary);
        }
    }

    /// What it cost next to what was announced, the saving, the time.
    fn cost_line(&self, t: &TaskRecord) -> String {
        let w = self.text();
        let spent = self.money(t.total_cost_usd);
        let quoted = |amount: &str| format!(" ({})", self.tv("task.quoted", &[("amount", amount)]));
        let mut line = match (share(t), &t.quote) {
            (Some(p), Some(q)) => vec![
                format!("{}{}", self.tv("task.usedShare", &[("pct", &w.percent(t.total_cost_usd * p))]), quoted(&w.percent(q.likely_usd * p))),
                self.tv("task.quotaApi", &[("amount", &spent)]),
            ],
            (_, q) => vec![format!("{}{}", self.tv("task.actualCost", &[("amount", &spent)]), q.as_ref().map(|q| quoted(&self.money(q.likely_usd))).unwrap_or_default())],
        };
        if t.saved_usd > 0.0 {
            line.push(self.tv("batch.saved", &[("amount", &self.money(t.saved_usd))]));
        }
        if let Some(ms) = t.last_attempt().map(|a| a.duration_ms).filter(|ms| *ms > 0) {
            line.push(self.tv("task.duration", &[("value", &duration(ms))]));
        }
        line.join(" · ")
    }

    /// Allows a command Baguette does not know, then checks again.
    pub async fn approve(&self, t: &TaskRecord, it: &ReportItem) -> Res<TaskRecord> {
        let t = baguette_app::task_approve_command(&self.state, t.id.clone(), it.detail.clone())?;
        self.verify(&t).await
    }

    async fn report_menu(&mut self, shown: &TaskRecord) -> Res<Option<TaskRecord>> {
        let mut t = shown.clone();
        // What waits for the person comes first, one point at a time.
        for it in shown.report.iter().flat_map(|r| &r.items) {
            let approval = it.status == ItemStatus::NeedsApproval;
            if !approval && it.status != ItemStatus::Manual {
                continue;
            }
            self.title(&it.description);
            let options = if approval {
                self.say(format!("  {}", caution(&it.detail)));
                vec![self.t("task.approve"), self.t("cli.notNow")]
            } else {
                self.hint(self.t("task.manualQuestion"));
                vec![self.t("task.yes"), self.t("task.no"), self.t("cli.notNow")]
            };
            match (self.choose(&options, false).await?, approval) {
                (Choice::Number(0), true) => return self.approve(&t, it).await.map(Some),
                (Choice::Number(n @ (0 | 1)), false) => t = baguette_app::task_set_manual(&self.state, t.id.clone(), it.id.clone(), n == 0)?,
                _ => {}
            }
        }
        loop {
            let last = t.last_attempt();
            let mut menu = Vec::new();
            if let Some(r) = &t.report {
                if r.failed > 0 {
                    menu.push(("retry", format!("{} {}", self.t("task.retry"), faint(self.t("task.retryHint")))));
                }
                if r.items.iter().any(|i| i.status == ItemStatus::Error) {
                    menu.push(("verify", self.t("onboarding.recheck")));
                }
            }
            if last.is_some_and(|a| !a.screenshots.is_empty()) {
                menu.push(("shots", self.t("task.screensTitle")));
            }
            if last.is_some_and(|a| a.snapshot_before.is_some() && !a.changes.is_empty()) {
                menu.push(("undo", self.t("task.undoTask")));
            }
            if t.report.is_some() {
                menu.push(("share", self.t("demo.make")));
            }
            let asks = last.is_some_and(|a| !a.questions.is_empty() && a.session_id.is_some());
            let launches = last.map(|a| a.launches.clone()).unwrap_or_default();
            for (i, l) in launches.iter().enumerate().rev() {
                let what = if l.label.is_empty() { self.t("task.launch") } else { format!("{} · {}", self.t("task.launch"), l.label) };
                let how = if l.command.is_empty() { l.open.clone() } else { l.command.clone() };
                menu.insert(0, (LAUNCH[i.min(LAUNCH.len() - 1)], format!("▶ {what} {}", faint(how))));
            }
            if t.cut_short() && !asks {
                menu.insert(0, ("resume", self.t("waiting.resumeNow")));
            }
            let follow = last.is_some_and(|a| a.session_id.is_some());
            self.ui().gap();
            self.hint(self.t(if asks { "cli.answerHint" } else if follow { "cli.followUp" } else { "cli.typeNumber" }));
            let labels: Vec<String> = menu.iter().map(|(_, l)| l.clone()).collect();
            let r = match self.choose(&labels, follow).await? {
                Choice::Nothing => return Ok(None),
                // As at the main prompt: never sent to Claude as something to change.
                Choice::Text(line) if line.starts_with(['/', '?']) => {
                    self.next = Some(line);
                    return Ok(None);
                }
                Choice::Text(answer) if asks => return self.answer(&t, answer).await.map(Some),
                Choice::Text(request) => return self.follow_up(&t, request).await.map(Some),
                Choice::Number(n) => match menu[n].0 {
                    "retry" => return self.execute(&t, true).await.map(Some),
                    "resume" => return self.resume(&t).await.map(Some),
                    "verify" => return self.verify(&t).await.map(Some),
                    key if key.starts_with("launch") => self.launch(&t, LAUNCH.iter().position(|k| *k == key).unwrap_or(0)).await,
                    "shots" => {
                        self.open_shots(&t);
                        Ok(())
                    }
                    "undo" => match self.undo(&t, &Args::default()).await {
                        Ok(true) => return Ok(None),
                        r => r.map(|_| ()),
                    },
                    _ => self.share(&t, &Args::default()).await,
                },
            };
            // The menu stays there when one of its entries could not be done.
            match r {
                Err(Stop::Said(why)) => self.warn(why),
                Err(Stop::Failed(e)) => self.warn(self.explain(&e)),
                r => r?,
            }
        }
    }

    pub fn open_shots(&self, t: &TaskRecord) {
        for s in t.last_attempt().map(|a| a.screenshots.as_slice()).unwrap_or_default() {
            self.open(&s.path);
        }
    }

    pub async fn undo(&self, t: &TaskRecord, a: &Args) -> Res<bool> {
        let Some(before) = t.last_attempt().and_then(|a| a.snapshot_before.clone()) else { return Err(Stop::Said(self.t("timeline.empty"))) };
        if !self.confirm(&self.t("task.undoConfirm"), a).await? {
            return Ok(false);
        }
        baguette_app::timeline_restore(&self.state, t.project_id.clone(), before).await?;
        self.ok(self.t("timeline.restored"));
        Ok(true)
    }

    /// The animated picture of a task, drawn by the same code as in the window.
    pub async fn share(&self, t: &TaskRecord, a: &Args) -> Res {
        let w = self.text();
        let Some(r) = &t.report else { return Err(Stop::Said(self.t("errors.invalid"))) };
        let shots: Vec<_> = t
            .last_attempt()
            .map(|a| a.screenshots.as_slice())
            .unwrap_or_default()
            .iter()
            .filter_map(|s| Some(serde_json::json!({ "device": s.device, "url": baguette_app::task_screenshot(&self.state, s.path.clone()).ok()? })))
            .collect();
        let quote = t.quote.as_ref().map_or(String::new(), |q| match share(t) {
            Some(p) => self.tv("demo.quoteQuota", &[("pct", &w.percent(q.likely_usd * p))]),
            None => self.tv("demo.quote", &[("amount", &self.money(q.likely_usd))]),
        });
        let time: u64 = t.attempts.iter().map(|a| a.duration_ms).sum();
        let passed = |s: ItemStatus| match s {
            ItemStatus::Passed => Some(true),
            ItemStatus::Failed => Some(false),
            _ => None,
        };
        let input = serde_json::json!({
            "product": baguette_core::product::PRODUCT_NAME,
            "watermark": !a.has("no-logo"),
            "rtl": w.lang == "ar",
            "request": t.request,
            "title": t.spec.as_ref().map_or("", |s| &s.title),
            "quote": quote,
            "verdict": self.t(&format!("verdict.{}", name(r.verdict))),
            "verdictOk": r.verdict == Verdict::Success,
            "stats": format!("{} · {}", self.money(t.total_cost_usd), duration(time)),
            "criteria": r.items.iter().map(|i| serde_json::json!({ "text": i.description, "ok": passed(i.status) })).collect::<Vec<_>>(),
            "shots": shots,
            "labels": {
                "request": self.t("demo.request"),
                "desktop": self.t("task.device.desktop"),
                "mobile": self.t("task.device.mobile"),
                "proof": self.t("demo.proof"),
                "tagline": self.t("app.tagline"),
                "criteria": self.tv("demo.criteria", &[("passed", &r.passed.to_string()), ("total", &r.items.len().to_string())]),
            },
        });
        self.hint(self.t("demo.making"));
        let gif = page::demo(&input).await.ok_or_else(|| Stop::Said(self.t("cli.needsBrowser")))?;
        let file = self.out_file(a.value("out"), &format!("{}.gif", file_name(title(t))));
        baguette_app::demo_save(&self.state, file.display().to_string(), gif)?;
        self.ok(self.tv("cli.written", &[("path", &file.display().to_string())]));
        Ok(())
    }

    /// Where a file goes: where asked, else in the current folder (never over another file).
    pub fn out_file(&self, asked: Option<&str>, default: &str) -> std::path::PathBuf {
        let here = std::env::current_dir().unwrap_or_default();
        if let Some(f) = asked {
            return here.join(f);
        }
        let (stem, ext) = default.rsplit_once('.').unwrap_or((default, ""));
        (1..).map(|n| here.join(if n == 1 { default.to_string() } else { format!("{stem}-{n}.{ext}") })).find(|p| !p.exists()).expect("a free name")
    }

    // ---------- the tasks already made ----------

    pub fn history(&mut self, a: &Args) -> Res {
        let id = if a.has("all") { None } else { Some(self.project()?.id) };
        let list = baguette_app::task_list(&self.state, id)?;
        if self.json(&list) {
            return Ok(());
        }
        self.title(self.t("history.title"));
        if list.is_empty() {
            self.hint(self.t("history.empty"));
        }
        for (i, t) in list.iter().enumerate() {
            let mut tags = String::new();
            if t.kind == TaskKind::Question {
                tags.push_str(&format!("[{}] ", self.t("history.question")));
            }
            if t.parent_id.is_some() {
                tags.push_str(&format!("[{}] ", self.t("history.followUp")));
            }
            self.say(format!("{:>3}  {tags}{}", i + 1, strong(one_line(title(t), 90))));
            self.hint(format!("     {} · {} · {} · {}", short(&t.id), text::date(t.created_at), self.t(&format!("history.status.{}", t.status.as_str())), self.money(t.total_cost_usd)));
        }
        if !list.is_empty() {
            self.hint(format!("\n{}{}", self.label("freelance.total"), self.money(list.iter().map(|t| t.total_cost_usd).sum())));
            if self.subscription() {
                self.hint(self.t("freelance.subscriptionNote"));
            }
        }
        Ok(())
    }

    /// "last", a number of `history`, or the start of an identifier (any project).
    pub fn find_task(&mut self, name: Option<&str>) -> Res<TaskRecord> {
        let list = match name {
            Some(n) if n.len() > 4 => {
                if let Ok(t) = baguette_app::task_get(&self.state, n.to_string()) {
                    return Ok(t);
                }
                baguette_app::task_list(&self.state, None)?
            }
            _ => {
                let id = self.project()?.id;
                baguette_app::task_list(&self.state, Some(id))?
            }
        };
        let name = match name {
            None | Some("last") => "1",
            Some(n) => n,
        };
        if list.is_empty() {
            return Err(Stop::Said(self.t("history.empty")));
        }
        self.found(pick(&list, name, |t| &t.id), name).cloned()
    }

    /// The entry asked for, or a sentence that says there is none.
    pub fn found<'a, T>(&self, x: Option<&'a T>, name: &str) -> Res<&'a T> {
        x.ok_or_else(|| Stop::Said(self.tv("cli.notFound", &[("value", name)])))
    }

    /// `task [<task>] [action]`.
    pub async fn task(&mut self, a: &Args) -> Res<Option<TaskRecord>> {
        let t = self.find_task(a.word(1))?;
        let item = |c: &Cli| -> Res<ReportItem> {
            let n = a.word(3).ok_or(Stop::Usage("task"))?;
            let items = t.report.as_ref().map(|r| r.items.as_slice()).unwrap_or_default();
            c.found(pick(items, n, |i| &i.id).or_else(|| items.iter().find(|i| i.id == n)), n).cloned()
        };
        let t = match a.word(2).unwrap_or("") {
            "" if self.ui().interactive || a.has("yes") || a.has("night") || !a.values("answer").is_empty() => self.drive(t, a).await?,
            "" | "show" => {
                if baguette_app::task_running(&self.state, t.id.clone()).unwrap_or(false) {
                    self.hint(self.t("task.runningNow"));
                }
                match t.status {
                    TaskStatus::Draft => self.show_questions(&t.questions),
                    TaskStatus::Planned | TaskStatus::Blocked => self.show_quote(&t)?,
                    _ if t.kind == TaskKind::Question => self.show_answer(&t),
                    _ => self.show_report(&t),
                }
                t
            }
            "run" | "retry" => {
                let t = self.execute(&t, a.word(2) == Some("retry")).await?;
                self.show_report(&t);
                t
            }
            "resume" => {
                let t = self.resume(&t).await?;
                self.show_report(&t);
                t
            }
            "verify" => {
                let t = self.verify(&t).await?;
                self.show_report(&t);
                t
            }
            "approve" => {
                let it = item(self)?;
                let t = self.approve(&t, &it).await?;
                self.show_report(&t);
                t
            }
            "tick" => {
                let it = item(self)?;
                let passed = match a.word(4) {
                    Some("yes") => true,
                    Some("no") => false,
                    _ => return Err(Stop::Usage("task")),
                };
                let t = baguette_app::task_set_manual(&self.state, t.id.clone(), it.id, passed)?;
                self.show_report(&t);
                t
            }
            "continue" => {
                let request = self.request(a, 3, "task")?;
                let next = self.follow_up(&t, request).await?;
                self.drive(next, a).await?
            }
            "full" => {
                let next = self.prepare_fully(&t).await?;
                self.drive(next, a).await?
            }
            "undo" => {
                self.undo(&t, a).await?;
                t
            }
            "engine" => {
                let t = self.engine(&t, a)?;
                self.show_quote(&t)?;
                self.show_engine(&t);
                t
            }
            "prompt" => {
                let t = if a.value("file").is_some() || a.word(3) == Some("edit") { self.edit_prompt(&t, a.value("file")).await? } else { t };
                self.say(t.prompt.as_deref().unwrap_or_default());
                t
            }
            "night" => {
                baguette_app::night_enqueue(&self.state, t.id.clone())?;
                self.ok(self.t("night.queued"));
                t
            }
            "shots" => {
                self.open_shots(&t);
                t
            }
            "share" => {
                self.share(&t, a).await?;
                t
            }
            "price" => {
                if !self.show_client_price(&t)? {
                    self.hint(self.t("freelance.intro"));
                }
                t
            }
            _ => return Err(Stop::Usage("task")),
        };
        Ok(Some(t))
    }
}

/// The answers given on the command line, in the order of the questions (a number picks an
/// option); the recommended one for the others.
fn answers(list: &[Question], given: &[&str]) -> Vec<Answer> {
    list.iter()
        .enumerate()
        .map(|(i, q)| {
            let typed = given.get(i).copied().unwrap_or_default();
            let option = typed.parse::<usize>().ok().and_then(|n| q.options.get(n.checked_sub(1)?));
            let answer = match (option, typed) {
                (Some(o), _) => o.label.clone(),
                (None, "") => q.options.first().filter(|_| !q.open).map(|o| o.label.clone()).unwrap_or_default(),
                (None, t) => t.to_string(),
            };
            Answer { key: q.key.clone(), question: q.question.clone(), answer }
        })
        .collect()
}

pub fn file_name(title: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let s: String = s.chars().take(40).collect();
    if s.is_empty() { "baguette".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baguette_core::engine::grill::QuestionOption;

    #[test]
    fn answers_in_order_then_the_recommended_ones() {
        let q = |key: &str, open: bool| Question {
            key: key.into(),
            question: key.into(),
            why: String::new(),
            options: if open { vec![] } else { ["A", "B"].iter().map(|l| QuestionOption { label: l.to_string(), description: String::new() }).collect() },
            recommended: 0,
            open,
        };
        let got: Vec<String> = answers(&[q("a", false), q("b", false), q("c", true), q("d", false)], &["2", "mine", "4"]).into_iter().map(|a| a.answer).collect();
        assert_eq!(got, ["B", "mine", "4", "A"]);
    }

    #[test]
    fn a_title_makes_a_file_name() {
        assert_eq!(file_name("Site: la boulangerie / v2"), "Site-la-boulangerie-v2");
        assert_eq!(file_name("../.."), "baguette");
    }
}
