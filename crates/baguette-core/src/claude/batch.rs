//! Deferred requests: the Message Batches API, half the price of a normal request, answered when
//! Anthropic has room (most of the time within the hour, 24 hours at most).
//!
//! The only place where Baguette talks to the API itself instead of going through Claude Code,
//! which has no such mode (2.1.335). So, on purpose:
//! - API-key mode only: a batch belongs to the person's own API account, a subscription has none;
//! - only calls that need no tool and no second message: work done in many small steps would
//!   wait at each step, and cost more for want of a shared cache;
//! - never required: any trouble, or a wait that is too long, and the call goes out normally.
//!
//! Format read in the official documentation on 2026-12-14 (API version 2026-10-21).

use super::command::Effort;
use super::runner::{RunOutcome, StopReason};
use super::stream::{RunResult, TokenUsage};
use crate::secrets::Secret;
use crate::{pricing, Error, Result};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

const HOST: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";
const BATCHES: &str = "/v1/messages/batches";
/// Batches hold many requests; Baguette sends one at a time.
const CUSTOM_ID: &str = "baguette";
/// Input, output and cache: everything is billed half the list price.
pub const PRICE_FACTOR: f64 = 0.5;
/// Enough for a long brief and the thinking before it.
pub const MAX_TOKENS: u32 = 16_000;

pub type Reply = (u16, String);

/// The API, replaced by a fake one in the tests. `path` starts with `/v1/`.
pub trait Api: Send + Sync {
    fn send<'a>(&'a self, method: &'static str, path: &'a str, body: Option<String>) -> Pin<Box<dyn Future<Output = Result<Reply>> + Send + 'a>>;
}

/// How often to ask, and how long to wait.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub first: Duration,
    pub longest: Duration,
    /// Past this, the batch is cancelled and the call goes out normally.
    pub max_wait: Duration,
    /// After a cancellation, time left to learn whether the answer had arrived all the same.
    pub settle: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Pace { first: Duration::from_secs(10), longest: Duration::from_secs(60), max_wait: Duration::from_secs(3600), settle: Duration::from_secs(90) }
    }
}

/// Deferred requests are possible: the API, and the threads to the window.
#[derive(Clone)]
pub struct Batch {
    api: Arc<dyn Api>,
    pub pace: Pace,
    /// Told when a wait starts (true) and ends (false).
    pub on_wait: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    /// Becomes true when the person does not want to wait any longer.
    pub hurry: Option<watch::Receiver<bool>>,
}

impl std::fmt::Debug for Batch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Batch")
    }
}

pub struct Request<'a> {
    /// Alias or full id.
    pub model: &'a str,
    pub system: &'a str,
    pub prompt: &'a str,
    pub effort: Effort,
    /// The answer must be JSON of this shape.
    pub schema: Option<&'a Value>,
}

/// What became of a deferred request.
#[derive(Debug)]
pub enum Answer {
    Done(Box<RunOutcome>),
    /// No usable answer: send the call normally. What was billed all the same, if anything.
    Direct(Option<Box<RunOutcome>>),
    /// Stopped by the person.
    Cancelled(Box<RunOutcome>),
}

/// Why the wait ended before the batch did.
enum Interrupted {
    Cancelled,
    /// Too long, or the person is in a hurry.
    Late,
}

impl Batch {
    pub fn new(api: Arc<dyn Api>) -> Batch {
        Batch { api, pace: Pace::default(), on_wait: None, hurry: None }
    }

    /// With the person's own key. None when it cannot work: a key that could not be passed
    /// safely, or Claude Code sent to another server than Anthropic's (the key is for that one).
    pub fn with_key(key: &Secret) -> Option<Batch> {
        let elsewhere = std::env::var("ANTHROPIC_BASE_URL").is_ok_and(|u| !u.trim().is_empty() && u.trim().trim_end_matches('/') != HOST);
        (!elsewhere && plain(key.expose())).then(|| Batch::new(Arc::new(CurlApi { key: key.clone() })))
    }

    fn in_a_hurry(&self) -> bool {
        self.hurry.as_ref().is_some_and(|h| *h.borrow())
    }

