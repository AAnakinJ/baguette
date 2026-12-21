use super::batch::Batch;
use super::command::{AuthEnv, ConnectionMode, Invocation};
use super::stream::{parse_line, Event, RateLimitInfo, RunResult, TokenUsage};
use crate::pricing;
use crate::secrets::Secret;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

/// Returned by the event callback to keep going or stop the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Continue,
    Stop(StopReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The live cost reached the cap: the process was stopped.
    Budget,
    /// The user pressed Stop.
    Cancelled,
    /// The automatic correction reached its own limit (the cost of the first attempt).
    RetryLimit,
    /// Close to the cap, to go on with a cheaper model. Never the end of a task.
    NearCap,
    /// Claude stopped to ask the person something (set by the task, never by the runner).
    Question,
}

/// Running token/cost tally. Each assistant message is counted once even if the stream
/// repeats its usage.
#[derive(Debug, Default, Clone)]
pub struct UsageTracker {
    by_message: HashMap<String, (Option<String>, TokenUsage)>,
    anonymous: Vec<(Option<String>, TokenUsage)>,
}

impl UsageTracker {
    pub fn record(&mut self, message_id: &str, model: Option<&str>, usage: &TokenUsage) {
        if message_id.is_empty() {
            self.anonymous.push((model.map(str::to_string), *usage));
            return;
        }
        let entry = self.by_message.entry(message_id.to_string()).or_insert((model.map(str::to_string), TokenUsage::default()));
        entry.1 = entry.1.max(usage);
    }
    fn entries(&self) -> impl Iterator<Item = &(Option<String>, TokenUsage)> {
        self.by_message.values().chain(self.anonymous.iter())
    }
    pub fn total(&self) -> TokenUsage {
        let mut t = TokenUsage::default();
        for (_, u) in self.entries() {
            t.add(u);
        }
        t
    }
    /// Estimated list-price cost so far (USD).
    pub fn cost_usd(&self, default_model: &str) -> f64 {
        self.entries().map(|(m, u)| pricing::request_cost_usd(m.as_deref().unwrap_or(default_model), u)).sum()
    }
    /// The same, had every cache write gone to the 5-minute cache Baguette's own runs use.
    pub fn cost_usd_short_cache(&self, default_model: &str) -> f64 {
        self.entries()
            .map(|(m, u)| pricing::request_cost_usd(m.as_deref().unwrap_or(default_model), &TokenUsage { cache_creation_1h_input_tokens: 0, ..*u }))
            .sum()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunOutcome {
    pub result: Option<RunResult>,
    pub stopped: Option<StopReason>,
    pub exit_code: Option<i32>,
    /// Last part of stderr, redacted.
    pub stderr_tail: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub claude_version: Option<String>,
    pub usage: TokenUsage,
    /// Tokens the first message read from a cache written before this run.
    pub first_cache_read: u64,
    /// Estimate from streamed usage (the CLI's own `total_cost_usd` is preferred when present).
    pub streamed_cost_usd: f64,
    /// The run went on in an existing session. Since Claude Code 2.1.277 its `total_cost_usd` is
    /// then the total of the whole session, earlier runs included.
    pub resumed: bool,
    pub api_error: Option<String>,
    /// Last subscription rate-limit state seen during the run.
    pub rate_limit: Option<RateLimitInfo>,
    /// What a helper call opened and searched, in order.
    pub steps: Vec<String>,
    /// What deferring the call saved, compared with its normal price.
    pub saved_usd: f64,
    /// A model other than the one the run started with answered at least once: the fallback
    /// model, the main one being busy. Subagents are not counted.
    pub fallback_model: Option<String>,
}

impl RunOutcome {
    /// Best available cost figure for this run alone.
    pub fn cost_usd(&self) -> f64 {
        self.cost_at(1.0)
    }
    /// The same, with what the estimates must be multiplied by to speak the CLI's prices.
    pub fn cost_at(&self, scale: f64) -> f64 {
        let streamed = self.streamed_cost_usd * scale;
        match &self.result {
            Some(r) if r.total_cost_usd > 0.0 && self.resumed && streamed > 0.0 => r.total_cost_usd.min(streamed),
            Some(r) if r.total_cost_usd > 0.0 => r.total_cost_usd,
            _ => streamed,
        }
    }
    /// Tokens of the whole run: the CLI's total when it finished, else what was streamed.
    pub fn total_usage(&self) -> TokenUsage {
        match &self.result {
            Some(r) if r.usage.total() > 0 => r.usage,
            _ => self.usage,
        }
    }
    /// This run is a second try: what the first one spent counts too.
    pub fn add_earlier(&mut self, earlier: &RunOutcome) {
        let usd = self.cost_usd() + earlier.cost_usd();
        let mut usage = self.total_usage();
        usage.add(&earlier.total_usage());
        match &mut self.result {
            Some(r) => {
                r.total_cost_usd = usd;
                r.usage = usage;
            }
            None => self.streamed_cost_usd = usd,
        }
        self.usage = usage;
        self.resumed = false;
        // The second try reads what the first one has just written: only the first can profit
        // from an older cache.
        if earlier.usage.total() > 0 {
            self.first_cache_read = earlier.first_cache_read;
        }
        self.steps.splice(0..0, earlier.steps.iter().cloned());
    }
    pub fn succeeded(&self) -> bool {
        self.stopped.is_none() && self.api_error.is_none() && matches!(&self.result, Some(r) if !r.is_error)
    }
}

/// Called with every rate-limit event of every run (the app keeps the latest usage figures).
#[derive(Clone)]
pub struct RateLimitHook(pub std::sync::Arc<dyn Fn(&RateLimitInfo) + Send + Sync>);

impl std::fmt::Debug for RateLimitHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RateLimitHook")
    }
}

