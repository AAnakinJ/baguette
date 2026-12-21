//! Task lifecycle: draft (grill) -> planned (brief, route, quote, caps) -> running ->
//! verifying -> done / failed / stopped. Every step is persisted.

use super::express;
use super::grill::{self, Answer, GrillInput, Question};
use super::project::{self, ProjectStats};
use super::reprompt::{self, BriefInput};
use super::routing::{self, Route, RouteOverrides};
use super::spec::TaskSpec;
use super::verify::{self, Report, VerifyInput};
use super::prompts;
use crate::budget::{self, CapCheck, Spent};
use crate::claude::batch;
use crate::claude::{Control, ConnectionMode, Effort, Event, Invocation, PermissionDenial, RunOutcome, Runner, StopReason, TokenUsage, UsageTracker};
use crate::entitlements::{Entitlements, Feature};
use crate::guard::{self, Leak};
use crate::timeline::{FileChange, Snapshot, Timeline};
use crate::quote::{self, Quote, QuoteInput};
use crate::settings::Settings;
use crate::store::{now_ts, Project, Store};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

/// The automatic correction may always spend at least this much, even after a cheap first attempt.
const RETRY_FLOOR_USD: f64 = 0.10;

/// The request as the helper calls see it: the user's words plus, for a follow-up, what the
/// previous task was about (the stored request stays the user's words only).
fn with_context(request: &str, context: Option<&str>) -> String {
    match context {
        Some(c) => format!("{request}\n\n{c}"),
        None => request.to_string(),
    }
}

/// Without git (no timeline): files modified since `since`, for the anti-leak scan.
/// The project has skills of its own (`.claude/skills/<name>/SKILL.md`, where Baguette installs
/// the ones it suggests): they were chosen for it, so a task keeps the Skill tool.
fn project_skills(dir: &Path) -> bool {
    std::fs::read_dir(dir.join(".claude").join("skills"))
        .map(|entries| entries.flatten().any(|e| e.path().join("SKILL.md").is_file()))
        .unwrap_or(false)
}

fn recently_modified(root: &Path, since: std::time::SystemTime) -> Vec<FileChange> {
    const SKIP: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__"];
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 20_000 {
                return out;
            }
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !SKIP.contains(&name.as_str()) {
                    stack.push(p);
                }
            } else if e.metadata().and_then(|m| m.modified()).map_or(false, |m| m >= since) {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                out.push(FileChange { change: "modified".into(), path: rel });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Draft,
    Planned,
    Blocked,
    Running,
    Verifying,
    Done,
    Failed,
    Stopped,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Draft => "draft",
            TaskStatus::Planned => "planned",
            TaskStatus::Blocked => "blocked",
            TaskStatus::Running => "running",
            TaskStatus::Verifying => "verifying",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub started_at: i64,
    pub session_id: Option<String>,
    pub model: Option<String>,
    /// The model that finished the work, when the run changed to a cheaper one close to the cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_with: Option<String>,
    /// The chosen model was busy: this one answered for part of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    pub cost_usd: f64,
    pub usage: TokenUsage,
    pub turns: u32,
    pub duration_ms: u64,
    /// Agent's final message (redacted).
    pub summary: String,
    pub stopped: Option<StopReason>,
    pub error: Option<String>,
    pub denials: Vec<PermissionDenial>,
    /// Timeline snapshots taken just before and after this attempt.
    #[serde(default)]
    pub snapshot_before: Option<String>,
    #[serde(default)]
    pub snapshot_after: Option<String>,
    /// Files this attempt added, modified or deleted.
    #[serde(default)]
    pub changes: Vec<FileChange>,
    /// Secrets or sensitive personal data found in the changed files.
    #[serde(default)]
    pub leaks: Vec<Leak>,
    /// Screenshots of the result (web projects, Pro verification).
    #[serde(default)]
    pub screenshots: Vec<crate::screens::Shot>,
    /// Last subscription rate-limit state seen during the run (night pilot pauses on it).
    #[serde(default)]
    pub rate_limit: Option<crate::claude::RateLimitInfo>,
    /// What Claude asks the person: the work waits on the answers when it stopped for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<String>,
    /// Ways to start what was made (a button each).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launches: Vec<prompts::Launch>,
}

/// A task changes the project and is verified; a question only reads it and answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    #[default]
    Task,
    Question,
}

/// Where the time goes, per phase (milliseconds). Shown in Expert mode, used by the benchmark.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timings {
    /// Questions, or questions + brief in one call for precise requests.
    pub prepare_ms: u64,
    /// Brief written after the answers (vague requests).
    pub brief_ms: u64,
    /// Claude Code runs (all attempts).
    pub run_ms: u64,
    pub screens_ms: u64,
    /// Commands and reviewer (in parallel).
    pub verify_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub project_id: String,
    pub request: String,
    pub status: TaskStatus,
    pub mode: ConnectionMode,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub questions: Vec<Question>,
    #[serde(default)]
    pub answers: Vec<Answer>,
    pub spec: Option<TaskSpec>,
    pub prompt: Option<String>,
    pub route: Option<Route>,
    pub quote: Option<Quote>,
    pub cap_check: Option<CapCheck>,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    pub report: Option<Report>,
    #[serde(default)]
    pub approved_commands: Vec<String>,
    #[serde(default)]
    pub manual: HashMap<String, bool>,
    /// Everything spent for this task (helper calls included), USD at list price.
    pub total_cost_usd: f64,
    /// Every token of this task, helper calls and reviewer included.
    #[serde(default)]
    pub usage: TokenUsage,
    /// Part of them read from a cache that existed before (new sessions only).
    #[serde(default)]
    pub warm_tokens: u64,
    #[serde(default)]
    pub timings: Timings,
    #[serde(default)]
    pub kind: TaskKind,
    /// The task this one continues ("Continue this task").
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Claude Code session the first run resumes (follow-ups), so the agent keeps its context.
    #[serde(default)]
    pub resume_from: Option<String>,
    /// A fresh session that carries on an earlier conversation: its summary, put before the
    /// prompt of the run (so nothing has to be read again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<String>,
    /// Going on in a conversation had outside Baguette: the model of its latest answer (kept, so
    /// its cache is not lost) and the tokens that answer read (the quote counts reading them again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_model: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub resume_context: u64,
    /// What the helper calls must know about the previous task (follow-ups).
    #[serde(default)]
    pub context: Option<String>,
    /// "Not urgent": the steps that allow it are deferred, for half their price.
    #[serde(default)]
    pub deferred: bool,
    /// What that saved, compared with the normal price.
    #[serde(default)]
    pub saved_usd: f64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl TaskRecord {
    pub fn last_attempt(&self) -> Option<&Attempt> {
        self.attempts.last()
    }

    /// Stopped in the middle of its work (usage limit, outage, stopped by hand), in a session it
    /// can go on in: not a task that finished and was judged.
    pub fn cut_short(&self) -> bool {
        self.kind == TaskKind::Task
            && matches!(self.status, TaskStatus::Failed | TaskStatus::Stopped)
            && self.last_attempt().is_some_and(|a| a.session_id.is_some() && (a.error.is_some() || a.stopped.is_some()))
    }
}

