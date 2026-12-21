//! Parser for `claude -p --output-format stream-json --verbose`.
//! Lenient by design: unknown event types never break a run.

use crate::redact::redact;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    /// Part of `cache_creation_input_tokens` written for one hour (billed 2x input, not 1.25x).
    #[serde(default)]
    pub cache_creation_1h_input_tokens: u64,
}

impl TokenUsage {
    pub fn from_value(v: &Value) -> Self {
        let g = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        TokenUsage {
            input_tokens: g("input_tokens"),
            output_tokens: g("output_tokens"),
            cache_creation_input_tokens: g("cache_creation_input_tokens"),
            cache_read_input_tokens: g("cache_read_input_tokens"),
            cache_creation_1h_input_tokens: v.pointer("/cache_creation/ephemeral_1h_input_tokens").and_then(Value::as_u64).unwrap_or(0),
        }
    }
    pub fn add(&mut self, o: &TokenUsage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_creation_input_tokens += o.cache_creation_input_tokens;
        self.cache_read_input_tokens += o.cache_read_input_tokens;
        self.cache_creation_1h_input_tokens += o.cache_creation_1h_input_tokens;
    }
    /// Field-wise maximum (stream events may repeat a message's usage).
    pub fn max(&self, o: &TokenUsage) -> TokenUsage {
        TokenUsage {
            input_tokens: self.input_tokens.max(o.input_tokens),
            output_tokens: self.output_tokens.max(o.output_tokens),
            cache_creation_input_tokens: self.cache_creation_input_tokens.max(o.cache_creation_input_tokens),
            cache_read_input_tokens: self.cache_read_input_tokens.max(o.cache_read_input_tokens),
            cache_creation_1h_input_tokens: self.cache_creation_1h_input_tokens.max(o.cache_creation_1h_input_tokens),
        }
    }
    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PermissionDenial {
    pub tool_name: String,
    pub summary: String,
}

/// One usage window as Claude Code reports it (`unifiedWindows`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WindowInfo {
    /// "five_hour", "seven_day"...
    pub kind: String,
    /// 0..1
    pub utilization: f64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

/// Subscription rate-limit state reported by Claude Code (`rate_limit_event`).
/// Observed on 2.1.220: status + window + reset time; no usage percentage while "allowed".
/// On 2.1.335 every event also carries `unifiedWindows`: the use of the 5-hour window and of
/// the week, each with its reset time (seen 2026-12-07).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RateLimitInfo {
    /// "allowed", "allowed_warning" or "rejected".
    pub status: String,
    /// "five_hour", "seven_day"...
    pub limit_type: Option<String>,
    /// Unix seconds.
    pub resets_at: Option<i64>,
    /// 0..1 when the CLI provides it.
    pub utilization: Option<f64>,
    pub using_overage: bool,
    #[serde(default)]
    pub windows: Vec<WindowInfo>,
}

impl RateLimitInfo {
    pub fn from_value(v: &Value) -> Self {
        let i = v.get("rate_limit_info").unwrap_or(v);
        RateLimitInfo {
            status: s(i, "status"),
            limit_type: opt_s(i, "rateLimitType"),
            resets_at: i.get("resetsAt").and_then(Value::as_i64),
            utilization: i.get("utilization").and_then(Value::as_f64),
            using_overage: i.get("isUsingOverage").and_then(Value::as_bool).unwrap_or(false),
            windows: windows(i),
        }
    }
    /// The window of that kind: from `unifiedWindows`, else the event's own window when it
    /// gives a utilization.
    pub fn window(&self, kind: &str) -> Option<WindowInfo> {
        self.windows.iter().find(|w| w.kind == kind).cloned().or_else(|| {
            (self.limit_type.as_deref() == Some(kind))
                .then_some(self.utilization)
                .flatten()
                .map(|u| WindowInfo { kind: kind.into(), utilization: u, resets_at: self.resets_at })
        })
    }
    pub fn is_rejected(&self) -> bool {
        self.status == "rejected"
    }
}