/// Everything needed to start Claude Code in the chosen connection mode.
#[derive(Debug, Clone)]
pub struct Runner {
    pub binary: PathBuf,
    pub mode: ConnectionMode,
    api_key: Option<Secret>,
    pub on_rate_limit: Option<RateLimitHook>,
    /// Present when requests can be deferred (setting on, API key).
    pub batch: Option<Batch>,
}

impl Runner {
    pub fn new(binary: PathBuf, mode: ConnectionMode, api_key: Option<Secret>) -> Result<Self> {
        if mode == ConnectionMode::ApiKey && api_key.is_none() {
            return Err(Error::NoApiKey);
        }
        Ok(Runner { binary, mode, api_key, on_rate_limit: None, batch: None })
    }

    /// Makes deferred requests possible: with an API key only, never on a subscription.
    pub fn allow_batches(&mut self) {
        self.batch = match (self.mode, &self.api_key) {
            (ConnectionMode::ApiKey, Some(k)) => Batch::with_key(k),
            _ => None,
        };
    }

    pub fn auth(&self) -> AuthEnv {
        match (self.mode, &self.api_key) {
            (ConnectionMode::ApiKey, Some(k)) => AuthEnv::ApiKey(k.clone()),
            _ => AuthEnv::Subscription,
        }
    }

    pub async fn run(
        &self,
        inv: &Invocation,
        cancel: watch::Receiver<bool>,
        mut on_event: impl FnMut(&Event) -> Control,
    ) -> Result<RunOutcome> {
        let hook = self.on_rate_limit.clone();
        run(&self.binary, inv, &self.auth(), cancel, move |ev| {
            if let (Event::RateLimit { info }, Some(h)) = (ev, &hook) {
                (h.0)(info);
            }
            on_event(ev)
        })
        .await
    }
}

const STDERR_KEEP: usize = 8 * 1024;