    /// Sends the request and waits for its answer.
    pub async fn ask(&self, req: &Request<'_>, mut cancel: watch::Receiver<bool>) -> Answer {
        if *cancel.borrow() {
            return Answer::Cancelled(Box::new(stopped(None)));
        }
        if self.in_a_hurry() {
            return Answer::Direct(None);
        }
        let started = Instant::now();
        let Some(id) = self.create(req).await else { return Answer::Direct(None) };
        if let Some(f) = &self.on_wait {
            f(true);
        }
        let ended = self.wait(&id, started, &mut cancel).await;
        let outcome = match ended {
            Ok(()) => self.result(&id, req, started).await,
            Err(_) => self.give_up(&id, req, started).await,
        };
        if let Some(f) = &self.on_wait {
            f(false);
        }
        match (ended, outcome) {
            (Err(Interrupted::Cancelled), o) => Answer::Cancelled(Box::new(stopped(o))),
            (_, Some(o)) if o.succeeded() => Answer::Done(Box::new(o)),
            (_, o) => Answer::Direct(o.map(Box::new)),
        }
    }

    async fn create(&self, req: &Request<'_>) -> Option<String> {
        let (status, body) = self.api.send("POST", BATCHES, Some(body(req).to_string())).await.ok()?;
        let id = serde_json::from_str::<Value>(&body).ok()?.get("id")?.as_str()?.to_string();
        // It goes into an address: nothing but what such an id is made of.
        let sound = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        (status == 200 && sound).then_some(id)
    }

    async fn ended(&self, id: &str) -> Option<bool> {
        let (status, body) = self.api.send("GET", &format!("{BATCHES}/{id}"), None).await.ok()?;
        (status == 200).then(|| serde_json::from_str::<Value>(&body).is_ok_and(|v| v["processing_status"] == "ended"))
    }

    /// Asks until the batch has ended. A failed question (network, computer asleep) is no reason
    /// to stop: the batch goes on without us.
    async fn wait(&self, id: &str, started: Instant, cancel: &mut watch::Receiver<bool>) -> std::result::Result<(), Interrupted> {
        let mut every = self.pace.first;
        let mut hurry = self.hurry.clone();
        loop {
            let left = self.pace.max_wait.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(Interrupted::Late);
            }
            tokio::select! {
                _ = tokio::time::sleep(every.min(left)) => {}
                _ = told(Some(&mut *cancel)) => return Err(Interrupted::Cancelled),
                _ = told(hurry.as_mut()) => return Err(Interrupted::Late),
            }
            if self.ended(id).await == Some(true) {
                return Ok(());
            }
            every = every.mul_f64(1.5).min(self.pace.longest);
        }
    }

    /// Cancels the batch, then checks whether the answer had arrived all the same: it is then
    /// billed, so it is used (or at least counted).
    async fn give_up(&self, id: &str, req: &Request<'_>, started: Instant) -> Option<RunOutcome> {
        let _ = self.api.send("POST", &format!("{BATCHES}/{id}/cancel"), None).await;
        let asked = Instant::now();
        loop {
            if self.ended(id).await == Some(true) {
                return self.result(id, req, started).await;
            }
            if asked.elapsed() >= self.pace.settle {
                return None;
            }
            tokio::time::sleep((self.pace.first / 4).min(self.pace.settle)).await;
        }
    }

    async fn result(&self, id: &str, req: &Request<'_>, started: Instant) -> Option<RunOutcome> {
        let path = format!("{BATCHES}/{id}/results");
        for attempt in 0..3u32 {
            if attempt > 0 {
                tokio::time::sleep(self.pace.first).await;
            }
            if let Ok((200, text)) = self.api.send("GET", &path, None).await {
                return outcome(&text, req, started.elapsed());
            }
        }
        None
    }
}

/// Resolves when the signal becomes true; never when there is nobody left to give it.
async fn told(signal: Option<&mut watch::Receiver<bool>>) {
    if let Some(s) = signal {
        if s.wait_for(|v| *v).await.is_ok() {
            return;
        }
    }
    std::future::pending::<()>().await
}

fn stopped(billed: Option<RunOutcome>) -> RunOutcome {
    RunOutcome { stopped: Some(StopReason::Cancelled), ..billed.unwrap_or_default() }
}

/// Full id: the API knows no alias, and "[1m]" is Claude Code's own notation.
pub fn model_id(model: &str) -> &str {
    let m = pricing::default_alias_target(model).unwrap_or(model);
    m.split('[').next().unwrap_or(m)
}

