//! Short structured calls (grill, brief, judge) through the same official CLI.

use crate::claude::batch;
use crate::claude::{Control, Effort, Event, Invocation, PermissionMode, RunOutcome, Runner};
use crate::Error;
use serde_json::Value;
use std::path::Path;
use tokio::sync::watch;

pub struct StructuredCall<'a> {
    pub prompt: String,
    pub schema: Value,
    pub model: &'a str,
    pub effort: Effort,
    pub cwd: &'a Path,
    /// Allow Read/Glob/Grep (for the judge). Otherwise no tool at all.
    pub read_only_tools: bool,
    pub max_turns: u32,
    /// Extra folders the call may read (screenshots for the judge).
    pub extra_dirs: Vec<std::path::PathBuf>,
    /// Hard stop, for the calls that can open files as long as they like.
    pub max_budget_usd: Option<f64>,
    /// The person is in no hurry: deferred when possible (no tools, see `claude::batch`).
    pub deferred: bool,
}

/// Turns of a call without tools: it has nothing to do but answer, the others are there for an
/// answer that does not fit the schema.
pub const ANSWER_TURNS: u32 = 8;

/// A helper call that gave no answer, and what it spent all the same.
#[derive(Debug)]
pub struct Failure {
    pub error: Error,
    pub spent: Option<Box<RunOutcome>>,
    /// Cut by its own limit (money or turns): it was working, but for too long.
    pub at_limit: bool,
}

impl From<Failure> for Error {
    fn from(f: Failure) -> Error {
        f.error
    }
}

/// Short system prompt for helper calls. Measured on 2026-11-24 (Claude Code 2.1.220):
/// replacing the default prompt and skipping the user's skills/plugins (`--safe-mode`)
/// made brief and judge calls 3-4x cheaper with the same results.
pub const HELPER_SYSTEM_PROMPT: &str = "You are a precise assistant inside a desktop app that prepares and checks work done by Claude Code. Follow the instructions in the user message and answer only through the structured output.";

pub fn invocation(call: &StructuredCall<'_>) -> Invocation {
    let mut inv = Invocation::new(call.prompt.clone(), call.cwd);
    inv.model = Some(call.model.to_string());
    inv.effort = Some(call.effort);
    inv.json_schema = Some(call.schema.clone());
    inv.persist_session = false;
    inv.short_cache = true;
    inv.max_turns = Some(call.max_turns);
    inv.permission_mode = Some(PermissionMode::DontAsk);
    inv.safe_mode = true;
    inv.system_prompt = Some(HELPER_SYSTEM_PROMPT.to_string());
    inv.add_dirs = call.extra_dirs.clone();
    inv.max_budget_usd = call.max_budget_usd;
    if call.read_only_tools {
        let ro: Vec<String> = ["Read", "Glob", "Grep"].iter().map(|s| s.to_string()).collect();
        inv.tools = Some(ro.clone());
        inv.allowed_tools = ro;
    } else {
        inv.tools = Some(vec![]);
    }
    inv
}

pub fn map_api_error(code: &str) -> Error {
    match code {
        "authentication_failed" | "oauth_org_not_allowed" | "invalid_api_key" => Error::NotSignedIn,
        other => Error::Claude(other.to_string()),
    }
}

/// Why there is no answer, and what can be done about it.
enum NoAnswer {
    /// Signed out, usage limit, stopped by the user: trying again would change nothing.
    Final(Error),
    /// Cut by its own limit.
    Limit(Error),
    /// Claude Code failed: worth a second try.
    Again(Error),
}

/// What is known of a failure. Claude Code may leave every text empty: the kind of failure, the
/// number of turns and the exit code are then all there is.
fn describe(o: &RunOutcome) -> String {
    let cut = |s: &str| s.trim().chars().take(300).collect::<String>();
    let Some(r) = &o.result else {
        return format!("no result (exit code {:?}) {}", o.exit_code, cut(&o.stderr_tail));
    };
    let said = [cut(&r.text), cut(&r.errors.join("; ")), cut(&o.stderr_tail)].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    let kind = [Some(r.subtype.as_str()), r.terminal_reason.as_deref()].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    format!("{said} [{kind}, {} turns, exit code {:?}]", r.num_turns, o.exit_code).trim().to_string()
}