/// Runs one headless Claude Code invocation, streaming parsed events to `on_event`.
pub async fn run(
    binary: &Path,
    inv: &Invocation,
    auth: &AuthEnv,
    mut cancel: watch::Receiver<bool>,
    mut on_event: impl FnMut(&Event) -> Control,
) -> Result<RunOutcome> {
    let mut outcome = RunOutcome { resumed: inv.resume_session.is_some(), ..Default::default() };
    if *cancel.borrow() {
        outcome.stopped = Some(StopReason::Cancelled);
        return Ok(outcome);
    }

    let mut child = inv.command(binary, auth).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::ClaudeNotFound
        } else {
            Error::Io(e)
        }
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        let bytes = inv.prompt.clone().into_bytes();
        tokio::spawn(async move {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        });
    }

    let stderr_task = child.stderr.take().map(|mut err| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf).await;
            let start = buf.len().saturating_sub(STDERR_KEEP);
            String::from_utf8_lossy(&buf[start..]).into_owned()
        })
    });

    let stdout = child.stdout.take().ok_or_else(|| Error::Claude("no stdout".into()))?;
    let mut lines = BufReader::new(stdout).lines();
    let mut tracker = UsageTracker::default();
    let mut cancel_alive = true;
    // Message being streamed, per agent (None = the main one).
    let mut streaming: HashMap<Option<String>, (String, Option<String>)> = HashMap::new();

    'outer: loop {
        let next = tokio::select! {
            line = lines.next_line() => Some(line),
            changed = cancel.changed(), if cancel_alive => {
                match changed {
                    Ok(()) => {
                        if *cancel.borrow_and_update() {
                            outcome.stopped = Some(StopReason::Cancelled);
                            let _ = child.start_kill();
                            break 'outer;
                        }
                    }
                    Err(_) => cancel_alive = false,
                }
                None
            }
        };
        let Some(line) = next else { continue };
        let Some(line) = line? else { break };
        for ev in parse_line(&line) {
            note_fallback(&mut outcome, &ev);
            let Some(ev) = complete_usage(ev, &mut streaming) else { continue };
            match &ev {
                Event::Init { session_id, model, version, .. } => {
                    outcome.session_id = Some(session_id.clone());
                    outcome.model = Some(model.clone());
                    outcome.claude_version = version.clone();
                }
                Event::Usage { message_id, model, usage } => {
                    if tracker.total().total() == 0 {
                        outcome.first_cache_read = usage.cache_read_input_tokens;
                    }
                    tracker.record(message_id, model.as_deref(), usage);
                }
                Event::ApiError { code, .. } => outcome.api_error = Some(code.clone()),
                Event::RateLimit { info } => outcome.rate_limit = Some(info.clone()),
                Event::Result { result } => {
                    if !result.session_id.is_empty() {
                        outcome.session_id = Some(result.session_id.clone());
                    }
                    outcome.result = Some(result.clone());
                }
                _ => {}
            }
            outcome.usage = tracker.total();
            outcome.streamed_cost_usd = tracker.cost_usd(outcome.model.as_deref().unwrap_or("sonnet"));
            if let Control::Stop(reason) = on_event(&ev) {
                outcome.stopped = Some(reason);
                let _ = child.start_kill();
                break 'outer;
            }
        }
    }

    let status = child.wait().await?;
    outcome.exit_code = status.code();
    if let Some(task) = stderr_task {
        if let Ok(tail) = task.await {
            outcome.stderr_tail = crate::redact::redact(&tail).into_owned();
        }
    }
    Ok(outcome)
}

/// Remembers the first message of the run itself (not of a subagent) written by another model
/// than the one it started with.
fn note_fallback(outcome: &mut RunOutcome, ev: &Event) {
    if let (Event::PartialUsage { parent: None, message: Some((_, Some(m))), .. }, Some(main)) = (ev, &outcome.model) {
        if outcome.fallback_model.is_none() && !m.starts_with('<') && !same_model(m, main) {
            outcome.fallback_model = Some(m.clone());
        }
    }
}

/// The same model, whatever the context-size tag Claude Code may add ("claude-opus-5-5[1m]").
fn same_model(a: &str, b: &str) -> bool {
    let base = |s: &str| s.split('[').next().unwrap_or(s).trim().to_string();
    base(a) == base(b)
}