fn body(req: &Request<'_>) -> Value {
    let mut config = json!({"effort": req.effort.as_cli()});
    if let Some(s) = req.schema {
        config["format"] = json!({"type": "json_schema", "schema": api_schema(s)});
    }
    json!({"requests": [{
        "custom_id": CUSTOM_ID,
        "params": {
            "model": model_id(req.model),
            "max_tokens": MAX_TOKENS,
            "system": req.system,
            "messages": [{"role": "user", "content": req.prompt}],
            "output_config": config,
        }
    }]})
}

/// The same schema within what the API accepts: objects closed, no limits on numbers, lengths or
/// list sizes (the code that reads the answers checks them anyway).
pub fn api_schema(schema: &Value) -> Value {
    let Value::Object(o) = schema else { return schema.clone() };
    let mut out = serde_json::Map::new();
    for (k, v) in o {
        let kept = match k.as_str() {
            "properties" => match v {
                // Names of fields, not keywords: a field may be called "pattern".
                Value::Object(fields) => Value::Object(fields.iter().map(|(name, f)| (name.clone(), api_schema(f))).collect()),
                other => other.clone(),
            },
            "items" => api_schema(v),
            "anyOf" | "allOf" => Value::Array(v.as_array().into_iter().flatten().map(api_schema).collect()),
            "minItems" if v.as_u64().is_some_and(|n| n <= 1) => v.clone(),
            "minItems" | "maxItems" | "uniqueItems" | "minimum" | "maximum" | "multipleOf" | "minLength" | "maxLength" => continue,
            _ => v.clone(),
        };
        out.insert(k.clone(), kept);
    }
    if out.get("type").is_some_and(|t| t == "object") {
        out.insert("additionalProperties".into(), Value::Bool(false));
    }
    Value::Object(out)
}

/// Reads the results file: one line per request. None: nothing was billed.
fn outcome(jsonl: &str, req: &Request<'_>, took: Duration) -> Option<RunOutcome> {
    let line = jsonl.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["custom_id"] == CUSTOM_ID)?;
    // "errored", "canceled" and "expired" are not billed.
    if line["result"]["type"] != "succeeded" {
        return None;
    }
    let message = &line["result"]["message"];
    let usage = TokenUsage::from_value(&message["usage"]);
    let model = message["model"].as_str().unwrap_or(model_id(req.model)).to_string();
    let usd = pricing::request_cost_usd(&model, &usage) * PRICE_FACTOR;
    let text: String = message["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
    // Cut or refused: billed, but not an answer.
    let reason = message["stop_reason"].as_str().unwrap_or_default().to_string();
    let structured_output = req.schema.and_then(|_| serde_json::from_str::<Value>(text.trim()).ok());
    let usable = reason == "end_turn" && !text.trim().is_empty() && (req.schema.is_none() || structured_output.is_some());
    Some(RunOutcome {
        result: Some(RunResult {
            is_error: !usable,
            subtype: "batch".into(),
            terminal_reason: Some(reason),
            text,
            total_cost_usd: usd,
            num_turns: 1,
            duration_ms: took.as_millis() as u64,
            structured_output,
            usage,
            ..Default::default()
        }),
        model: Some(model),
        usage,
        // Half price: what was saved is what was paid.
        saved_usd: if usable { usd } else { 0.0 },
        ..Default::default()
    })
}