fn windows(i: &Value) -> Vec<WindowInfo> {
    let Some(map) = i.get("unifiedWindows").and_then(Value::as_object) else { return Vec::new() };
    let mut v: Vec<WindowInfo> = map
        .iter()
        .filter_map(|(k, w)| {
            Some(WindowInfo { kind: k.clone(), utilization: w.get("utilization")?.as_f64()?, resets_at: w.get("resetsAt").and_then(Value::as_i64) })
        })
        .collect();
    v.sort_by(|a, b| a.kind.cmp(&b.kind));
    v
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RunResult {
    pub is_error: bool,
    pub subtype: String,
    pub text: String,
    pub total_cost_usd: f64,
    pub num_turns: u32,
    pub session_id: String,
    pub duration_ms: u64,
    pub terminal_reason: Option<String>,
    pub structured_output: Option<Value>,
    pub permission_denials: Vec<PermissionDenial>,
    pub usage: TokenUsage,
    /// What went wrong, for the failures that come without a text.
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Init {
        session_id: String,
        model: String,
        version: Option<String>,
        permission_mode: Option<String>,
        api_key_source: Option<String>,
    },
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        summary: String,
    },
    ToolResult {
        tool_use_id: String,
        is_error: bool,
    },
    Usage {
        message_id: String,
        model: Option<String>,
        usage: TokenUsage,
    },
    /// Usage of a message being streamed (`--include-partial-messages`). The start names the
    /// message, the end only carries the totals: the runner turns both into `Usage`.
    PartialUsage {
        /// Set for a subagent's messages.
        parent: Option<String>,
        /// (id, model), on the start only.
        message: Option<(String, Option<String>)>,
        usage: TokenUsage,
    },
    ApiError {
        code: String,
        message: String,
    },
    Retry {
        reason: String,
    },
    RateLimit {
        info: RateLimitInfo,
    },
    Result {
        result: RunResult,
    },
    /// Claude Code's own reading of the turn that just ended: it waits on the person (a
    /// question, a missing fact). Only when it says so.
    NeedsPerson {
        detail: String,
    },
    /// Added by Baguette: close to the cap, the run goes on with a cheaper model.
    ModelSwitched {
        model: String,
    },
    Other {
        raw_type: String,
    },
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn opt_s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut t: String = text.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// Short, redacted, human-readable summary of a tool call (shown live in the UI).
pub fn summarize_tool_input(name: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let raw = match name {
        "Bash" | "PowerShell" => field("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => field("file_path"),
        "Glob" | "Grep" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        _ => String::new(),
    };
    truncate(&redact(&raw), 200)
}

pub fn parse_line(line: &str) -> Vec<Event> {
    let line = line.trim();
    if line.is_empty() {
        return vec![];
    }
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return vec![Event::Other { raw_type: "unparsable".into() }],
    };
    let ty = v.get("type").and_then(Value::as_str).unwrap_or_default();
    let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or_default();
    match ty {
        "system" => match subtype {
            "init" => vec![Event::Init {
                session_id: s(&v, "session_id"),
                model: s(&v, "model"),
                version: opt_s(&v, "claude_code_version"),
                permission_mode: opt_s(&v, "permissionMode"),
                api_key_source: opt_s(&v, "apiKeySource"),
            }],
            "api_retry" => vec![Event::Retry {
                reason: v.get("error").map(|e| truncate(&redact(&e.to_string()), 200)).unwrap_or_default(),
            }],
            st if st.contains("rate_limit") => vec![Event::RateLimit { info: RateLimitInfo::from_value(&v) }],
            "post_turn_summary" if s(&v, "status_category") == "blocked" => {
                let detail = opt_s(&v, "needs_action").or_else(|| opt_s(&v, "status_detail")).unwrap_or_default();
                if detail.trim().is_empty() {
                    vec![Event::Other { raw_type: "system/post_turn_summary".into() }]
                } else {
                    vec![Event::NeedsPerson { detail: truncate(&redact(detail.trim()), 600) }]
                }
            }
            other => vec![Event::Other { raw_type: format!("system/{other}") }],
        },
        "assistant" => parse_assistant(&v),
        "stream_event" => parse_partial(&v).into_iter().collect(),
        "user" => parse_user(&v),
        "result" => vec![Event::Result { result: parse_result(&v) }],
        t if t.contains("rate_limit") => vec![Event::RateLimit { info: RateLimitInfo::from_value(&v) }],
        t => vec![Event::Other { raw_type: t.to_string() }],
    }
}

fn parse_assistant(v: &Value) -> Vec<Event> {
    let msg = v.get("message").cloned().unwrap_or(Value::Null);
    let blocks = msg.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
    let first_text = blocks
        .iter()
        .find_map(|b| (b.get("type").and_then(Value::as_str) == Some("text")).then(|| s(b, "text")))
        .unwrap_or_default();

    if let Some(code) = v.get("error").and_then(Value::as_str) {
        return vec![Event::ApiError { code: code.to_string(), message: truncate(&redact(&first_text), 500) }];
    }

    let mut out = Vec::new();
    for b in &blocks {
        match b.get("type").and_then(Value::as_str) {
            Some("text") => {
                let t = s(b, "text");
                if !t.trim().is_empty() {
                    out.push(Event::Text { text: redact(&t).into_owned() });
                }
            }
            Some("tool_use") => {
                let name = s(b, "name");
                let input = b.get("input").cloned().unwrap_or(Value::Null);
                out.push(Event::ToolUse { id: s(b, "id"), summary: summarize_tool_input(&name, &input), name });
            }
            _ => {}
        }
    }
    let model = opt_s(&msg, "model");
    if let Some(u) = msg.get("usage") {
        if model.as_deref() != Some("<synthetic>") {
            out.push(Event::Usage { message_id: s(&msg, "id"), model, usage: TokenUsage::from_value(u) });
        }
    }
    out
}

/// Only the start and the end of a streamed message carry usage; every other chunk is ignored.
fn parse_partial(v: &Value) -> Option<Event> {
    let ev = v.get("event")?;
    let parent = opt_s(v, "parent_tool_use_id");
    match ev.get("type").and_then(Value::as_str)? {
        "message_start" => {
            let msg = ev.get("message")?;
            Some(Event::PartialUsage { parent, message: Some((s(msg, "id"), opt_s(msg, "model"))), usage: TokenUsage::from_value(msg.get("usage")?) })
        }
        "message_delta" => Some(Event::PartialUsage { parent, message: None, usage: TokenUsage::from_value(ev.get("usage")?) }),
        _ => None,
    }
}

fn parse_user(v: &Value) -> Vec<Event> {
    let blocks = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .map(|b| Event::ToolResult {
            tool_use_id: s(b, "tool_use_id"),
            is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect()
}

fn parse_result(v: &Value) -> RunResult {
    let denials = v
        .get("permission_denials")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|d| {
                    let name = s(d, "tool_name");
                    let input = d.get("tool_input").cloned().unwrap_or(Value::Null);
                    PermissionDenial { summary: summarize_tool_input(&name, &input), tool_name: name }
                })
                .collect()
        })
        .unwrap_or_default();
    RunResult {
        is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        subtype: s(v, "subtype"),
        text: redact(&s(v, "result")).into_owned(),
        total_cost_usd: v.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0),
        num_turns: v.get("num_turns").and_then(Value::as_u64).unwrap_or(0) as u32,
        session_id: s(v, "session_id"),
        duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        terminal_reason: opt_s(v, "terminal_reason"),
        structured_output: v.get("structured_output").filter(|x| !x.is_null()).cloned(),
        permission_denials: denials,
        usage: v.get("usage").map(TokenUsage::from_value).unwrap_or_default(),
        errors: v
            .get("errors")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(Value::as_str).take(5).map(|e| truncate(&redact(e), 300)).collect())
            .unwrap_or_default(),
    }
}