fn answer(o: &RunOutcome, tools: bool) -> std::result::Result<Value, NoAnswer> {
    if let Some(code) = &o.api_error {
        return Err(NoAnswer::Final(map_api_error(code)));
    }
    if o.stopped.is_some() {
        return Err(NoAnswer::Final(Error::Claude("stopped".into())));
    }
    let Some(r) = &o.result else { return Err(NoAnswer::Again(Error::Claude(describe(o)))) };
    // Before 2.1.290, Claude Code says "error" when the connection drops after the answer arrived.
    if let Some(v) = &r.structured_output {
        return Ok(v.clone());
    }
    if r.is_error {
        let e = Error::Claude(describe(o));
        return Err(match r.subtype.as_str() {
            "error_max_budget_usd" => NoAnswer::Limit(e),
            "error_max_turns" if tools => NoAnswer::Limit(e),
            _ => NoAnswer::Again(e),
        });
    }
    extract_json(&r.text).ok_or_else(|| NoAnswer::Again(Error::BadStructuredOutput(r.text.chars().take(200).collect())))
}

/// Steps kept in a report: enough to see why a call was long.
const MAX_STEPS: usize = 60;

/// The call as a deferred request. None when it cannot be one: not asked for, tools needed, or
/// deferred requests not available.
pub async fn deferred(runner: &Runner, call: &StructuredCall<'_>, cancel: watch::Receiver<bool>) -> Option<batch::Answer> {
    let b = runner.batch.as_ref().filter(|_| call.deferred && !call.read_only_tools)?;
    let req = batch::Request { model: call.model, system: HELPER_SYSTEM_PROMPT, prompt: &call.prompt, effort: call.effort, schema: Some(&call.schema) };
    Some(b.ask(&req, cancel).await)
}

/// Runs the call and returns the JSON answer plus the run outcome (for cost accounting). A call
/// that Claude Code itself failed is tried once more: the series of 2026-12-01 lost a whole task
/// to one of them, which had left an empty message and cost next to nothing.
pub async fn structured(runner: &Runner, call: StructuredCall<'_>, cancel: watch::Receiver<bool>) -> std::result::Result<(Value, RunOutcome), Failure> {
    let mut inv = invocation(&call);
    let mut earlier: Option<RunOutcome> = None;
    // A deferred request that gave nothing is no first try: Claude Code keeps its two.
    let mut lost: Option<RunOutcome> = None;
    match deferred(runner, &call, cancel.clone()).await {
        Some(batch::Answer::Done(o)) => {
            if let Some(v) = o.result.as_ref().and_then(|r| r.structured_output.clone()) {
                return Ok((v, *o));
            }
            lost = Some(*o);
        }
        Some(batch::Answer::Direct(o)) => lost = o.map(|o| *o),
        Some(batch::Answer::Cancelled(o)) => return Err(Failure { error: Error::Claude("stopped".into()), spent: Some(o), at_limit: false }),
        None => {}
    }
    loop {
        let mut steps: Vec<String> = Vec::new();
        let ran = runner
            .run(&inv, cancel.clone(), |ev| {
                if let Event::ToolUse { name, summary, .. } = ev {
                    if name != "StructuredOutput" && steps.len() < MAX_STEPS {
                        steps.push(format!("{name} {summary}").trim().to_string());
                    }
                }
                Control::Continue
            })
            .await;
        let mut outcome = match ran {
            Ok(o) => o,
            Err(error) => return Err(Failure { error, spent: earlier.or(lost).map(Box::new), at_limit: false }),
        };
        outcome.steps = steps;
        let first = earlier.is_none();
        if let Some(e) = earlier.take() {
            outcome.add_earlier(&e);
        }
        if let Some(l) = lost.take() {
            outcome.add_earlier(&l);
        }
        let (error, at_limit) = match answer(&outcome, call.read_only_tools) {
            Ok(v) => return Ok((v, outcome)),
            Err(NoAnswer::Again(_)) if first => {
                if let Some(b) = call.max_budget_usd {
                    inv.max_budget_usd = Some((b - outcome.cost_usd()).max(b / 4.0));
                }
                earlier = Some(outcome);
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                continue;
            }
            Err(NoAnswer::Limit(e)) => (e, true),
            Err(NoAnswer::Final(e) | NoAnswer::Again(e)) => (e, false),
        };
        return Err(Failure { error, spent: Some(Box::new(outcome)), at_limit });
    }
}