/// Nothing that could end the quoted string it is written in.
fn plain(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// With `curl`, present on Windows 10 and later, macOS and Linux. The key goes through curl's
/// standard input: on the command line, any program of the computer could read it.
struct CurlApi {
    key: Secret,
}

/// The request, in a private file for the time curl needs to read it.
struct BodyFile(std::path::PathBuf);

impl BodyFile {
    fn write(body: &str) -> Result<BodyFile> {
        let path = std::env::temp_dir().join(format!("baguette-{}.json", uuid::Uuid::new_v4()));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let mut file = open.open(&path)?;
        let written = BodyFile(path);
        std::io::Write::write_all(&mut file, body.as_bytes())?;
        Ok(written)
    }
}

impl Drop for BodyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn curl_args(method: &str, path: &str, body: Option<&std::path::Path>) -> Vec<std::ffi::OsString> {
    let version = format!("anthropic-version: {API_VERSION}");
    // -q first: the person's own curl settings do not apply.
    let mut args: Vec<std::ffi::OsString> =
        ["-q", "-sS", "--proto", "=https", "--max-time", "120", "-A", "Baguette", "-X", method, "-H", version.as_str(), "-w", "\n%{http_code}", "-K", "-"].iter().map(Into::into).collect();
    if let Some(file) = body {
        let mut at = std::ffi::OsString::from("@");
        at.push(file);
        args.extend(["-H".into(), "content-type: application/json".into(), "--data-binary".into(), at]);
    } else if method == "POST" {
        args.extend(["-H".into(), "content-length: 0".into()]);
    }
    args.push(format!("{HOST}{path}").into());
    args
}

impl Api for CurlApi {
    fn send<'a>(&'a self, method: &'static str, path: &'a str, body: Option<String>) -> Pin<Box<dyn Future<Output = Result<Reply>> + Send + 'a>> {
        Box::pin(async move {
            let failed = |e: String| Error::Claude(format!("batch: {e}"));
            let file = body.as_deref().map(BodyFile::write).transpose()?;
            let mut cmd = tokio::process::Command::new("curl");
            cmd.args(curl_args(method, path, file.as_ref().map(|f| f.0.as_path())));
            cmd.kill_on_drop(true).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            let mut child = cmd.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(format!("header = \"x-api-key: {}\"\n", self.key.expose()).as_bytes()).await?;
                stdin.shutdown().await?;
            }
            let out = child.wait_with_output().await?;
            if !out.status.success() {
                return Err(failed(crate::redact::redact(String::from_utf8_lossy(&out.stderr).trim()).into_owned()));
            }
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let (body, status) = text.rsplit_once('\n').ok_or_else(|| failed("no status".into()))?;
            Ok((status.trim().parse().map_err(|_| failed("no status".into()))?, body.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Plays the API: ends after `polls` questions (never when None), or once cancelled.
    struct Fake {
        polls: Option<usize>,
        result: Value,
        create_status: u16,
        /// Network failures before the first good answer to a question.
        down: usize,
        calls: Mutex<Vec<(String, String, Option<String>)>>,
    }

    impl Fake {
        fn new(polls: Option<usize>, result: Value) -> Arc<Fake> {
            Arc::new(Fake { polls, result, create_status: 200, down: 0, calls: Mutex::default() })
        }
        fn count(&self, end: &str) -> usize {
            self.calls.lock().unwrap().iter().filter(|(_, p, _)| p.ends_with(end)).count()
        }
    }

    impl Api for Fake {
        fn send<'a>(&'a self, method: &'static str, path: &'a str, body: Option<String>) -> Pin<Box<dyn Future<Output = Result<Reply>> + Send + 'a>> {
            self.calls.lock().unwrap().push((method.into(), path.into(), body));
            let polls = self.count("/msgbatch_01Ab");
            let reply = match (method, path) {
                ("POST", BATCHES) => Ok((self.create_status, json!({"id": "msgbatch_01Ab", "processing_status": "in_progress"}).to_string())),
                ("POST", _) => Ok((200, "{}".into())),
                (_, p) if p.ends_with("/results") => Ok((200, format!("{}\n", json!({"custom_id": CUSTOM_ID, "result": self.result})))),
                _ if polls <= self.down => Err(Error::Claude("offline".into())),
                _ => {
                    let ended = self.polls.is_some_and(|n| polls > n) || self.count("/cancel") > 0;
                    Ok((200, json!({"processing_status": if ended { "ended" } else { "in_progress" }}).to_string()))
                }
            };
            Box::pin(async move { reply })
        }
    }

    fn fast(api: Arc<Fake>) -> Batch {
        let ms = Duration::from_millis;
        Batch { pace: Pace { first: ms(2), longest: ms(4), max_wait: ms(5000), settle: ms(60) }, ..Batch::new(api) }
    }

    fn good(text: &str) -> Value {
        json!({"type": "succeeded", "message": {
            "model": "claude-haiku-5-5", "stop_reason": "end_turn",
            "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": text}],
            "usage": {"input_tokens": 10_000, "output_tokens": 2_000}
        }})
    }

    fn schema() -> Value {
        json!({"type": "object", "required": ["ok"], "properties": {"ok": {"type": "boolean"}}})
    }

    fn req<'a>(schema: Option<&'a Value>) -> Request<'a> {
        Request { model: "haiku", system: "s", prompt: "p", effort: Effort::Low, schema }
    }

    fn never() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[tokio::test]
    async fn an_answer_is_billed_half_price() {
        let api = Fake::new(Some(2), good(r#"{"ok": true}"#));
        let waits = Arc::new(Mutex::new(vec![]));
        let seen = waits.clone();
        let b = Batch { on_wait: Some(Arc::new(move |w| seen.lock().unwrap().push(w))), ..fast(api.clone()) };
        let s = schema();
        let Answer::Done(o) = b.ask(&req(Some(&s)), never()).await else { panic!("answered") };
        assert_eq!(o.result.as_ref().unwrap().structured_output, Some(json!({"ok": true})));
        // Haiku 5.5: 10,000 x $0.10 + 2,000 x $0.50 per million = $0.002, half of it here.
        assert!((o.cost_usd() - 0.001).abs() < 1e-12, "{}", o.cost_usd());
        assert!((o.saved_usd - 0.001).abs() < 1e-12);
        assert_eq!(o.total_usage().input_tokens, 10_000);
        assert_eq!(*waits.lock().unwrap(), [true, false]);
        assert_eq!(api.count("/cancel"), 0);
        let sent: Value = serde_json::from_str(api.calls.lock().unwrap()[0].2.as_ref().unwrap()).unwrap();
        let p = &sent["requests"][0]["params"];
        assert_eq!(p["model"], "claude-haiku-5-5", "the API knows no alias");
        assert_eq!(p["output_config"]["effort"], "low");
        assert_eq!(p["output_config"]["format"]["schema"]["additionalProperties"], false);
        assert!(p.get("temperature").is_none() && p.get("stream").is_none(), "refused by the API");
    }

    #[tokio::test]
    async fn trouble_sends_the_call_normally() {
        let s = schema();
        // Refused at once (no credit, schema...).
        let api = Arc::new(Fake { create_status: 400, ..Arc::into_inner(Fake::new(Some(0), good("{}"))).unwrap() });
        assert!(matches!(fast(api.clone()).ask(&req(Some(&s)), never()).await, Answer::Direct(None)));
        assert_eq!(api.calls.lock().unwrap().len(), 1);
        // Refused later, expired: nothing billed.
        for kind in ["errored", "expired", "canceled"] {
            let b = fast(Fake::new(Some(0), json!({"type": kind})));
            assert!(matches!(b.ask(&req(Some(&s)), never()).await, Answer::Direct(None)), "{kind}");
        }
        // Cut, refused by the model, or not the JSON asked for: billed all the same.
        let mut cut = good(r#"{"ok": tr"#);
        cut["message"]["stop_reason"] = json!("max_tokens");
        for bad in [cut, good("I think so")] {
            let Answer::Direct(Some(o)) = fast(Fake::new(Some(0), bad)).ask(&req(Some(&s)), never()).await else { panic!("not an answer") };
            assert!(o.cost_usd() > 0.0 && o.saved_usd == 0.0);
        }
        // A network failure while waiting is only waited out.
        let api = Arc::new(Fake { down: 3, ..Arc::into_inner(Fake::new(Some(0), good(r#"{"ok": true}"#))).unwrap() });
        assert!(matches!(fast(api).ask(&req(Some(&s)), never()).await, Answer::Done(_)));
    }

    #[tokio::test]
    async fn too_long_or_in_a_hurry_cancels_the_batch() {
        let canceled = json!({"type": "canceled"});
        let api = Fake::new(None, canceled.clone());
        let mut b = fast(api.clone());
        b.pace.max_wait = Duration::from_millis(30);
        assert!(matches!(b.ask(&req(None), never()).await, Answer::Direct(None)));
        assert_eq!(api.count("/cancel"), 1);

        let api = Fake::new(None, canceled);
        let (tx, rx) = watch::channel(false);
        let b = Batch { hurry: Some(rx), ..fast(api.clone()) };
        let r = req(None);
        let (answer, _) = tokio::join!(b.ask(&r, never()), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tx.send(true).unwrap();
        });
        assert!(matches!(answer, Answer::Direct(None)));
        assert_eq!(api.count("/cancel"), 1);
        // The next calls of the same request do not wait either.
        assert!(matches!(b.ask(&r, never()).await, Answer::Direct(None)));
        assert_eq!(api.count(BATCHES), 1, "no second batch");

        // The answer had arrived when the batch was cancelled: billed, so used.
        let mut b = fast(Fake::new(None, good("The answer.")));
        b.pace.max_wait = Duration::from_millis(10);
        let Answer::Done(o) = b.ask(&req(None), never()).await else { panic!("arrived in time") };
        assert_eq!(o.result.unwrap().text, "The answer.");
    }

    #[tokio::test]
    async fn stopping_cancels_the_batch_and_counts_what_was_billed() {
        let api = Fake::new(None, good("The answer."));
        let (tx, rx) = watch::channel(false);
        let (b, r) = (fast(api.clone()), req(None));
        let (answer, _) = tokio::join!(b.ask(&r, rx), async {
            tokio::time::sleep(Duration::from_millis(15)).await;
            tx.send(true).unwrap();
        });
        let Answer::Cancelled(o) = answer else { panic!("stopped") };
        assert_eq!(o.stopped, Some(StopReason::Cancelled));
        assert!(o.cost_usd() > 0.0);
        assert_eq!(api.count("/cancel"), 1);
    }

    /// Every rule of "JSON Schema limitations" and "Explicit limits" in the documentation.
    fn accepted(s: &Value, optional: &mut usize) {
        let Value::Object(o) = s else { return };
        for k in o.keys() {
            let known = ["type", "properties", "required", "items", "enum", "const", "description", "title", "additionalProperties", "minItems", "anyOf", "allOf", "default", "format"];
            assert!(known.contains(&k.as_str()), "the API refuses {k}");
        }
        if o.get("type") == Some(&json!("object")) {
            assert_eq!(o["additionalProperties"], json!(false));
            let required = o.get("required").and_then(Value::as_array).map_or(0, Vec::len);
            *optional += o["properties"].as_object().unwrap().len() - required;
        }
        assert!(o.get("minItems").is_none_or(|n| n.as_u64().unwrap() <= 1));
        o.get("properties").and_then(Value::as_object).into_iter().flatten().for_each(|(_, f)| accepted(f, optional));
        o.get("items").into_iter().for_each(|i| accepted(i, optional));
    }

    #[test]
    fn every_schema_baguette_defers_is_one_the_api_accepts() {
        use crate::engine::{grill, reprompt, verify};
        for s in [grill::schema(), grill::prepare_schema(), reprompt::schema(), verify::judge_schema()] {
            let mut optional = 0;
            accepted(&api_schema(&s), &mut optional);
            assert!(optional <= 24, "{optional} optional fields");
        }
        let check = api_schema(&reprompt::schema());
        assert!(check.pointer("/properties/success_criteria/items/properties/check/properties/pattern").is_some(), "a field named like a keyword is kept");
    }

    #[test]
    fn the_key_never_shows_on_the_command_line() {
        let args = curl_args("POST", "/v1/messages/batches", Some(std::path::Path::new("b.json")));
        let line = args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        assert!(line.starts_with("-q ") && !line.contains("x-api-key") && line.contains("-K -"));
        assert!(line.ends_with("https://api.anthropic.com/v1/messages/batches"));
        assert!(plain("sk-ant-api03-Ab_9-x") && !plain("sk\"\nurl = x") && !plain(""));
        assert!(Batch::with_key(&Secret::new("sk ant")).is_none());
        let file = BodyFile::write("{}").unwrap();
        let path = file.0.clone();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        drop(file);
        assert!(!path.exists(), "nothing of the project is left behind");
    }

    #[test]
    fn model_ids() {
        assert_eq!(model_id("haiku"), "claude-haiku-5-5");
        assert_eq!(model_id("claude-opus-5-5[1m]"), "claude-opus-5-5");
        assert_eq!(model_id("claude-sonnet-5-5"), "claude-sonnet-5-5");
    }

    /// Needs the network, costs nothing: a key that does not exist is refused, which shows that
    /// curl, the address and the headers are right.
    /// `cargo test -p baguette-core --lib the_real_api -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn the_real_api_refuses_a_made_up_key() {
        let api = CurlApi { key: Secret::new("sk-ant-api03-made-up") };
        let (status, text) = api.send("POST", BATCHES, Some(body(&req(None)).to_string())).await.unwrap();
        assert_eq!(status, 401, "{text}");
        assert!(text.contains("authentication_error"), "{text}");
        assert_eq!(api.send("POST", "/v1/messages/batches/msgbatch_0/cancel", None).await.unwrap().0, 401);
        assert_eq!(api.send("GET", "/v1/messages/batches/msgbatch_0/results", None).await.unwrap().0, 401);
    }
}