/// Gives streamed usage its message: the end of a message does not repeat its id.
fn complete_usage(ev: Event, streaming: &mut HashMap<Option<String>, (String, Option<String>)>) -> Option<Event> {
    let Event::PartialUsage { parent, message, usage } = ev else { return Some(ev) };
    if let Some(m) = message {
        streaming.insert(parent.clone(), m);
    }
    let (message_id, model) = streaming.get(&parent)?.clone();
    Some(Event::Usage { message_id, model, usage })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_from_another_model_is_a_fallback_but_a_subagent_is_not() {
        let mut o = RunOutcome { model: Some("claude-opus-5-5[1m]".into()), ..Default::default() };
        let start = |parent: &str, model: &str| {
            let p = if parent.is_empty() { "null".to_string() } else { format!("\"{parent}\"") };
            parse_line(&format!(r#"{{"type":"stream_event","parent_tool_use_id":{p},"event":{{"type":"message_start","message":{{"id":"m","model":"{model}","usage":{{"input_tokens":1,"output_tokens":1}}}}}}}}"#)).remove(0)
        };
        note_fallback(&mut o, &start("", "claude-opus-5-5"));
        note_fallback(&mut o, &start("tu1", "claude-haiku-4-5"));
        assert_eq!(o.fallback_model, None, "same model, and a subagent");
        note_fallback(&mut o, &start("", "claude-sonnet-5-5"));
        assert_eq!(o.fallback_model.as_deref(), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn a_resumed_run_does_not_pay_for_the_earlier_ones() {
        // Seen on 2026-12-14 (Claude Code 2.1.335): a correction of $0.051 announced at $0.268.
        let result = |usd| Some(RunResult { total_cost_usd: usd, ..Default::default() });
        let resumed = RunOutcome { result: result(0.268), streamed_cost_usd: 0.051, resumed: true, ..Default::default() };
        assert_eq!(resumed.cost_usd(), 0.051);
        assert_eq!(RunOutcome { resumed: false, ..resumed.clone() }.cost_usd(), 0.268);
        // Older versions announce the run alone; an estimate never goes above what is announced.
        assert_eq!(RunOutcome { result: result(0.05), ..resumed.clone() }.cost_usd(), 0.05);
        assert_eq!(RunOutcome { streamed_cost_usd: 0.0, ..resumed }.cost_usd(), 0.268);
    }

    #[test]
    fn streamed_output_is_counted_once_per_message() {
        let mut streaming = HashMap::new();
        let mut t = UsageTracker::default();
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"claude-sonnet-5","usage":{"input_tokens":1000,"output_tokens":1}}}}"#,
            // Claude Code repeats the message before its end, with the partial output count.
            r#"{"type":"assistant","message":{"id":"m1","model":"claude-sonnet-5","content":[],"usage":{"input_tokens":1000,"output_tokens":1}}}"#,
            r#"{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":5000}}}"#,
            // A subagent's message runs at the same time: it must not be mixed up.
            r#"{"type":"stream_event","parent_tool_use_id":"tu1","event":{"type":"message_start","message":{"id":"s1","model":"claude-haiku-4-5","usage":{"input_tokens":10,"output_tokens":1}}}}"#,
            r#"{"type":"stream_event","parent_tool_use_id":"tu1","event":{"type":"message_delta","usage":{"output_tokens":70}}}"#,
        ];
        for ev in lines.iter().flat_map(|l| parse_line(l)) {
            if let Some(Event::Usage { message_id, model, usage }) = complete_usage(ev, &mut streaming) {
                t.record(&message_id, model.as_deref(), &usage);
            }
        }
        assert_eq!(t.total().output_tokens, 5070);
        assert_eq!(t.total().input_tokens, 1010);
        let orphan = parse_line(r#"{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":9}}}"#).remove(0);
        assert!(complete_usage(orphan, &mut HashMap::new()).is_none());
    }

    #[test]
    fn tracker_counts_each_message_once() {
        let mut t = UsageTracker::default();
        let u = TokenUsage { input_tokens: 1000, output_tokens: 100, ..Default::default() };
        t.record("m1", Some("claude-sonnet-5-5"), &u);
        t.record("m1", Some("claude-sonnet-5-5"), &u);
        t.record("m2", Some("claude-sonnet-5-5"), &u);
        assert_eq!(t.total().input_tokens, 2000);
        let cost = t.cost_usd("sonnet");
        // 2000 in * $2/M + 200 out * $10/M = 0.004 + 0.002
        assert!((cost - 0.006).abs() < 1e-9, "{cost}");
    }

    #[test]
    fn long_prompt_rates_apply_per_request_not_to_the_total() {
        let mut t = UsageTracker::default();
        let u = TokenUsage { input_tokens: 80_000, ..Default::default() };
        t.record("m1", Some("claude-haiku-5-5"), &u);
        t.record("m2", Some("claude-haiku-5-5"), &u);
        assert!((t.cost_usd("haiku") - 0.016).abs() < 1e-9);
        t.record("m3", Some("claude-haiku-5-5"), &TokenUsage { input_tokens: 200_000, ..Default::default() });
        assert!((t.cost_usd("haiku") - 0.116).abs() < 1e-9);
    }

    #[test]
    fn api_key_mode_requires_a_key() {
        assert!(matches!(Runner::new("claude".into(), ConnectionMode::ApiKey, None), Err(Error::NoApiKey)));
        assert!(Runner::new("claude".into(), ConnectionMode::Subscription, None).is_ok());
    }
}