/// Accepts raw JSON, a fenced ```json block, or the outermost {...} in free text.
pub fn extract_json(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    if let Some(start) = t.find("```") {
        let rest = &t[start + 3..];
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        if let Some(end) = rest.find("```") {
            if let Ok(v) = serde_json::from_str::<Value>(rest[..end].trim()) {
                return Some(v);
            }
        }
    }
    let (a, b) = (t.find('{')?, t.rfind('}')?);
    (a < b).then(|| serde_json::from_str::<Value>(&t[a..=b]).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_in_many_shapes() {
        assert_eq!(extract_json(r#"{"a":1}"#), Some(serde_json::json!({"a":1})));
        assert_eq!(extract_json("Here:\n```json\n{\"a\":2}\n```\nbye"), Some(serde_json::json!({"a":2})));
        assert_eq!(extract_json("text {\"a\":3} more"), Some(serde_json::json!({"a":3})));
        assert_eq!(extract_json("nothing"), None);
    }

    fn failed(subtype: &str, text: &str, structured_output: Option<Value>) -> RunOutcome {
        let result = crate::claude::RunResult { is_error: true, subtype: subtype.into(), text: text.into(), num_turns: 3, total_cost_usd: 0.02, structured_output, ..Default::default() };
        RunOutcome { result: Some(result), exit_code: Some(1), ..Default::default() }
    }

    #[test]
    fn a_failure_always_says_something() {
        assert_eq!(describe(&failed("error_during_execution", "", None)), "[error_during_execution, 3 turns, exit code Some(1)]");
        assert_eq!(describe(&failed("success", " Overloaded ", None)), "Overloaded [success, 3 turns, exit code Some(1)]");
        let mut o = failed("error_during_execution", "", None);
        o.stderr_tail = "socket hang up\n".into();
        assert!(describe(&o).starts_with("socket hang up ["));
        o.result.as_mut().unwrap().errors = vec!["ECONNRESET".into(), "no reply".into()];
        assert!(describe(&o).starts_with("ECONNRESET; no reply ["), "what Claude Code says comes before its log");
        assert!(describe(&RunOutcome::default()).starts_with("no result (exit code None)"));
    }

    #[test]
    fn what_is_worth_a_second_try() {
        let again = |o: &RunOutcome, tools| matches!(answer(o, tools), Err(NoAnswer::Again(_)));
        let limit = |o: &RunOutcome, tools| matches!(answer(o, tools), Err(NoAnswer::Limit(_)));
        let over = |o: &RunOutcome| matches!(answer(o, true), Err(NoAnswer::Final(_)));
        assert!(again(&failed("error_during_execution", "", None), true));
        assert!(again(&failed("error_max_turns", "", None), false), "without tools there is nothing to be long about");
        assert!(limit(&failed("error_max_turns", "", None), true) && limit(&failed("error_max_budget_usd", "", None), false));
        assert!(again(&RunOutcome::default(), true), "no result at all");
        assert!(over(&RunOutcome { api_error: Some("rate_limit".into()), ..Default::default() }));
        assert!(over(&RunOutcome { stopped: Some(crate::claude::StopReason::Cancelled), ..Default::default() }));
        let mut unreadable = failed("success", "I think so", None);
        unreadable.result.as_mut().unwrap().is_error = false;
        assert!(again(&unreadable, true));
        assert_eq!(answer(&failed("success", "", Some(serde_json::json!({"ready": true}))), false).ok(), Some(serde_json::json!({"ready": true})), "the answer arrived before the error");
    }

    #[test]
    fn a_second_try_counts_the_first() {
        let mut second = failed("success", "", Some(serde_json::json!({})));
        second.first_cache_read = 9000;
        let mut first = failed("error_during_execution", "", None);
        first.usage.input_tokens = 100;
        first.result.as_mut().unwrap().usage.input_tokens = 100;
        first.first_cache_read = 40;
        first.steps = vec!["Read a".into()];
        second.steps = vec!["Read b".into()];
        second.add_earlier(&first);
        assert!((second.cost_usd() - 0.04).abs() < 1e-9 && second.total_usage().input_tokens == 100);
        assert_eq!(second.first_cache_read, 40, "the second try reads what the first wrote: that is no older cache");
        assert_eq!(second.steps, ["Read a", "Read b"]);
        let mut nothing = RunOutcome::default();
        nothing.add_earlier(&first);
        assert!((nothing.cost_usd() - 0.02).abs() < 1e-9, "a try without any result does not forget the money of the first");
    }

    #[test]
    fn helper_calls_have_no_write_tools() {
        let call = StructuredCall {
            prompt: "p".into(),
            schema: serde_json::json!({}),
            model: "haiku",
            effort: Effort::Low,
            cwd: Path::new("."),
            read_only_tools: false,
            max_turns: 3,
            extra_dirs: vec![],
            max_budget_usd: None,
            deferred: false,
        };
        let inv = invocation(&call);
        assert_eq!(inv.tools, Some(vec![]));
        assert!(!inv.persist_session);
        assert!(inv.safe_mode, "helper calls skip the user's plugins (cost)");
        assert!(inv.args().contains(&"--system-prompt".to_string()));
        assert!(!inv.args().contains(&"--max-budget-usd".to_string()));
        let judge = invocation(&StructuredCall { read_only_tools: true, max_budget_usd: Some(0.15), ..call });
        assert!(judge.args().windows(2).any(|w| w == ["--max-budget-usd", "0.1500"]), "{:?}", judge.args());
        let tools = judge.tools.unwrap();
        assert!(tools.iter().all(|t| ["Read", "Glob", "Grep"].contains(&t.as_str())));
    }
}