/// How to start what a run made when Claude did not say: the project's own start script, or
/// its page. Nothing when neither is there.
pub fn guess_launches(dir: &Path) -> Vec<prompts::Launch> {
    let pkg = dir.join("package.json");
    if let Some(scripts) = std::fs::read_to_string(&pkg).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).and_then(|v| v.get("scripts").cloned()) {
        let install = if dir.join("node_modules").is_dir() { "" } else { "npm install && " };
        for (name, command) in [("dev", "npm run dev"), ("start", "npm start")] {
            if scripts.get(name).is_some() {
                return vec![prompts::Launch { label: String::new(), command: format!("{install}{command}"), open: String::new() }];
            }
        }
        return vec![];
    }
    if dir.join("index.html").is_file() {
        return vec![prompts::Launch { label: String::new(), command: String::new(), open: "index.html".into() }];
    }
    vec![]
}

/// Live event sent to the UI during a run.
#[derive(Debug, Clone, Serialize)]
pub struct LiveEvent {
    pub task_id: String,
    pub event: Event,
    pub cost_so_far_usd: f64,
}

/// Largest project sent whole with a deferred question. About 16,000 tokens: above, asking as
/// usual (only the useful files are read) costs no more.
const DEFERRED_PROJECT: usize = 48 * 1024;

const QUESTION_SYSTEM_PROMPT: &str = "You are a precise assistant inside a desktop app. You answer questions about the project in the user's message.";

pub struct Pipeline<'a> {
    pub store: &'a Store,
    pub runner: &'a Runner,
    pub settings: &'a Settings,
    pub entitlements: Entitlements,
}

fn mode_str(m: ConnectionMode) -> &'static str {
    match m {
        ConnectionMode::ApiKey => "api_key",
        ConnectionMode::Subscription => "subscription",
    }
}

impl<'a> Pipeline<'a> {
    pub fn save(&self, t: &TaskRecord) -> Result<()> {
        let json = serde_json::to_string(t)?;
        self.store.put_task_json(&t.id, &t.project_id, t.status.as_str(), t.created_at, t.total_cost_usd, &json)
    }

    pub fn load(&self, task_id: &str) -> Result<TaskRecord> {
        Ok(serde_json::from_str(&self.store.task_json(task_id)?)?)
    }

    fn charge(&self, t: &mut TaskRecord, outcome: &RunOutcome, kind: &str) -> Result<f64> {
        let model = outcome.model.clone().unwrap_or_default();
        let cli = outcome.result.as_ref().map_or(0.0, |r| r.total_cost_usd);
        // Main runs stream their full usage: the only ones that teach the price scale.
        if matches!(kind, "run" | "question") && !outcome.resumed && outcome.stopped.is_none() && cli > 0.0 && outcome.streamed_cost_usd > 0.0 {
            self.store.learn_price_scale(&model, cli, outcome.streamed_cost_usd)?;
        }
        // A stopped run has no total from the CLI, and a resumed one has the total of its whole
        // session: estimated from what it streamed, at the CLI's prices.
        let usd = outcome.cost_at(self.store.price_scale(&model));
        t.total_cost_usd += usd;
        t.saved_usd += outcome.saved_usd;
        t.usage.add(&outcome.total_usage());
        // A resumed session reads its own cache: only a new one can profit from an older one.
        let resumed = kind == "run" && (t.resume_from.is_some() || !t.attempts.is_empty());
        if !resumed {
            t.warm_tokens += outcome.first_cache_read;
        }
        self.store.add_spend(Some(&t.id), usd, mode_str(self.runner.mode), kind, Some(&model))?;
        Ok(usd)
    }

    /// A helper call that failed may have cost something all the same.
    fn charge_failure(&self, t: &mut TaskRecord, f: super::llm::Failure, kind: &str) -> Error {
        if let Some(o) = &f.spent {
            let _ = self.charge(t, o, kind);
        }
        f.error
    }