/// The sentence shown when Claude Code tries a request again: its sign-in being renewed (an expired
/// or revoked key, refused with 401) is not a connection problem.
pub fn retry_key(reason: &str) -> &'static str {
    let r = reason.to_ascii_lowercase();
    if r.contains("401") || r.contains("authentication_error") || r.contains("oauth") {
        "event.retryingSignIn"
    } else {
        "event.retrying"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_being_renewed_is_not_a_connection_problem() {
        let r = r#"{"message":"401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"OAuth access token has been revoked.\"}}"}"#;
        assert_eq!(retry_key(r), "event.retryingSignIn");
        assert_eq!(retry_key("529 overloaded_error"), "event.retrying");
        assert_eq!(retry_key(""), "event.retrying");
    }

    // Lines captured from Claude Code 2.1.220 (spike, 2026-11-24).
    const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"C:\\x","session_id":"f2190052-40f9-48b4-bd21-0abe16dacfc3","tools":[],"mcp_servers":[],"model":"claude-haiku-4-5-20251001","permissionMode":"default","apiKeySource":"none","claude_code_version":"2.1.220","output_style":"default"}"#;
    const AUTH_ERR: &str = r#"{"type":"assistant","message":{"id":"1d9b","model":"<synthetic>","role":"assistant","usage":{"input_tokens":0,"output_tokens":0},"content":[{"type":"text","text":"Failed to authenticate: OAuth session expired and could not be refreshed"}]},"session_id":"f219","error":"authentication_failed","is_api_error_message":true}"#;
    const RESULT_ERR: &str = r#"{"is_error":true,"duration_api_ms":0,"num_turns":1,"stop_reason":"stop_sequence","session_id":"f219","total_cost_usd":0,"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0},"modelUsage":{},"permission_denials":[],"terminal_reason":"api_error","subtype":"success","result":"Failed to authenticate: OAuth session expired and could not be refreshed","type":"result","duration_ms":175}"#;

    #[test]
    fn streamed_chunks_only_give_usage() {
        let start = r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"claude-sonnet-5","usage":{"input_tokens":3,"output_tokens":1,"cache_creation_input_tokens":900,"cache_creation":{"ephemeral_5m_input_tokens":100,"ephemeral_1h_input_tokens":800}}}},"parent_tool_use_id":null}"#;
        let Event::PartialUsage { parent, message, usage } = &parse_line(start)[0] else { panic!() };
        assert!(parent.is_none());
        assert_eq!(message.as_ref().unwrap().0, "m1");
        assert_eq!((usage.cache_creation_input_tokens, usage.cache_creation_1h_input_tokens), (900, 800));
        let end = r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4200}},"parent_tool_use_id":null}"#;
        assert!(matches!(&parse_line(end)[0], Event::PartialUsage { message: None, usage, .. } if usage.output_tokens == 4200));
        let chunk = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}}"#;
        assert!(parse_line(chunk).is_empty(), "chunks never reach the interface");
    }

    #[test]
    fn a_turn_that_waits_on_the_person_is_seen() {
        let blocked = r#"{"type":"system","subtype":"post_turn_summary","summarizes_uuid":"2eb6","status_category":"blocked","status_detail":"So I'll ask directly: which color do you prefer, Red or Blue?","needs_action":"Which color do you prefer, Red or Blue?","uuid":"916d","session_id":"458b"}"#;
        assert_eq!(parse_line(blocked), vec![Event::NeedsPerson { detail: "Which color do you prefer, Red or Blue?".into() }]);
        let done = r#"{"type":"system","subtype":"post_turn_summary","status_category":"done","status_detail":"Finished","uuid":"1"}"#;
        assert!(matches!(&parse_line(done)[0], Event::Other { .. }));
    }

    #[test]
    fn parses_real_init() {
        let ev = parse_line(INIT);
        assert_eq!(
            ev,
            vec![Event::Init {
                session_id: "f2190052-40f9-48b4-bd21-0abe16dacfc3".into(),
                model: "claude-haiku-4-5-20251001".into(),
                version: Some("2.1.220".into()),
                permission_mode: Some("default".into()),
                api_key_source: Some("none".into()),
            }]
        );
    }

    #[test]
    fn parses_real_auth_error() {
        let ev = parse_line(AUTH_ERR);
        assert!(matches!(&ev[..], [Event::ApiError { code, .. }] if code == "authentication_failed"));
    }

    #[test]
    fn result_error_detected_even_with_success_subtype() {
        let ev = parse_line(RESULT_ERR);
        let Event::Result { result } = &ev[0] else { panic!("not a result") };
        assert!(result.is_error);
        assert_eq!(result.terminal_reason.as_deref(), Some("api_error"));
        assert_eq!(result.num_turns, 1);
    }

    #[test]
    fn a_failure_without_text_still_lists_its_errors() {
        let line = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":3,"errors":["ECONNRESET with key sk-ant-api03-abcdefghijklmnop",7,"no reply"]}"#;
        let Event::Result { result } = &parse_line(line)[0] else { panic!("not a result") };
        assert_eq!(result.errors.len(), 2);
        assert!(result.errors[0].starts_with("ECONNRESET") && !result.errors[0].contains("sk-ant-api03"), "{:?}", result.errors);
        // Results stored before this field existed.
        let mut old = serde_json::to_value(result).unwrap();
        old.as_object_mut().unwrap().remove("errors");
        assert!(serde_json::from_value::<RunResult>(old).unwrap().errors.is_empty());
    }

    #[test]
    fn assistant_with_tools_and_usage() {
        let line = r#"{"type":"assistant","message":{"id":"m1","model":"claude-sonnet-5-5","content":[{"type":"text","text":"Reading the file"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"export ANTHROPIC_API_KEY=sk-ant-api03-abcdefghijklmnop && npm test"}}],"usage":{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":300,"cache_creation_input_tokens":40}}}"#;
        let ev = parse_line(line);
        assert_eq!(ev.len(), 3);
        let Event::ToolUse { summary, name, .. } = &ev[1] else { panic!() };
        assert_eq!(name, "Bash");
        assert!(!summary.contains("sk-ant-api03"), "tool summaries are redacted");
        let Event::Usage { usage, .. } = &ev[2] else { panic!() };
        assert_eq!(usage.total(), 370);
    }

    #[test]
    fn unknown_and_broken_lines_do_not_fail() {
        assert_eq!(parse_line("not json"), vec![Event::Other { raw_type: "unparsable".into() }]);
        assert_eq!(parse_line(r#"{"type":"some_future_event"}"#), vec![Event::Other { raw_type: "some_future_event".into() }]);
        assert!(parse_line("   ").is_empty());
    }

    #[test]
    fn unified_windows_give_the_week() {
        // Claude Code 2.1.335, 2026-12-07 (ids shortened).
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1796676000,"rateLimitType":"five_hour","utilization":0.9,"overageStatus":"rejected","isUsingOverage":false,"surpassedThreshold":0.9,"unifiedWindows":{"five_hour":{"utilization":0.9,"resetsAt":1796676000,"status":"allowed_warning","surpassedThreshold":0.9},"seven_day":{"utilization":0.52,"resetsAt":1797188400,"status":"allowed"}},"overageEnabled":false},"uuid":"f5d7","session_id":"a4e0"}"#;
        let Event::RateLimit { info } = &parse_line(line)[0] else { panic!("not a rate limit") };
        assert_eq!(info.window("seven_day"), Some(WindowInfo { kind: "seven_day".into(), utilization: 0.52, resets_at: Some(1797188400) }));
        assert_eq!(info.window("five_hour").map(|w| w.utilization), Some(0.9));
        // Older events: only the event's own window, when it has a utilization.
        let old = RateLimitInfo { status: "allowed_warning".into(), limit_type: Some("seven_day".into()), resets_at: Some(5), utilization: Some(0.5), ..Default::default() };
        assert_eq!(old.window("seven_day").map(|w| w.utilization), Some(0.5));
        assert_eq!(old.window("five_hour"), None);
    }

    #[test]
    fn real_rate_limit_event() {
        // Captured from Claude Code 2.1.220 on a Pro subscription.
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1795558200,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false},"uuid":"70f7","session_id":"89d1"}"#;
        let Event::RateLimit { info } = &parse_line(line)[0] else { panic!("not a rate limit event") };
        assert_eq!(info.status, "allowed");
        assert_eq!(info.limit_type.as_deref(), Some("five_hour"));
        assert_eq!(info.resets_at, Some(1795558200));
        assert!(!info.is_rejected());
        assert_eq!(info.utilization, None);
    }

    #[test]
    fn whole_real_grill_stream() {
        let raw = include_str!("../../../fake-claude/fixtures/grill-real.jsonl");
        let events: Vec<Event> = raw.lines().flat_map(parse_line).collect();
        assert!(matches!(events.first(), Some(Event::Init { model, .. }) if model.starts_with("claude-haiku")));
        let Some(Event::Result { result }) = events.iter().rev().find(|e| matches!(e, Event::Result { .. })) else { panic!("no result") };
        assert!(!result.is_error);
        let so = result.structured_output.as_ref().expect("structured output");
        assert_eq!(so["questions"].as_array().map(|a| a.len()), Some(4));
        assert!(result.total_cost_usd > 0.0);
    }

    #[test]
    fn denials_are_summarized() {
        let line = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","total_cost_usd":0.12,"num_turns":3,"session_id":"s","permission_denials":[{"tool_name":"Bash","tool_use_id":"x","tool_input":{"command":"git push origin main"}}],"structured_output":{"a":1}}"#;
        let Event::Result { result } = &parse_line(line)[0] else { panic!() };
        assert_eq!(result.permission_denials, vec![PermissionDenial { tool_name: "Bash".into(), summary: "git push origin main".into() }]);
        assert_eq!(result.structured_output, Some(serde_json::json!({"a":1})));
        assert!((result.total_cost_usd - 0.12).abs() < 1e-9);
    }
}