    /// The model of the brief and of the review, from the installed Claude Code version (read once
    /// when the app has not recorded it yet).
    async fn helper(&self) -> &'static str {
        let mut version = self.store.claude_version();
        if version.is_none() {
            if let Ok(v) = crate::claude::auth::version(&self.runner.binary).await {
                if let Some(parsed) = crate::claude::auth::parse_semver(&v) {
                    let _ = self.store.set_value("claude.version", v.trim());
                    version = Some(parsed);
                }
            }
        }
        super::helper_model(version)
    }

    /// Model a run will use: the one asked for, else the one Claude Code last picked by itself.
    fn run_model(&self, asked: Option<&str>) -> String {
        self.price_model(asked.unwrap_or(routing::DEFAULT_MODEL))
    }

    /// Model id behind an alias, for prices. Before Claude Code has run once, its default is a
    /// guess from the connection and the installed version (the very first quote used to assume
    /// Sonnet, too low since Claude Code 2.1.280 runs Opus on a subscription).
    pub fn price_model(&self, alias: &str) -> String {
        if alias == routing::DEFAULT_MODEL && self.store.learned_model(alias).is_none() {
            let subscription = self.runner.mode == ConnectionMode::Subscription;
            return crate::pricing::default_model_guess(subscription, self.store.claude_version()).to_string();
        }
        self.store.resolve_model(alias)
    }

    /// `--fallback-model` for a run on `alias` (None = Claude Code's default): one step cheaper,
    /// so that a busy model never makes the work dearer than its quote.
    fn fallback_for(&self, alias: Option<&str>) -> Option<String> {
        if !self.settings.fallback_model {
            return None;
        }
        self.cheaper(&self.run_model(alias)).map(|(alias, _)| alias.to_string())
    }

    /// Alias and id of the model one step cheaper than `model`.
    fn cheaper(&self, model: &str) -> Option<(&'static str, String)> {
        let alias = routing::cheaper_model(model)?;
        let id = self.store.resolve_model(alias);
        (crate::pricing::price_for(&id).output < crate::pricing::price_for(model).output).then_some((alias, id))
    }

    fn quota_model(&self) -> Option<quote::QuotaModel> {
        (self.runner.mode == ConnectionMode::Subscription).then(|| quote::default_quota_model(self.settings.plan))
    }

    fn project_dir(&self, t: &TaskRecord) -> Result<PathBuf> {
        let p = self.store.get_project(&t.project_id)?;
        let dir = PathBuf::from(&p.path);
        if !dir.is_dir() {
            return Err(Error::NotFound(format!("folder {}", p.path)));
        }
        Ok(dir)
    }

    fn new_record(&self, project: &Project, request: &str, context: Option<&str>) -> TaskRecord {
        TaskRecord {
            id: uuid::Uuid::new_v4().to_string(),
            project_id: project.id.clone(),
            request: crate::redact::redact(request).into_owned(),
            status: TaskStatus::Draft,
            mode: self.runner.mode,
            created_at: now_ts(),
            finished_at: None,
            questions: vec![],
            answers: vec![],
            spec: None,
            prompt: None,
            route: None,
            quote: None,
            cap_check: None,
            attempts: vec![],
            report: None,
            approved_commands: vec![],
            manual: HashMap::new(),
            total_cost_usd: 0.0,
            usage: TokenUsage::default(),
            warm_tokens: 0,
            timings: Timings::default(),
            kind: TaskKind::Task,
            parent_id: None,
            resume_from: None,
            handover: None,
            resume_model: None,
            resume_context: 0,
            context: context.map(str::to_string),
            deferred: false,
            saved_usd: 0.0,
        }
    }

    /// Step 1: create the task and ask the grill questions.
    pub async fn start(&self, project: &Project, request: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        self.start_with(project, request, None, cancel).await
    }

    /// The same, for a request that is not urgent.
    pub async fn start_deferred(&self, project: &Project, request: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let request = request.trim();
        if request.is_empty() {
            return Err(Error::Invalid("empty request".into()));
        }
        let mut t = self.new_record(project, request, None);
        t.deferred = true;
        self.begin(t, project, cancel).await
    }

    async fn start_with(&self, project: &Project, request: &str, context: Option<&str>, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let request = request.trim();
        if request.is_empty() {
            return Err(Error::Invalid("empty request".into()));
        }
        self.start_record(project, request, context, None, cancel).await
    }

    async fn start_record(&self, project: &Project, request: &str, context: Option<&str>, handover: Option<&str>, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let mut t = self.new_record(project, request, context);
        t.handover = handover.map(str::to_string);
        self.begin(t, project, cancel).await
    }

    async fn begin(&self, mut t: TaskRecord, project: &Project, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let dir = PathBuf::from(&project.path);
        let stats = project::scan(&dir);
        // Express path: small precise request, project with tests. No model call at all.
        if self.settings.express {
            if let Some(spec) = express::plan(&t.request, &dir) {
                self.set_brief(&mut t, spec, &dir, &stats)?;
                self.save(&t)?;
                return Ok(t);
            }
        }
        self.prepare_record(&mut t, &dir, &stats, cancel).await?;
        self.save(&t)?;
        Ok(t)
    }

    /// "Full preparation": replaces an express brief by the usual questions and brief.
    pub async fn prepare_fully(&self, task_id: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if !t.attempts.is_empty() {
            return Err(Error::Invalid("task already ran".into()));
        }
        let dir = self.project_dir(&t)?;
        let stats = project::scan(&dir);
        t.spec = None;
        t.prompt = None;
        t.route = None;
        t.quote = None;
        t.cap_check = None;
        t.questions = vec![];
        t.status = TaskStatus::Draft;
        self.prepare_record(&mut t, &dir, &stats, cancel).await?;
        self.save(&t)?;
        Ok(t)
    }

    /// One call: questions if needed, otherwise the brief directly.
    async fn prepare_record(&self, t: &mut TaskRecord, dir: &Path, stats: &ProjectStats, cancel: watch::Receiver<bool>) -> Result<()> {
        let known = self.store.memory(&t.project_id)?;
        let helper = self.helper().await;
        let clock = std::time::Instant::now();
        let prepared = grill::prepare(
            self.runner,
            GrillInput {
                request: &with_context(&t.request, t.context.as_deref()),
                lang: &self.settings.language,
                mode: self.settings.ui_mode,
                project_summary: &project::context(dir, stats),
                known: &known,
                cwd: dir,
                helper_model: helper,
                deferred: t.deferred,
            },
            cancel,
        )
        .await;
        let (prepared, outcome) = match prepared {
            Ok(p) => p,
            Err(f) => return Err(self.charge_failure(t, f, "grill")),
        };
        t.timings.prepare_ms = clock.elapsed().as_millis() as u64;
        self.learn_model(helper, &outcome);
        t.questions = prepared.grill.questions;
        match prepared.spec {
            Some(spec) => {
                self.charge(t, &outcome, "brief")?;
                self.set_brief(t, spec, dir, stats)?;
            }
            None => {
                self.charge(t, &outcome, "grill")?;
            }
        }
        Ok(())
    }

    fn set_brief(&self, t: &mut TaskRecord, spec: TaskSpec, dir: &Path, stats: &ProjectStats) -> Result<()> {
        let prompt = prompts::task(&spec, &t.request, &self.settings.language, self.settings.ui_mode, &dir.display().to_string());
        t.prompt = Some(match &t.handover {
            Some(h) => format!("{h}\n\n---\n\n{prompt}"),
            None => prompt,
        });
        t.spec = Some(spec);
        self.reroute(t, &RouteOverrides::default(), stats)
    }

    fn learn_model(&self, alias: &str, outcome: &RunOutcome) {
        if let Some(m) = &outcome.model {
            let _ = self.store.learn_alias(alias, m);
        }
    }

    /// Step 2: remember answers, build the brief, route it, quote it, check caps.
    pub async fn plan(&self, task_id: &str, answers: Vec<Answer>, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        // The brief already came with the questions step: nothing to redo.
        if t.spec.is_some() && answers.is_empty() {
            return Ok(t);
        }
        let dir = self.project_dir(&t)?;
        for a in answers.iter().filter(|a| !a.answer.trim().is_empty()) {
            self.store.remember(&t.project_id, &a.key, &a.question, &a.answer)?;
        }
        t.answers = answers;
        let stats = project::scan(&dir);
        let known = self.store.memory(&t.project_id)?;
        let pairs: Vec<(String, String)> = t.answers.iter().map(|a| (a.question.clone(), a.answer.clone())).collect();
        let helper = self.helper().await;
        let clock = std::time::Instant::now();
        let built = reprompt::build(
            self.runner,
            BriefInput {
                request: &with_context(&t.request, t.context.as_deref()),
                lang: &self.settings.language,
                mode: self.settings.ui_mode,
                project_summary: &project::context(&dir, &stats),
                answers: &pairs,
                known: &known,
                cwd: &dir,
                helper_model: helper,
                deferred: t.deferred,
            },
            cancel,
        )
        .await;
        let (spec, outcome) = match built {
            Ok(b) => b,
            Err(f) => {
                let e = self.charge_failure(&mut t, f, "brief");
                self.save(&t)?;
                return Err(e);
            }
        };
        t.timings.brief_ms = clock.elapsed().as_millis() as u64;
        self.charge(&mut t, &outcome, "brief")?;
        self.learn_model(helper, &outcome);
        self.set_brief(&mut t, spec, &dir, &stats)?;
        self.save(&t)?;
        Ok(t)
    }

    fn reroute(&self, t: &mut TaskRecord, overrides: &RouteOverrides, stats: &ProjectStats) -> Result<()> {
        let spec = t.spec.as_ref().ok_or_else(|| Error::Invalid("task has no brief yet".into()))?;
        let mut route = routing::route(spec, self.settings, overrides);
        // The request names one of the person's own connectors ("Stripe", "sentry").
        if route.no_connectors && routing::names_one_of(spec, &self.store.connector_names()) {
            route.no_connectors = false;
        }
        // Claude Code keeps the model of a conversation it goes on with: priced at that model.
        if let (None, Some(m)) = (&overrides.model, &t.resume_model) {
            route.model = m.clone();
        }
        // A session keeps the tools it started with: changing them would throw its cache away.
        if let Some(parent) = t.parent_id.as_deref().and_then(|id| self.load(id).ok()).and_then(|p| p.route) {
            route.lean = parent.lean;
            // Connectors already loaded stay loaded; a correction that needs one gets them.
            route.no_connectors &= parent.no_connectors;
            route.no_skills &= parent.no_skills;
        }
        let model_id = self.price_model(&route.model);
        // Until Baguette has measured tasks of its own, what the person's history says.
        let mut calibration = self.store.calibration(spec.size.as_str())?;
        let mut from_history = false;
        if calibration.len() < 3 {
            let history = self.store.history_calibration();
            if history.len() >= 3 {
                calibration = history;
                from_history = true;
            }
        }
        let overhead = quote::overhead_from_history(
            &self.store.recent_kind_costs("grill", 10)?,
            &self.store.recent_kind_costs("brief", 10)?,
            &self.store.recent_kind_costs("verify", 10)?,
        );
        let mut q = quote::quote(QuoteInput {
            size: spec.size,
            effort: route.effort.unwrap_or(Effort::Medium),
            model: &model_id,
            project_factor: stats.size_factor(),
            calibration: &calibration,
            // Express: no grill, no brief call, no AI reviewer.
            overhead_usd: if spec.express { 0.0 } else { overhead },
            quota: self.quota_model(),
            context_tokens: if t.attempts.is_empty() { t.resume_context } else { 0 },
        });
        q.from_history = from_history;
        let caps = self.settings.caps.for_entitlements(&self.entitlements);
        let spent = self.store.spent()?;
        // Grill and brief are already spent: only what is left counts against the cap.
        let remaining_likely = (q.likely_usd - (t.total_cost_usd)).max(0.0);
        let remaining_high = (q.high_usd - (t.total_cost_usd)).max(0.0);
        let check = budget::check(&caps, &Spent { today_usd: spent.today_usd, month_usd: spent.month_usd }, remaining_likely, remaining_high);
        t.status = if check.is_blocked() { TaskStatus::Blocked } else { TaskStatus::Planned };
        t.cap_check = Some(check);
        t.quote = Some(q);
        t.route = Some(route);
        Ok(())
    }

    /// Expert mode: change model / effort / turns and get a new quote.
    pub fn override_route(&self, task_id: &str, overrides: RouteOverrides) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if !matches!(t.status, TaskStatus::Planned | TaskStatus::Blocked) {
            return Err(Error::Invalid("the task is not waiting to start".into()));
        }
        let stats = project::scan(&self.project_dir(&t)?);
        self.reroute(&mut t, &overrides, &stats)?;
        self.save(&t)?;
        Ok(t)
    }

    /// Expert mode: edit the prompt before the run.
    pub fn edit_prompt(&self, task_id: &str, prompt: &str) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if prompt.trim().is_empty() {
            return Err(Error::Invalid("empty prompt".into()));
        }
        t.prompt = Some(prompt.to_string());
        self.save(&t)?;
        Ok(t)
    }

    fn invocation(&self, t: &TaskRecord, dir: &Path, prompt: String, cap: Option<f64>, resume: Option<String>) -> Result<Invocation> {
        let route = t.route.as_ref().ok_or_else(|| Error::Invalid("task has no route".into()))?;
        let mut inv = Invocation::new(prompt, dir);
        inv.model = (route.model != routing::DEFAULT_MODEL).then(|| route.model.clone());
        inv.effort = route.effort;
        inv.permission_mode = Some(route.permission_mode);
        inv.max_turns = Some(route.max_turns);
        inv.allowed_tools = route.allowed_tools.clone();
        inv.disallowed_tools = route.disallowed_tools.clone();
        inv.max_budget_usd = cap.map(budget::cli_budget);
        // A conversation of the person's, continued here, keeps Claude Code's own cache duration.
        inv.short_cache = !resume.as_deref().is_some_and(|r| r.ends_with(".jsonl"));
        inv.resume_session = resume;
        inv.partial_messages = true;
        inv.no_connectors = route.no_connectors;
        inv.fallback_model = self.fallback_for(inv.model.as_deref());
        if t.kind == TaskKind::Task {
            inv.append_system_prompt = Some(prompts::WORK_RULES.to_string());
        }
        if route.lean {
            let mut tools: Vec<String> = routing::LEAN_TOOLS.iter().map(|t| t.to_string()).collect();
            if route.no_skills && !project_skills(dir) {
                tools.retain(|t| t != "Skill");
            }
            inv.tools = Some(tools);
        }
        Ok(inv)
    }

    /// Hard stop for this run: tightest of the task cap and what is left today / this month.
    fn live_cap(&self, t: &TaskRecord) -> Result<Option<f64>> {
        let caps = self.settings.caps.for_entitlements(&self.entitlements);
        let spent = self.store.spent()?;
        let per_task_left = caps.per_task_usd.map(|c| c - t.total_cost_usd);
        let tightened = budget::Caps { per_task_usd: per_task_left, ..caps };
        Ok(budget::effective_cap(&tightened, &spent).map(|(v, _)| v))
    }

    async fn run_attempt(
        &self,
        t: &mut TaskRecord,
        prompt: String,
        resume: Option<String>,
        limit: Option<f64>,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<()> {
        let dir = self.project_dir(t)?;
        let cap = self.live_cap(t)?;
        if let Some(c) = cap {
            if c <= 0.0 {
                t.status = TaskStatus::Blocked;
                self.save(t)?;
                return Err(Error::Budget("cap reached".into()));
            }
        }
        let inv = self.invocation(t, &dir, prompt, cap, resume)?;
        t.status = TaskStatus::Running;
        self.save(t)?;

        // Timeline: snapshot before the agent touches anything (never blocks the task).
        let title = t.spec.as_ref().map(|s| s.title.clone()).unwrap_or_else(|| t.request.chars().take(60).collect());
        let timeline = self.timeline(&t.project_id, &dir);
        let snapshot_before = match &timeline {
            Some(tl) => tl.snapshot(&format!("before:{}:{title}", t.id)).await.ok(),
            None => None,
        };
        let wall_start = std::time::SystemTime::now();

        let mut tracker = UsageTracker::default();
        let default_model = self.run_model(inv.model.as_deref());
        let scale = self.store.price_scale(&default_model);
        let task_id = t.id.clone();
        let started = now_ts();
        let clock = std::time::Instant::now();
        // The automatic correction has its own, smaller limit: it is left as it is.
        let may_switch = self.settings.cheaper_near_cap && limit.is_none();
        let mut seen = std::collections::HashSet::new();
        let mut context = 0;
        let mut next_model = None;
        let mut open_tools = std::collections::HashSet::new();
        let mut needs_person = None;
        let mut outcome = self
            .runner
            .run(&inv, cancel.clone(), |ev| {
                if let Event::Usage { message_id, model, usage } = ev {
                    tracker.record(message_id, model.as_deref(), usage);
                }
                let so_far = tracker.cost_usd(&default_model) * scale;
                on_event(LiveEvent { task_id: task_id.clone(), event: ev.clone(), cost_so_far_usd: so_far });
                match (cap, limit) {
                    (Some(c), _) if so_far >= c => return Control::Stop(StopReason::Budget),
                    (_, Some(l)) if so_far >= l => return Control::Stop(StopReason::RetryLimit),
                    _ => {}
                }
                match ev {
                    Event::NeedsPerson { detail } => needs_person = Some(detail.clone()),
                    Event::ToolUse { id, .. } => drop(open_tools.insert(id.clone())),
                    Event::ToolResult { tool_use_id, .. } => drop(open_tools.remove(tool_use_id)),
                    _ => {}
                }
                if let (true, Some(c), Event::Usage { message_id, model, usage }) = (may_switch, cap, ev) {
                    context = context.max(usage.input_tokens + usage.cache_read_input_tokens + usage.cache_creation_input_tokens);
                    // Only when a message starts and no tool is at work (a subagent is one): what came
                    // before is then finished and recorded in the session.
                    if open_tools.is_empty() && seen.insert(message_id.clone()) {
                        if let Some(next) = self.cheaper(model.as_deref().unwrap_or(&default_model)) {
                            let again = TokenUsage { cache_creation_input_tokens: context, ..Default::default() };
                            if routing::switch_now(so_far, c, crate::pricing::request_cost_usd(&next.1, &again) * self.store.price_scale(&next.1)) {
                                next_model = Some(next);
                                return Control::Stop(StopReason::NearCap);
                            }
                        }
                    }
                }
                Control::Continue
            })
            .await?;

        let route_model = t.route.as_ref().map(|r| r.model.clone()).unwrap_or_default();
        // A conversation had outside Baguette runs on its own model and reads its own past: it
        // tells nothing about the default model nor about the cost of a new task.
        let outside = t.resume_from.as_deref().is_some_and(|r| r.ends_with(".jsonl"));
        if !outside {
            self.learn_model(&route_model, &outcome);
        }
        let mut cost = self.charge(t, &outcome, "run")?;
        let first_model = outcome.model.clone();
        let fallback = outcome.fallback_model.clone();
        let mut finished_with = None;
        if outcome.stopped == Some(StopReason::NearCap) {
            outcome.stopped = Some(StopReason::Budget);
            if let (Some(session), Some((alias, model)), Some(left)) = (outcome.session_id.clone(), next_model, self.live_cap(t)?.filter(|c| *c > 0.0)) {
                let mut inv = self.invocation(t, &dir, prompts::finish_near_cap(&self.settings.language), Some(left), Some(session))?;
                inv.model = Some(alias.to_string());
                inv.fallback_model = self.fallback_for(Some(alias));
                // The effort was chosen for the other model.
                inv.effort = None;
                on_event(LiveEvent { task_id: task_id.clone(), event: Event::ModelSwitched { model: model.clone() }, cost_so_far_usd: cost });
                let scale = self.store.price_scale(&model);
                let mut tracker = UsageTracker::default();
                let second = self
                    .runner
                    .run(&inv, cancel, |ev| {
                        if let Event::Usage { message_id, model, usage } = ev {
                            tracker.record(message_id, model.as_deref(), usage);
                        }
                        let so_far = tracker.cost_usd(&model) * scale;
                        on_event(LiveEvent { task_id: task_id.clone(), event: ev.clone(), cost_so_far_usd: cost + so_far });
                        if so_far >= left { Control::Stop(StopReason::Budget) } else { Control::Continue }
                    })
                    .await;
                // Could not even start: the run ends there, as it would have at the cap.
                if let Ok(mut second) = second {
                    second.first_cache_read = 0;
                    cost += self.charge(t, &second, "run")?;
                    finished_with = second.model.clone().or(Some(model));
                    let mut usage = outcome.total_usage();
                    usage.add(&second.total_usage());
                    if let Some(r) = &mut second.result {
                        r.usage = usage;
                    }
                    second.usage = usage;
                    second.session_id = second.session_id.or(outcome.session_id);
                    outcome = second;
                }
            }
        }
        t.timings.run_ms += clock.elapsed().as_millis() as u64;
        let result = outcome.result.clone().unwrap_or_default();
        // Questions and ways to start what was made come out of the summary the person reads.
        let (summary, mut questions, mut launches) = prompts::read_final(&result.text);
        let asks = !questions.is_empty() && outcome.stopped.is_none() && outcome.succeeded();
        if questions.is_empty() {
            // Claude Code saw the turn end on something only the person can give: shown with
            // an answer box, the work is still checked.
            questions.extend(needs_person.filter(|_| outcome.succeeded()));
        }
        if asks {
            launches.clear();
        } else if launches.is_empty() && outcome.succeeded() {
            launches = guess_launches(&dir);
        }

        // What changed, and does any of it leak a secret?
        let (snapshot_after, changes) = match (&timeline, &snapshot_before) {
            (Some(tl), Some(before)) => match tl.snapshot(&format!("after:{}:{title}", t.id)).await {
                Ok(after) => {
                    let ch = tl.changes(before, &after).await.unwrap_or_default();
                    (Some(after), ch)
                }
                Err(_) => (None, vec![]),
            },
            _ => (None, recently_modified(&dir, wall_start)),
        };
        let touched: Vec<String> = changes.iter().filter(|c| c.change != "deleted").map(|c| c.path.clone()).collect();
        let leaks = guard::scan_files(&dir, &touched);
        t.attempts.push(Attempt {
            started_at: started,
            session_id: outcome.session_id.clone(),
            model: first_model,
            finished_with: finished_with.clone(),
            fallback,
            cost_usd: cost,
            usage: if result.usage.total() > 0 { result.usage } else { outcome.usage },
            turns: result.num_turns,
            // Claude Code only knows the length of the second part.
            duration_ms: if finished_with.is_some() { clock.elapsed().as_millis() as u64 } else { result.duration_ms },
            summary,
            stopped: if asks { Some(StopReason::Question) } else { outcome.stopped },
            error: outcome
                .api_error
                .clone()
                .or_else(|| (outcome.result.is_none() && outcome.stopped.is_none()).then(|| format!("exit code {:?}", outcome.exit_code)))
                .or_else(|| result.is_error.then(|| result.terminal_reason.clone().unwrap_or_else(|| result.subtype.clone()))),
            denials: result.permission_denials.clone(),
            snapshot_before,
            snapshot_after,
            changes,
            leaks,
            screenshots: vec![],
            rate_limit: outcome.rate_limit.clone(),
            questions,
            launches,
        });

        // Calibrate future quotes on finished first attempts only.
        if outcome.stopped.is_none() && !asks && finished_with.is_none() && t.attempts.len() == 1 && cost > 0.0 && !outside {
            if let (Some(spec), Some(route)) = (&t.spec, &t.route) {
                let stats = project::scan(&dir);
                let est = quote::base_estimate_usd(spec.size, route.effort.unwrap_or(Effort::Medium), &self.price_model(&route.model), stats.size_factor());
                if est > 0.0 {
                    self.store.add_calibration(spec.size.as_str(), cost / est)?;
                }
            }
        }

        t.status = match (outcome.stopped, outcome.succeeded()) {
            _ if asks => TaskStatus::Stopped,
            (Some(_), _) => TaskStatus::Stopped,
            (None, true) => TaskStatus::Verifying,
            (None, false) => TaskStatus::Failed,
        };
        self.save(t)?;
        if let Some(code) = &outcome.api_error {
            return Err(super::llm::map_api_error(code));
        }
        Ok(())
    }

    /// Step 3: run the main task, then verify it (automatic proof is Pro).
    pub async fn execute(
        &self,
        task_id: &str,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if t.status == TaskStatus::Blocked {
            return Err(Error::Budget("the quote is above the cap".into()));
        }
        if t.status != TaskStatus::Planned {
            return Err(Error::Invalid("the task is not ready to run".into()));
        }
        let prompt = t.prompt.clone().ok_or_else(|| Error::Invalid("no prompt".into()))?;
        let resume = t.resume_from.clone();
        self.run_attempt(&mut t, prompt, resume, None, cancel.clone(), on_event).await?;
        if t.status == TaskStatus::Verifying {
            self.verify_record(&mut t, cancel.clone()).await?;
        }
        if self.should_auto_retry(&t)? {
            return self.correct_alone(task_id, cancel, on_event).await;
        }
        Ok(t)
    }

    /// One automatic correction, in the same session, when some criteria certainly failed: setting on,
    /// Pro, first attempt finished normally, and budget left under the caps.
    fn should_auto_retry(&self, t: &TaskRecord) -> Result<bool> {
        if !self.settings.auto_retry || !self.entitlements.allows(Feature::AutoRetry) || t.attempts.len() != 1 || t.status != TaskStatus::Failed {
            return Ok(false);
        }
        let has_failures = t.report.as_ref().is_some_and(|r| !r.to_correct().is_empty());
        let clean_run = t.last_attempt().map_or(false, |a| a.stopped.is_none() && a.error.is_none());
        let budget_left = self.live_cap(t)?.map_or(true, |c| c > 0.05);
        Ok(has_failures && clean_run && budget_left)
    }

    /// "Continue this task": a new request in the same Claude Code session as `parent_id`, so
    /// the agent keeps what it already read and did. It still gets its brief, quote and proof.
    ///
    /// "Continue" (reprends, vas-y…) after a task was cut short gives that task back unchanged:
    /// the window then goes on with it where it stopped, instead of preparing a new request.
    pub async fn follow_up(&self, parent_id: &str, request: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let parent = self.load(parent_id)?;
        if parent.kind != TaskKind::Task {
            return Err(Error::Invalid("not_a_task".into()));
        }
        if parent.cut_short() && express::is_go_on(request) {
            return Ok(parent);
        }
        let session = parent.attempts.iter().rev().find_map(|a| a.session_id.clone()).ok_or_else(|| Error::Invalid("no_session".into()))?;
        let project = self.store.get_project(&parent.project_id)?;
        let context = prompts::follow_up_context(&parent);
        let dir = PathBuf::from(&project.path);
        // A correction goes straight to the session: no questions, no brief, no AI reviewer.
        let direct = self.settings.express.then(|| parent.spec.as_ref().and_then(|s| express::follow_up(request, s, &dir))).flatten();
        let mut t = match direct {
            Some(spec) => {
                let mut t = self.new_record(&project, request.trim(), Some(&context));
                t.parent_id = Some(parent.id.clone());
                let stats = project::scan(&dir);
                self.set_brief(&mut t, spec, &dir, &stats)?;
                // Same model and effort as the session, otherwise its cache is lost.
                if let Some(r) = &parent.route {
                    let same = RouteOverrides { model: Some(r.model.clone()), effort: r.effort, max_turns: None };
                    self.reroute(&mut t, &same, &stats)?;
                }
                t.prompt = Some(prompts::correction(&t.request, &self.settings.language, self.settings.ui_mode));
                t
            }
            None => self.start_with(&project, request, Some(&context), cancel).await?,
        };
        t.parent_id = Some(parent.id.clone());
        t.resume_from = Some(session);
        // Also when the brief was written before the parent was known (full preparation).
        if let (Some(route), Some(parent)) = (t.route.as_mut(), parent.route.as_ref()) {
            route.lean = parent.lean;
            route.no_connectors &= parent.no_connectors;
            route.no_skills &= parent.no_skills;
        }
        self.save(&t)?;
        Ok(t)
    }

    /// "Continue here": a new request in a conversation Claude Code had without Baguette (or
    /// before it), resumed from its file so it keeps everything said in it. The request gets
    /// the usual brief, quote and proof.
    pub async fn continue_conversation(&self, project: &Project, transcript: &Path, title: &str, request: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        if !transcript.is_file() {
            return Err(Error::NotFound("conversation".into()));
        }
        // A conversation that a Baguette task had: "continue" goes on with that task, as from its page.
        let session = transcript.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if !session.is_empty() && express::is_go_on(request) {
            let owner = self
                .list(Some(&project.id), 500)?
                .into_iter()
                .find(|t| t.kind == TaskKind::Task && t.attempts.iter().any(|a| a.session_id.as_deref() == Some(session)));
            if let Some(owner) = owner {
                return self.follow_up(&owner.id, request, cancel).await;
            }
        }
        let context = prompts::conversation_context(title);
        let point = crate::claude::conversations::resume_point(transcript);
        let mut t = self.start_with(project, request, Some(&context), cancel).await?;
        // Claude Code finds a conversation by its id only from the folder it started in; the
        // file itself works from anywhere.
        t.resume_from = Some(transcript.to_string_lossy().into_owned());
        t.resume_model = point.model;
        t.resume_context = point.context_tokens;
        // Already quoted as a new task (express): quoted again as what it is.
        if t.spec.is_some() {
            let stats = project::scan(Path::new(&project.path));
            self.reroute(&mut t, &RouteOverrides::default(), &stats)?;
        }
        self.save(&t)?;
        Ok(t)
    }

    /// "Start fresh with a summary": the request goes on from an earlier conversation in a new
    /// session that gets only its summary (`handover`), instead of reading the whole
    /// conversation again at every answer.
    pub async fn restart_with_summary(&self, project: &Project, handover: &str, title: &str, request: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let request = request.trim();
        if request.is_empty() {
            return Err(Error::Invalid("empty request".into()));
        }
        // The helpers get the start of the summary only: enough to know what was done.
        let context = format!("{}\n{}", prompts::fresh_context(title), handover.chars().take(3000).collect::<String>());
        self.start_record(project, request, Some(&context), Some(handover), cancel).await
    }

    /// Question mode: Claude Code reads the project and answers. It cannot change anything
    /// (only Read, Glob and Grep), there is no brief and no verification, and the usual caps apply.
    pub async fn ask(&self, project: &Project, question: &str, cancel: watch::Receiver<bool>, on_event: &mut (dyn FnMut(LiveEvent) + Send)) -> Result<TaskRecord> {
        self.answer(project, question, false, cancel, on_event).await
    }

    /// The same, for a question that is not urgent: deferred when the whole project fits in the
    /// message, asked as usual otherwise.
    pub async fn ask_deferred(&self, project: &Project, question: &str, cancel: watch::Receiver<bool>, on_event: &mut (dyn FnMut(LiveEvent) + Send)) -> Result<TaskRecord> {
        self.answer(project, question, true, cancel, on_event).await
    }

    async fn answer(&self, project: &Project, question: &str, deferred: bool, cancel: watch::Receiver<bool>, on_event: &mut (dyn FnMut(LiveEvent) + Send)) -> Result<TaskRecord> {
        let question = question.trim();
        if question.is_empty() {
            return Err(Error::Invalid("empty request".into()));
        }
        let dir = PathBuf::from(&project.path);
        let mut t = self.new_record(project, question, None);
        t.kind = TaskKind::Question;
        t.status = TaskStatus::Running;
        t.deferred = deferred;
        let cap = self.live_cap(&t)?;
        if cap.map_or(false, |c| c <= 0.0) {
            return Err(Error::Budget("cap reached".into()));
        }
        self.save(&t)?;
        if self.answer_deferred(&mut t, &dir, cap, cancel.clone()).await? {
            return Ok(t);
        }

        let mut inv = Invocation::new(prompts::question(question, &self.settings.language, self.settings.ui_mode), &dir);
        let read_only: Vec<String> = ["Read", "Glob", "Grep"].iter().map(|s| s.to_string()).collect();
        inv.tools = Some(read_only.clone());
        inv.allowed_tools = read_only;
        inv.permission_mode = Some(crate::claude::PermissionMode::DontAsk);
        inv.short_cache = true;
        // Without ToolSearch, Claude Code loads every connector of the user in full (160,000 to
        // 190,000 tokens per question, 2026-11-30). A question only reads the project: none needed.
        inv.no_connectors = true;
        inv.fallback_model = self.fallback_for(None);
        inv.partial_messages = true;
        inv.effort = Some(Effort::Low);
        inv.max_turns = Some(25);
        inv.max_budget_usd = cap.map(budget::cli_budget);

        let mut tracker = UsageTracker::default();
        let default_model = self.run_model(None);
        let scale = self.store.price_scale(&default_model);
        let task_id = t.id.clone();
        let started = now_ts();
        let clock = std::time::Instant::now();
        let outcome = self
            .runner
            .run(&inv, cancel, |ev| {
                if let Event::Usage { message_id, model, usage } = ev {
                    tracker.record(message_id, model.as_deref(), usage);
                }
                let so_far = tracker.cost_usd(&default_model) * scale;
                on_event(LiveEvent { task_id: task_id.clone(), event: ev.clone(), cost_so_far_usd: so_far });
                match cap {
                    Some(c) if so_far >= c => Control::Stop(StopReason::Budget),
                    _ => Control::Continue,
                }
            })
            .await?;
        t.timings.run_ms = clock.elapsed().as_millis() as u64;
        self.learn_model(routing::DEFAULT_MODEL, &outcome);
        let cost = self.charge(&mut t, &outcome, "question")?;
        let result = outcome.result.clone().unwrap_or_default();
        t.attempts.push(Attempt {
            started_at: started,
            session_id: outcome.session_id.clone(),
            model: outcome.model.clone(),
            finished_with: None,
            fallback: outcome.fallback_model.clone(),
            cost_usd: cost,
            usage: if result.usage.total() > 0 { result.usage } else { outcome.usage },
            turns: result.num_turns,
            duration_ms: result.duration_ms,
            summary: crate::redact::redact(&result.text).into_owned(),
            stopped: outcome.stopped,
            error: outcome.api_error.clone().or_else(|| result.is_error.then(|| result.terminal_reason.clone().unwrap_or_else(|| result.subtype.clone()))),
            ..Default::default()
        });
        t.status = match (outcome.stopped, outcome.succeeded()) {
            (Some(_), _) => TaskStatus::Stopped,
            (None, true) => TaskStatus::Done,
            (None, false) => TaskStatus::Failed,
        };
        t.finished_at = Some(now_ts());
        self.save(&t)?;
        if let Some(code) = &outcome.api_error {
            return Err(super::llm::map_api_error(code));
        }
        Ok(t)
    }

    /// The question and the whole project in one deferred request. False: not possible, or no
    /// answer came of it, so the question still has to be asked as usual.
    async fn answer_deferred(&self, t: &mut TaskRecord, dir: &Path, cap: Option<f64>, cancel: watch::Receiver<bool>) -> Result<bool> {
        let Some(b) = self.runner.batch.as_ref().filter(|_| t.deferred) else { return Ok(false) };
        let Some(files) = project::whole_text(dir, DEFERRED_PROJECT) else { return Ok(false) };
        let prompt = prompts::question_in_one(&t.request, &files, &self.settings.language, self.settings.ui_mode);
        let model = self.run_model(None);
        // It cannot be stopped at the cap on its way: the dearest answer possible must fit.
        let price = crate::pricing::price_for(&model);
        let dearest = (prompt.len() as f64 / 2.0 * price.input + batch::MAX_TOKENS as f64 * price.output) / 1e6 * batch::PRICE_FACTOR;
        if cap.is_some_and(|c| c < dearest) {
            return Ok(false);
        }
        let started = now_ts();
        let req = batch::Request { model: &model, system: QUESTION_SYSTEM_PROMPT, prompt: &prompt, effort: Effort::Low, schema: None };
        let (mut outcome, answered) = match b.ask(&req, cancel).await {
            batch::Answer::Done(o) => (*o, true),
            batch::Answer::Cancelled(o) => (*o, true),
            batch::Answer::Direct(Some(o)) => (*o, false),
            batch::Answer::Direct(None) => return Ok(false),
        };
        let result = outcome.result.clone().unwrap_or_default();
        let enough = answered && !result.text.contains(prompts::NOT_ENOUGH);
        if !enough {
            outcome.saved_usd = 0.0;
        }
        // Not "question": those costs teach what one asked as usual costs.
        let cost = self.charge(t, &outcome, "question_deferred")?;
        if !enough {
            return Ok(false);
        }
        t.timings.run_ms = result.duration_ms;
        t.attempts.push(Attempt {
            started_at: started,
            model: outcome.model.clone(),
            finished_with: None,
            fallback: None,
            cost_usd: cost,
            usage: outcome.usage,
            turns: result.num_turns,
            duration_ms: result.duration_ms,
            summary: crate::redact::redact(result.text.trim()).into_owned(),
            stopped: outcome.stopped,
            ..Default::default()
        });
        t.status = if outcome.stopped.is_some() { TaskStatus::Stopped } else { TaskStatus::Done };
        t.finished_at = Some(now_ts());
        self.save(t)?;
        Ok(true)
    }

    /// Photographs the web result of the last attempt (desktop + phone). Best effort: no
    /// browser, no page or a capture error simply means no screenshot.
    async fn capture_screens(&self, t: &TaskRecord, dir: &std::path::Path) -> Vec<crate::screens::Shot> {
        // A correction has no reviewer: the pictures are for the user, and cost nothing.
        let express = t.parent_id.is_none() && t.spec.as_ref().is_some_and(|s| s.express);
        if !self.settings.screenshots || t.attempts.is_empty() || express {
            return vec![];
        }
        let (Some(root), Some(browser), Some(page)) =
            (self.store.data_path("screens"), crate::screens::find_browser(), crate::screens::find_entry_page(dir))
        else {
            return vec![];
        };
        let out = root.join(&t.id).join(t.attempts.len().to_string());
        crate::screens::capture(&browser, &page, &out).await.unwrap_or_default()
    }

    async fn verify_record(&self, t: &mut TaskRecord, cancel: watch::Receiver<bool>) -> Result<()> {
        let spec = t.spec.clone().ok_or_else(|| Error::Invalid("no brief".into()))?;
        let report = if self.entitlements.allows(Feature::AutoVerification) {
            let dir = self.project_dir(t)?;
            let approved: HashSet<String> = t.approved_commands.iter().cloned().collect();
            let clock = std::time::Instant::now();
            let shots = self.capture_screens(t, &dir).await;
            t.timings.screens_ms += clock.elapsed().as_millis() as u64;
            let clock = std::time::Instant::now();
            if let Some(a) = t.attempts.last_mut() {
                a.screenshots = shots.clone();
            }
            let changed: Vec<String> = t.attempts.iter().flat_map(|a| &a.changes).map(|c| c.path.clone()).collect();
            let work: f64 = t.attempts.iter().map(|a| a.cost_usd).sum();
            let budget = (work * verify::REVIEW_SHARE).max(verify::REVIEW_FLOOR_USD);
            let helper = super::review_model(self.helper().await, spec.size, !spec.risks.is_empty());
            let r = verify::verify(
                self.runner,
                VerifyInput {
                    spec: &spec,
                    cwd: &dir,
                    lang: &self.settings.language,
                    approved_commands: &approved,
                    manual: &t.manual,
                    command_timeout: Duration::from_secs(600),
                    screenshots: &shots,
                    changed: &changed,
                    budget_usd: budget,
                    helper_model: helper,
                    deferred: t.deferred,
                },
                cancel,
            )
            .await?;
            t.timings.verify_ms += clock.elapsed().as_millis() as u64;
            t.usage.add(&r.judge_usage);
            t.warm_tokens += r.judge_warm;
            t.saved_usd += r.judge_saved_usd;
            if r.judge_cost_usd > 0.0 {
                t.total_cost_usd += r.judge_cost_usd;
                let model = self.store.resolve_model(helper);
                self.store.add_spend(Some(&t.id), r.judge_cost_usd, mode_str(self.runner.mode), "verify", Some(&model))?;
            }
            r
        } else {
            let mut r = verify::manual_checklist(&spec);
            for (id, passed) in &t.manual {
                r.set_manual(id, *passed);
            }
            r
        };
        t.status = match report.verdict {
            verify::Verdict::Success | verify::Verdict::Pending => TaskStatus::Done,
            verify::Verdict::Partial | verify::Verdict::Failure => TaskStatus::Failed,
        };
        t.finished_at = Some(now_ts());
        t.report = Some(report);
        self.save(t)?;
        Ok(())
    }

    /// Re-run the verification (for example after approving a command).
    pub async fn verify(&self, task_id: &str, cancel: watch::Receiver<bool>) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if t.attempts.is_empty() {
            return Err(Error::Invalid("nothing to verify yet".into()));
        }
        self.verify_record(&mut t, cancel).await?;
        Ok(t)
    }

    pub fn approve_command(&self, task_id: &str, command: &str) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        let known = t.spec.as_ref().map_or(false, |s| {
            s.success_criteria.iter().any(|c| matches!(&c.check, super::spec::Check::Command { command: c } if c == command))
        });
        if !known {
            return Err(Error::Invalid("unknown command".into()));
        }
        if !t.approved_commands.iter().any(|c| c == command) {
            t.approved_commands.push(command.to_string());
        }
        self.save(&t)?;
        Ok(t)
    }

    pub fn set_manual(&self, task_id: &str, criterion_id: &str, passed: bool) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        t.manual.insert(criterion_id.to_string(), passed);
        if let Some(r) = t.report.as_mut() {
            r.set_manual(criterion_id, passed);
            t.status = match r.verdict {
                verify::Verdict::Success | verify::Verdict::Pending => TaskStatus::Done,
                _ => TaskStatus::Failed,
            };
        }
        self.save(&t)?;
        Ok(t)
    }

    /// Pro: resume the same Claude Code session with the failed criteria, then verify again.
    pub async fn retry(
        &self,
        task_id: &str,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        self.retry_with(task_id, None, cancel, on_event).await
    }

    /// What the app does without being asked, right after a run or at night: one correction of
    /// what is certain, never dearer than the work it corrects. Benchmark 2026-11-26: uncapped
    /// corrections of a phone-layout remark (a false one, see screens.rs) cost 3 to 5x the first
    /// attempt.
    pub(crate) async fn correct_alone(
        &self,
        task_id: &str,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        let limit = self.load(task_id)?.attempts.iter().map(|a| a.cost_usd).fold(RETRY_FLOOR_USD, f64::max);
        self.retry_with(task_id, Some(limit), cancel, on_event).await
    }

    /// A retry with its own cost limit (the automatic correction). Stopped at that limit, the
    /// result is still verified: a partial fix may already pass.
    async fn retry_with(
        &self,
        task_id: &str,
        limit: Option<f64>,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        self.entitlements.require(Feature::AutoRetry)?;
        let mut t = self.load(task_id)?;
        let report = t.report.clone().ok_or_else(|| Error::Invalid("no report yet".into()))?;
        // Alone, the app only corrects what is certain; when the user asks, everything that failed.
        let failures = if limit.is_some() { report.to_correct() } else { report.failures() };
        if failures.is_empty() {
            return Err(Error::Invalid("nothing failed".into()));
        }
        let resume = t.last_attempt().and_then(|a| a.session_id.clone());
        let prompt = prompts::retry(&failures, &self.settings.language);
        self.run_attempt(&mut t, prompt, resume, limit, cancel.clone(), on_event).await?;
        let at_limit = t.last_attempt().is_some_and(|a| a.stopped == Some(StopReason::RetryLimit));
        if t.status == TaskStatus::Verifying || at_limit {
            self.verify_record(&mut t, cancel).await?;
        }
        Ok(t)
    }

    /// Continues a task cut short by a usage limit or an outage, in the same session when
    /// there is one, then verifies it like a normal run.
    pub async fn resume_interrupted(
        &self,
        task_id: &str,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if !matches!(t.status, TaskStatus::Failed | TaskStatus::Stopped) {
            return Err(Error::Invalid("the task was not interrupted".into()));
        }
        let resume = t.last_attempt().and_then(|a| a.session_id.clone());
        let prompt = match &resume {
            Some(_) => prompts::resume_after_limit(&self.settings.language),
            None => t.prompt.clone().ok_or_else(|| Error::Invalid("no prompt".into()))?,
        };
        self.run_attempt(&mut t, prompt, resume, None, cancel.clone(), on_event).await?;
        if t.status == TaskStatus::Verifying {
            self.verify_record(&mut t, cancel).await?;
        }
        Ok(t)
    }

    /// The person's answers to what Claude asked: they go to the same session, the work goes
    /// on, then it is checked like a normal run.
    pub async fn answer_questions(
        &self,
        task_id: &str,
        text: &str,
        cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(LiveEvent) + Send),
    ) -> Result<TaskRecord> {
        let mut t = self.load(task_id)?;
        if text.trim().is_empty() {
            return Err(Error::Invalid("empty request".into()));
        }
        let session = t
            .last_attempt()
            .filter(|a| !a.questions.is_empty())
            .and_then(|a| a.session_id.clone())
            .ok_or_else(|| Error::Invalid("no_question".into()))?;
        if matches!(t.status, TaskStatus::Running | TaskStatus::Verifying) {
            return Err(Error::Invalid("the task is running".into()));
        }
        self.run_attempt(&mut t, prompts::answers(text, &self.settings.language), Some(session), None, cancel.clone(), on_event).await?;
        if t.status == TaskStatus::Verifying {
            self.verify_record(&mut t, cancel).await?;
        }
        Ok(t)
    }

    /// The project's timeline, if git is available and the store is on disk.
    pub fn timeline(&self, project_id: &str, dir: &Path) -> Option<Timeline> {
        Timeline::open(&self.store.snapshots_dir()?, project_id, dir).ok()
    }

    pub async fn timeline_list(&self, project_id: &str) -> Result<Vec<Snapshot>> {
        let p = self.store.get_project(project_id)?;
        match self.timeline(project_id, Path::new(&p.path)) {
            Some(tl) => tl.list(200).await,
            None => Ok(vec![]),
        }
    }

    /// Puts the project back to a snapshot; the current state is saved first and returned.
    pub async fn timeline_restore(&self, project_id: &str, snapshot_id: &str) -> Result<String> {
        let p = self.store.get_project(project_id)?;
        let tl = self.timeline(project_id, Path::new(&p.path)).ok_or_else(|| Error::Invalid("git_missing".into()))?;
        tl.restore(snapshot_id, &format!("restore:{snapshot_id}:")).await
    }

    pub fn list(&self, project_id: Option<&str>, limit: u32) -> Result<Vec<TaskRecord>> {
        Ok(self.store.list_task_json(project_id, limit)?.into_iter().filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }
}
