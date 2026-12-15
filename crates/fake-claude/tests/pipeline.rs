//! End-to-end tests of the engine against the fake Claude Code binary (no tokens spent).

use baguette_core::claude::{ConnectionMode, RateLimitHook, Runner, StopReason};
use baguette_core::usage;
use std::sync::Arc;
use baguette_core::engine::grill::Answer;
use baguette_core::engine::routing::RouteOverrides;
use baguette_core::engine::task::{LiveEvent, Pipeline, TaskRecord, TaskStatus};
use baguette_core::engine::verify::{ItemStatus, Verdict};
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::secrets::Secret;
use baguette_core::settings::Settings;
use baguette_core::store::Store;
use baguette_core::Error;
use serde_json::{json, Value};
use std::path::PathBuf;
use tokio::sync::watch;

fn fake_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))
}

struct Env {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    settings: Settings,
}

fn env(scenario: Value) -> Env {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".fake-claude.json"), scenario.to_string()).unwrap();
    let settings = Settings { language: "fr".into(), ..Settings::default() };
    let store = Store::open_in_memory().unwrap();
    // The app records the installed version when it starts; the fake says it is 2.1.220.
    store.set_value("claude.version", "2.1.220").unwrap();
    Env { dir, store: Arc::new(store), settings }
}

fn brief(criteria: Value, size: &str) -> Value {
    json!({
        "title": "Bakery site", "role": "Senior web developer", "context": "c", "objective": "o",
        "constraints": [], "deliverables": ["index.html"], "output_format": "List files", "size": size,
        "risks": [], "success_criteria": criteria
    })
}

fn one_question() -> Value {
    json!({"ready": false, "questions": [{
        "key": "Visual Style", "question": "Which style for the site?", "why": "w", "recommended": 1,
        "options": [{"label": "Modern", "description": "d"}, {"label": "Classic", "description": "d"}]
    }]})
}

fn log(dir: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join(".fake-claude-log.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn args_of(v: &Value) -> Vec<String> {
    v["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}

/// One test at a time starts browsers: each photo of a page already starts three of them.
static BROWSER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The deny rules of one call: a single comma-separated value (Claude Code 2.1.333).
fn denied(args: &[String]) -> Vec<String> {
    let i = args.iter().position(|a| a == "--disallowedTools").expect("deny rules are passed");
    assert!(!args.get(i + 2).is_some_and(|a| !a.starts_with("--")), "one value only: {args:?}");
    args[i + 1].split(',').map(str::to_string).collect()
}

async fn plan_task(p: &Pipeline<'_>, e: &Env, rx: &watch::Receiver<bool>) -> TaskRecord {
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Create a website for my bakery", rx.clone()).await.unwrap();
    let answers = t.questions.iter().map(|q| Answer { key: q.key.clone(), question: q.question.clone(), answer: q.options.first().map(|o| o.label.clone()).unwrap_or_default() }).collect();
    p.plan(&t.id, answers, rx.clone()).await.unwrap()
}

#[tokio::test]
async fn full_pipeline_success_and_memory() {
    let e = env(json!({
        "grill": one_question(),
        "brief": brief(json!([
            {"id": "c1", "description": "The home page exists", "check": {"kind": "file_exists", "path": "index.html"}},
            {"id": "c2", "description": "The bakery's name appears", "check": {"kind": "file_contains", "path": "index.html", "pattern": "Bakery"}},
            {"id": "c3", "description": "The style is classic", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "<h1>Dupont Bakery</h1>"}, "text": "I created the site.", "cost": 0.12},
        "judge": [{"results": [{"id": "c3", "passed": true, "evidence": "index.html uses a serif font"}]}]
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();

    // GRILL: recommended option first, key normalized.
    let t = p.start(&project, "Create a website for my bakery", rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Draft);
    assert_eq!(t.questions.len(), 1);
    assert_eq!(t.questions[0].key, "visual_style");
    assert_eq!(t.questions[0].options[0].label, "Classic");

    // REPROMPT + ROUTING + QUOTE
    let answers = vec![Answer { key: "visual_style".into(), question: t.questions[0].question.clone(), answer: "Classic".into() }];
    let t = p.plan(&t.id, answers, rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned);
    let q = t.quote.clone().unwrap();
    assert!(q.low_usd < q.likely_usd && q.likely_usd < q.high_usd);
    assert!(q.quota.is_some(), "subscription mode shows a quota share");
    assert!(t.prompt.as_ref().unwrap().contains("# Success criteria"));
    assert_eq!(t.route.as_ref().unwrap().model, "default", "small tasks keep Claude Code's default model");

    // EXECUTION + VERIFICATION
    let mut events: Vec<LiveEvent> = Vec::new();
    let t = p.execute(&t.id, rx.clone(), &mut |ev| events.push(ev)).await.unwrap();
    assert!(!events.is_empty());
    assert_eq!(t.status, TaskStatus::Done);
    let r = t.report.clone().unwrap();
    assert_eq!(r.verdict, Verdict::Success, "{r:?}");
    assert_eq!(r.passed, 3);
    // 0.01 grill + 0.01 brief + 0.12 run + 0.01 judge
    assert!((t.total_cost_usd - 0.15).abs() < 1e-6, "{}", t.total_cost_usd);
    assert!((e.store.spent().unwrap().today_usd - 0.15).abs() < 1e-6);
    assert_eq!(t.last_attempt().unwrap().summary, "I created the site.");
    assert_eq!(e.store.calibration("small").unwrap().len(), 1, "finished runs calibrate future quotes");

    // Subscription mode never passes an API key to Claude Code.
    let calls = log(e.dir.path());
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|c| c["has_api_key"] == json!(false) && c["has_auth_token"] == json!(false)));
    // Baguette's runs and helpers go in one go: the 5-minute prompt cache, cheaper to fill.
    assert!(calls.iter().all(|c| c["cache_ttl"] == json!("5m")), "{:?}", calls.iter().map(|c| &c["cache_ttl"]).collect::<Vec<_>>());
    // Irreversible actions are denied to the main run.
    let main_args = args_of(&calls[2]);
    assert!(denied(&main_args).iter().any(|a| a == "Bash(git push *)"));
    assert!(!main_args.iter().any(|a| a == "bypassPermissions"));
    assert!(!main_args.iter().any(|a| a == "--model" || a == "--effort"), "defaults are not overridden: {main_args:?}");
    // Helper calls run lean (no user plugins, short system prompt).
    assert!(args_of(&calls[0]).iter().any(|a| a == "--safe-mode"));

    // Memory: the same question is never asked twice in this project.
    assert_eq!(e.store.memory(&project.id).unwrap()[0].answer, "Classic");
    let t2 = p.start(&project, "Add a contact page", rx.clone()).await.unwrap();
    assert!(t2.questions.is_empty());
}

#[tokio::test]
async fn the_first_quote_prices_the_model_claude_code_runs_by_default() {
    let scenario = json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}}
    });
    let (_tx, rx) = watch::channel(false);
    let first_quote = |version: Option<&'static str>, mode: ConnectionMode| {
        let scenario = scenario.clone();
        let rx = rx.clone();
        async move {
            let e = env(scenario);
            match version {
                Some(v) => e.store.set_value("claude.version", v).unwrap(),
                None => e.store.set_value("claude.version", "").unwrap(),
            }
            let runner = Runner::new(fake_bin(), mode, (mode == ConnectionMode::ApiKey).then(|| Secret::new("sk-ant-api03-test-0123456789abcdefghij"))).unwrap();
            let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
            let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Make the page", rx).await.unwrap();
            (t.quote.unwrap().model, e.store.get_value("claude.version").unwrap().unwrap_or_default())
        }
    };
    // Claude Code 2.1.280 and later run Opus on a subscription when no model is named.
    assert_eq!(first_quote(Some("2.1.334"), ConnectionMode::Subscription).await.0, "claude-opus-5-5");
    assert_eq!(first_quote(Some("2.1.220"), ConnectionMode::Subscription).await.0, "claude-sonnet-5-5");
    assert_eq!(first_quote(Some("2.1.334"), ConnectionMode::ApiKey).await.0, "claude-sonnet-5-5");
    // Not recorded yet (a tool, not the app): the pipeline asks Claude Code, here the fake's 2.1.220.
    assert_eq!(first_quote(None, ConnectionMode::Subscription).await, ("claude-sonnet-5-5".to_string(), "2.1.220".to_string()));

    // After one run, the model Claude Code really used is what counts.
    let e = env(scenario.clone());
    e.store.set_value("claude.version", "2.1.334").unwrap();
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Make the page", rx.clone()).await.unwrap();
    p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    let learned = e.store.learned_model("default").expect("learned from the run");
    let t2 = p.start(&project, "Make it blue", rx).await.unwrap();
    assert_eq!(t2.quote.unwrap().model, learned);
}

#[tokio::test]
async fn helpers_use_haiku_with_a_claude_code_that_has_haiku_5_5() {
    let scenario = json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "index.html shows ok"}]}]
    });
    for (version, helper) in [("2.1.335", "haiku"), ("2.1.293", "haiku"), ("2.1.220", "sonnet")] {
        let e = env(scenario.clone());
        e.store.set_value("claude.version", version).unwrap();
        let (_tx, rx) = watch::channel(false);
        let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
        let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Make the page", rx.clone()).await.unwrap();
        p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        let model = |c: &Value| {
            let a = args_of(c);
            a.iter().position(|x| x == "--model").map(|i| a[i + 1].clone()).unwrap_or_default()
        };
        let helpers: Vec<String> = log(e.dir.path()).iter().filter(|c| args_of(c).iter().any(|a| a == "--json-schema")).map(model).collect();
        assert!(helpers.len() >= 2, "brief and review: {helpers:?}");
        assert!(helpers.iter().all(|m| m == helper), "Claude Code {version}: {helpers:?}");
        assert!(main_runs(e.dir.path()).iter().all(|c| model(c) != "haiku"), "the work itself keeps its own model");
    }

    // Work that may need an irreversible action: Sonnet reviews, Haiku still prepares. Large work
    // without one keeps Haiku (planted defects, 2026-12-15).
    for (size, risks, reviewer) in [("large", json!([]), "haiku"), ("small", json!(["deploy"]), "sonnet")] {
        let mut b = brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), size);
        b["risks"] = risks;
        let e = env(json!({
            "grill": {"ready": true, "questions": []},
            "brief": b,
            "task": {"files": {"index.html": "<h1>ok</h1>"}},
            "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "index.html shows ok"}]}]
        }));
        e.store.set_value("claude.version", "2.1.335").unwrap();
        // A large task is quoted above the default cap: no cap here, the review is what is tested.
        let mut settings = e.settings.clone();
        settings.caps.per_task_usd = None;
        let (_tx, rx) = watch::channel(false);
        let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
        let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Make the page", rx.clone()).await.unwrap();
        p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        let model = |c: &Value| {
            let a = args_of(c);
            a.iter().position(|x| x == "--model").map(|i| a[i + 1].clone()).unwrap_or_default()
        };
        let helpers: Vec<Value> = log(e.dir.path()).into_iter().filter(|c| args_of(c).iter().any(|a| a == "--json-schema")).collect();
        let (reviews, prepared): (Vec<&Value>, Vec<&Value>) = helpers.iter().partition(|c| c["prompt"].as_str().unwrap_or("").contains("You are a strict reviewer"));
        assert!(!reviews.is_empty() && !prepared.is_empty(), "{size}: {} reviews, {} other helper calls", reviews.len(), prepared.len());
        assert!(reviews.iter().all(|c| model(c) == reviewer), "{size} {}: the review", b["risks"]);
        assert!(prepared.iter().all(|c| model(c) == "haiku"), "{size}: the preparation does not know the size yet");
    }
}

#[tokio::test]
async fn clear_request_gets_its_brief_in_a_single_call() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small")
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Fix the rounding bug", rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned, "quote ready right after the first call");
    assert!(t.quote.is_some() && t.prompt.is_some());
    let again = p.plan(&t.id, vec![], rx).await.unwrap();
    assert_eq!(again, t, "planning again is a no-op");
    assert_eq!(log(e.dir.path()).len(), 1, "a single model call before the run");
    assert!((t.total_cost_usd - 0.01).abs() < 1e-9);
}

#[tokio::test]
async fn precise_requests_get_their_brief_at_once_and_vague_ones_get_a_separate_brief() {
    // Precise: one call returns questions-or-brief; direct mode is off (benchmark 2026-11-25).
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "command", "command": "npm test"}}]), "tiny"),
        "task": {}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let request = "Add a done(todos, id) function and tests.";
    let t = p.start(&project, request, rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned);
    assert!(!t.spec.as_ref().unwrap().direct);
    assert!(t.prompt.as_ref().unwrap().contains("# Role"), "full brief for Claude Code");
    let prep = args_of(&log(e.dir.path())[0]);
    assert_eq!(prep[prep.iter().position(|a| a == "--model").unwrap() + 1], "sonnet");
    assert_eq!(log(e.dir.path()).len(), 1, "a single call before the run");

    // Vague: no brief from the cheap call; the full brief is written by the stronger model.
    let e = env(json!({
        "grill": {"ready": true, "questions": [], "clarity": "vague"},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "medium")
    }));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Make me a website for my bakery", rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Draft);
    assert!(t.spec.is_none());
    let t = p.plan(&t.id, vec![], rx).await.unwrap();
    assert!(!t.spec.as_ref().unwrap().direct);
    assert!(t.prompt.as_ref().unwrap().contains("# Role"));
    let brief_call = args_of(&log(e.dir.path())[1]);
    assert_eq!(brief_call[brief_call.iter().position(|a| a == "--model").unwrap() + 1], "sonnet");
}

#[tokio::test]
async fn timeline_lists_changes_flags_leaks_and_restores() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "manual"}}]), "small"),
        "task": {"files": {"index.html": "<h1>v2</h1>", "config.js": "export const key = \"sk-ant-api03-AbCdEfGhIjKlMnOpQrStUv\";"}}
    }));
    std::fs::write(e.dir.path().join("index.html"), "<h1>v1</h1>").unwrap();
    // On-disk store: snapshots live next to the database, outside the project.
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(&data.path().join("baguette.db")).unwrap();
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Add the config", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    let a = t.last_attempt().unwrap();

    // The anti-leak guard works with or without git.
    assert!(a.leaks.iter().any(|l| l.path == "config.js" && l.kind == "api_key"), "{:?}", a.leaks);
    assert!(!serde_json::to_string(&t).unwrap().contains("AbCdEfGhIjKl"), "the secret itself is never stored");

    if baguette_core::timeline::find_git().is_none() {
        return; // no git on this machine: no timeline to check
    }
    let mut changes: Vec<(String, String)> = a.changes.iter().map(|c| (c.path.clone(), c.change.clone())).collect();
    changes.retain(|(p, _)| !p.starts_with(".fake-claude"));
    changes.sort();
    assert_eq!(changes, vec![("config.js".into(), "added".into()), ("index.html".into(), "modified".into())]);
    let before = a.snapshot_before.clone().unwrap();
    let snaps = p.timeline_list(&project.id).await.unwrap();
    assert!(snaps.iter().any(|s| s.id == before && s.label.starts_with("before:")));

    p.timeline_restore(&project.id, &before).await.unwrap();
    assert_eq!(std::fs::read_to_string(e.dir.path().join("index.html")).unwrap(), "<h1>v1</h1>");
    assert!(!e.dir.path().join("config.js").exists());
    assert!(!e.dir.path().join(".git").exists(), "the user's project gets no .git from the timeline");
}

#[tokio::test]
async fn web_results_are_photographed_for_the_reviewer() {
    if baguette_core::screens::find_browser().is_none() {
        return; // no Edge/Chrome on this machine
    }
    let _alone = BROWSER.lock().await;
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "Readable on a phone", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<!doctype html><meta name=viewport content='width=device-width'><h1>Bakery</h1>"}},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "mobile.png: the title fits on the screen"}]}]
    }));
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(&data.path().join("baguette.db")).unwrap();
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Make the site readable on phones", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();

    let shots = &t.last_attempt().unwrap().screenshots;
    assert_eq!(shots.iter().map(|s| s.device.as_str()).collect::<Vec<_>>(), vec!["desktop", "mobile"]);
    let screens = data.path().join("screens");
    assert!(shots.iter().all(|s| std::path::Path::new(&s.path).starts_with(&screens) && std::path::Path::new(&s.path).is_file()));
    assert!(!e.dir.path().join("desktop.png").exists(), "screenshots never land in the user's project");

    // The reviewer is told where the images are and may read that folder only.
    let judge = log(e.dir.path()).into_iter().last().unwrap();
    assert!(judge["prompt_tail"].as_str().unwrap().contains("mobile (390x844)"), "{judge}");
    let args = args_of(&judge);
    let dir = &args[args.iter().position(|a| a == "--add-dir").unwrap() + 1];
    assert!(std::path::Path::new(dir).starts_with(&screens), "{dir}");
    assert_eq!(t.report.unwrap().verdict, Verdict::Success);
    assert!(judge["prompt_tail"].as_str().unwrap().contains("mobile.png (all of it). Measured in the browser: nothing is wider"), "{judge}");

    // A long page: the reviewer, and the second look, get every screen of it.
    let mut scenario: Value = serde_json::from_str(&std::fs::read_to_string(e.dir.path().join(".fake-claude.json")).unwrap()).unwrap();
    scenario["task"]["files"]["index.html"] = json!("<!doctype html><head><meta name=viewport content='width=device-width'></head><h1>Bakery</h1><div style='height:1500px'></div><p>Open from 9 to 6</p>");
    scenario["judge"] = json!([{"results": [{"id": "c1", "passed": false, "evidence": "cut"}]}]);
    scenario["second_look"] = json!({"findings": [{"id": "c1", "real": false, "evidence": "mobile-page.png: it fits"}]});
    std::fs::write(e.dir.path().join(".fake-claude.json"), scenario.to_string()).unwrap();
    let (_tx, rx) = watch::channel(false);
    let t = p.start(&project, "Make the site longer", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!((t.status, t.attempts.len()), (TaskStatus::Done, 1));
    let calls = log(e.dir.path());
    for call in &calls[calls.len() - 2..] {
        assert!(call["prompt_tail"].as_str().unwrap().contains("mobile-page.png (all of it, 2 screens"), "{call}");
        assert!(args_of(call).iter().any(|a| a == "--add-dir"));
    }
    assert!(t.last_attempt().unwrap().screenshots.iter().all(|s| s.sheet.as_ref().is_some_and(|p| std::path::Path::new(p).is_file())));

    // Free plan or setting off: no capture.
    let off = Settings { screenshots: false, ..e.settings.clone() };
    let p = Pipeline { settings: &off, ..p };
    let (_tx, rx) = watch::channel(false);
    let t2 = p.start(&project, "Encore", rx.clone()).await.unwrap();
    let t2 = p.execute(&t2.id, rx, &mut |_| {}).await.unwrap();
    assert!(t2.last_attempt().unwrap().screenshots.is_empty());
}

#[tokio::test]
async fn night_pilot_waits_for_the_quota_then_continues() {
    use baguette_core::engine::night::{self, ItemOutcome, NightEvent, NightOptions};
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "cost": 0.05},
        "limit_runs": 1,
        "limit_reset_in": 1
    }));
    let settings = Settings { screenshots: false, ..e.settings.clone() };
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let a = p.start(&project, "Create the home page", rx.clone()).await.unwrap();
    let b = p.start(&project, "Add a contact page", rx.clone()).await.unwrap();
    assert_eq!(a.status, TaskStatus::Planned);
    night::enqueue(&p, &a.id).unwrap();
    assert_eq!(night::enqueue(&p, &b.id).unwrap(), vec![a.id.clone(), b.id.clone()]);

    // A budget too small for anything: tasks are skipped and stay queued for next time.
    let tiny = NightOptions { budget_usd: Some(0.0001), resume_margin_secs: 0, ..Default::default() };
    let r = night::run(&p, &tiny, rx.clone(), &mut |_| {}, &mut |_| {}).await.unwrap();
    assert!(r.items.iter().all(|i| i.outcome == ItemOutcome::Skipped && i.note.as_deref() == Some("over_budget")), "{r:?}");
    assert_eq!(night::queue(&e.store).unwrap().len(), 2);

    // The first run hits the usage limit: the pilot waits for the reset, then continues
    // the same session; the second task runs normally.
    let opts = NightOptions { resume_margin_secs: 0, ..Default::default() };
    let mut events: Vec<String> = Vec::new();
    let r = night::run(&p, &opts, rx.clone(), &mut |_| {}, &mut |ev| {
        events.push(serde_json::to_value(&ev).unwrap()["kind"].as_str().unwrap().to_string());
        if let NightEvent::Paused { until, .. } = ev {
            assert!(until >= baguette_core::store::now_ts());
        }
    })
    .await
    .unwrap();
    assert_eq!(r.items.iter().map(|i| i.outcome).collect::<Vec<_>>(), vec![ItemOutcome::Done, ItemOutcome::Done], "{r:?}");
    assert_eq!(r.pauses.len(), 1);
    assert_eq!(r.pauses[0].reason, "five_hour");
    assert_eq!(r.items[0].pauses, 1);
    assert_eq!(events, vec!["started", "task_started", "paused", "resumed", "task_finished", "task_started", "task_finished", "finished"]);
    assert!(night::queue(&e.store).unwrap().is_empty(), "tasks that ran leave the queue");
    assert_eq!(night::last_report(&e.store).unwrap().unwrap(), r, "the morning report is kept");

    let calls = log(e.dir.path());
    let resumed = calls.iter().find(|c| c["prompt_head"].as_str().unwrap_or("").contains("interrupted")).expect("a resume call");
    assert!(args_of(resumed).iter().any(|a| a == "--resume"), "continues the same session");

    // Free plan: no night pilot.
    let free = Pipeline { entitlements: Entitlements::new(Plan::Community), ..p };
    assert!(matches!(night::enqueue(&free, &a.id), Err(Error::ProRequired(_))));
}

#[tokio::test]
async fn night_pilot_goes_on_at_once_when_the_reset_is_already_past() {
    // The test above hung one time in eight (2026-12-02): its reset, one second later, was already
    // past when the pilot read it, and the pilot then waited 30 minutes instead of going on.
    use baguette_core::engine::night::{self, ItemOutcome, NightOptions};
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "cost": 0.05},
        "limit_runs": 1,
        "limit_reset_in": 0
    }));
    let settings = Settings { screenshots: false, ..e.settings.clone() };
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let a = p.start(&project, "Create the home page", rx.clone()).await.unwrap();
    night::enqueue(&p, &a.id).unwrap();
    let opts = NightOptions { resume_margin_secs: 0, ..Default::default() };
    // The fake announces a reset at the current second: never later than now when the pilot reads it.
    // Two minutes are enough for the slowest computer, far below the 30 minutes of the defect.
    let r = tokio::time::timeout(std::time::Duration::from_secs(120), night::run(&p, &opts, rx.clone(), &mut |_| {}, &mut |_| {}))
        .await
        .expect("the night goes on at once")
        .unwrap();
    assert_eq!(r.items.iter().map(|i| i.outcome).collect::<Vec<_>>(), vec![ItemOutcome::Done], "{r:?}");
    assert_eq!(r.pauses.len(), 1);
    assert!(r.pauses[0].until <= baguette_core::store::now_ts(), "no wait: {:?}", r.pauses[0]);
}

#[tokio::test]
async fn at_night_only_what_is_certain_is_corrected_and_never_dearer_than_the_work() {
    use baguette_core::engine::night::{self, NightOptions};
    let heavy = json!({"input_tokens": 1000, "output_tokens": 2000});
    let night_with = |quote: &'static str| {
        let heavy = heavy.clone();
        async move {
            let e = env(json!({
                "grill": {"ready": true, "questions": []},
                "brief": brief(json!([
                    {"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}},
                    {"id": "c2", "description": "The form works", "check": {"kind": "judge"}}
                ]), "small"),
                "task": {"files": {"index.html": "<form></form>"}, "steps": 10, "usage_per_step": heavy, "cost": 0.22},
                "resume_task": {"text": "still trying", "steps": 60, "usage_per_step": heavy},
                "judge": [{"results": [{"id": "c2", "passed": false, "evidence": "the button sends nothing", "file": "index.html", "quote": quote}]}]
            }));
            // The correction right after the run is off: only the night pilot may correct.
            let settings = Settings { screenshots: false, auto_retry: false, ..e.settings.clone() };
            let (_tx, rx) = watch::channel(false);
            let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
            let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
            let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create the home page", rx.clone()).await.unwrap();
            night::enqueue(&p, &t.id).unwrap();
            let r = night::run(&p, &NightOptions { retry_failed: true, ..Default::default() }, rx, &mut |_| {}, &mut |_| {}).await.unwrap();
            (p.load(&t.id).unwrap(), r)
        }
    };
    let (t, r) = night_with("a quote that is nowhere").await;
    assert!((t.attempts.len(), r.items[0].retried) == (1, false), "a doubt is left for the morning: {r:?}");
    let (t, r) = night_with("<form></form>").await;
    assert!((t.attempts.len(), r.items[0].retried) == (2, true), "{r:?}");
    assert_eq!(t.attempts[1].stopped, Some(StopReason::RetryLimit), "cut at the cost of the work: {:?}", t.attempts[1].cost_usd);
}

#[tokio::test]
async fn freelance_statement_lists_verified_work_for_the_client() {
    use baguette_core::engine::freelance::{self, Profile};
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "cost": 0.40}
    }));
    let settings = Settings { screenshots: false, usd_to_eur: 0.5, ..e.settings.clone() };
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::ApiKey, Some(Secret::new("sk-ant-api03-test-0123456789abcdefghij"))).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let profile = Profile { client_name: "Dupont Bakery".into(), hourly_rate: 60.0, markup_pct: 10.0, review_minutes: 30, ..Profile::default() };
    freelance::save_profile(&p, &project.id, &profile).unwrap();

    let t = p.start(&project, "Create the home page", rx.clone()).await.unwrap();
    let cq = freelance::quote_for_task(&p, &t.id).unwrap().expect("a client price once the quote is ready");
    assert_eq!(cq.labour, 30.0);
    assert!(cq.total_low < cq.total_likely && cq.total_likely < cq.total_high);

    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done);
    freelance::set_task_minutes(&p, &t.id, 45).unwrap();
    let st = freelance::statement(&p, &project.id, 0, i64::MAX).unwrap();
    assert_eq!(st.lines.len(), 1);
    let l = &st.lines[0];
    assert_eq!((l.human_minutes, l.labour), (45, 45.0));
    assert_eq!((l.criteria_passed, l.criteria_total), (1, 1), "the proof travels with the bill");
    // AI cost in euros (0.5 EUR per USD), billed with the 10 % markup.
    assert!((l.ai_cost - (t.total_cost_usd * 0.5 * 100.0).round() / 100.0).abs() < 1e-9);
    assert!((l.ai_billed - (l.ai_cost * 1.1 * 100.0).round() / 100.0).abs() < 1e-9);
    assert!((st.total - (l.labour + l.ai_billed)).abs() < 1e-9);
    assert_eq!(st.profile.client_name, "Dupont Bakery");
    // Outside the period: nothing.
    assert!(freelance::statement(&p, &project.id, 0, 1).unwrap().lines.is_empty());

    let free = Pipeline { entitlements: Entitlements::new(Plan::Community), ..p };
    assert!(matches!(freelance::statement(&free, &project.id, 0, i64::MAX), Err(Error::ProRequired(_))));
}

#[tokio::test]
async fn api_key_mode_injects_the_key_and_never_stores_it() {
    let e = env(json!({"grill": {"ready": true, "questions": []}}));
    let (_tx, rx) = watch::channel(false);
    let key = "sk-ant-api03-test-0123456789abcdefghij";
    let runner = Runner::new(fake_bin(), ConnectionMode::ApiKey, Some(Secret::new(key))).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, &format!("use my key {key} to test"), rx).await.unwrap();
    let calls = log(e.dir.path());
    assert_eq!(calls[0]["has_api_key"], json!(true));
    assert_eq!(calls[0]["api_key_looks_valid"], json!(true));
    let stored = e.store.task_json(&t.id).unwrap();
    assert!(!stored.contains("sk-ant"), "secrets typed in a request are redacted before storage");
    assert!(!calls[0]["prompt_head"].as_str().unwrap().contains("sk-ant-api03-test"));
}

#[tokio::test]
async fn budget_watchdog_stops_the_run() {
    let mut e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "tiny"),
        "task": {"steps": 50, "usage_per_step": {"input_tokens": 100000, "output_tokens": 0}, "model": "claude-haiku-4-5"}
    }));
    e.settings.caps.per_task_usd = Some(0.40);
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    assert!(matches!(t.status, TaskStatus::Planned), "{:?}", t.cap_check);
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Stopped);
    let a = t.last_attempt().unwrap();
    assert_eq!(a.stopped, Some(StopReason::Budget));
    // Each step costs $0.10: the run stops at most one step after the cap (0.38 left).
    assert!(a.cost_usd >= 0.38 && a.cost_usd <= 0.48 + 1e-9, "{}", a.cost_usd);
    assert!(t.total_cost_usd <= 0.40 + 0.1 + 1e-9);
}

/// Opus reads 100,000 tokens a step ($0.40) under a $4 cap; what resumes the session finishes.
async fn near_the_cap(on: bool, model: &str, second: Value) -> (TaskRecord, Env, Vec<String>) {
    let mut e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"steps": 60, "usage_per_step": {"input_tokens": 100000, "output_tokens": 0}, "model": model},
        "resume_task": second
    }));
    e.settings.caps.per_task_usd = Some(4.0);
    e.settings.cheaper_near_cap = on;
    e.settings.auto_retry = false;
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    let mut switched = Vec::new();
    let mut highest = 0.0_f64;
    let t = p
        .execute(&t.id, rx, &mut |ev: LiveEvent| {
            assert!(ev.cost_so_far_usd >= highest - 1e-9, "the live cost never goes back");
            highest = ev.cost_so_far_usd;
            if let baguette_core::claude::Event::ModelSwitched { model } = ev.event {
                switched.push(model);
            }
        })
        .await
        .unwrap();
    (t, e, switched)
}

#[tokio::test]
async fn close_to_the_cap_a_cheaper_model_finishes() {
    let done = json!({"files": {"index.html": "x"}, "text": "Finished.", "cost": 0.2});
    let (t, e, switched) = near_the_cap(true, "claude-opus-5-5", done.clone()).await;
    assert_eq!(t.status, TaskStatus::Done, "{:?}", t.last_attempt());
    assert_eq!(switched, ["claude-sonnet-5-5"]);
    // One attempt for the person: one report, one undo, the whole cost.
    assert_eq!(t.attempts.len(), 1);
    let a = t.last_attempt().unwrap();
    assert_eq!((a.finished_with.as_deref(), a.stopped, a.summary.as_str()), (Some("claude-sonnet-5-5"), None, "Finished."));
    assert!(a.cost_usd > 3.0 && a.cost_usd < 3.7, "{}", a.cost_usd);
    assert!(t.total_cost_usd <= 4.0);
    assert!((e.store.spent().unwrap().today_usd - t.total_cost_usd).abs() < 1e-6);
    let runs: Vec<_> = log(e.dir.path()).iter().map(args_of).filter(|a| !a.iter().any(|x| x == "--json-schema")).collect();
    assert_eq!(runs.len(), 2);
    let value = |flag: &str| runs[1].iter().position(|a| a == flag).map(|i| runs[1][i + 1].clone());
    assert_eq!(value("--model").as_deref(), Some("sonnet"));
    assert_eq!(value("--fallback-model").as_deref(), Some("haiku"), "never Sonnet as the backup of Sonnet");
    assert_eq!(a.fallback, None, "nothing was busy");
    assert!(value("--resume").is_some());
    // The second part only gets what is left.
    assert!(value("--max-budget-usd").unwrap().parse::<f64>().unwrap() < 1.2);

    // Off: stopped at the cap, as before. No cheaper model: the same.
    for (on, model) in [(false, "claude-opus-5-5"), (true, "claude-haiku-4-5")] {
        let (t, _, switched) = near_the_cap(on, model, done.clone()).await;
        assert_eq!(t.last_attempt().unwrap().stopped, Some(StopReason::Budget), "{model}");
        assert!(switched.is_empty());
    }
}

#[tokio::test]
async fn the_cap_still_stops_the_cheaper_model() {
    let more = json!({"steps": 60, "usage_per_step": {"input_tokens": 100000, "output_tokens": 0}});
    let (t, _, switched) = near_the_cap(true, "claude-opus-5-5", more).await;
    assert_eq!((t.status, switched.len()), (TaskStatus::Stopped, 1));
    let a = t.last_attempt().unwrap();
    assert_eq!(a.stopped, Some(StopReason::Budget));
    assert!(a.finished_with.is_some());
    assert!(t.total_cost_usd > 3.6 && t.total_cost_usd <= 4.0 + 0.2 + 1e-9, "{}", t.total_cost_usd);
}

#[tokio::test]
async fn quote_above_cap_blocks_the_task() {
    let mut e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "large")
    }));
    e.settings.caps.per_task_usd = Some(0.05);
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert!(matches!(p.execute(&t.id, rx, &mut |_| {}).await, Err(Error::Budget(_))));
    assert_eq!(log(e.dir.path()).len(), 1, "one combined prepare call, and the main run never started");
}

#[tokio::test]
async fn community_plan_gets_a_manual_checklist() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([
            {"id": "c1", "description": "a", "check": {"kind": "file_exists", "path": "index.html"}},
            {"id": "c2", "description": "b", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "x"}}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Community) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    let r = t.report.clone().unwrap();
    assert!(r.items.iter().all(|i| i.status == ItemStatus::Manual));
    assert_eq!(r.verdict, Verdict::Pending);
    assert!(matches!(p.retry(&t.id, rx, &mut |_| {}).await, Err(Error::ProRequired(_))));
    p.set_manual(&t.id, "c1", true).unwrap();
    let t = p.set_manual(&t.id, "c2", true).unwrap();
    assert_eq!(t.report.unwrap().verdict, Verdict::Success);
    assert_eq!(log(e.dir.path()).len(), 2, "prepare + run, no judge call on the free plan");
}

#[tokio::test]
async fn retry_resumes_the_session_until_criteria_pass() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "Le formulaire marche", "check": {"kind": "judge"}}]), "small"),
        "task": {"text": "fait"},
        "judge": [
            {"results": [{"id": "c1", "passed": false, "evidence": "the button sends nothing"}]},
            {"results": [{"id": "c1", "passed": true, "evidence": "fixed"}]}
        ]
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    // Manual retry: the automatic one is switched off here (it has its own test).
    let settings = Settings { auto_retry: false, ..e.settings.clone() };
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Failed);
    let first_session = t.last_attempt().unwrap().session_id.clone().unwrap();
    let t = p.retry(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done);
    assert_eq!(t.attempts.len(), 2);
    let calls = log(e.dir.path());
    let retry_call = calls.iter().rev().find(|c| args_of(c).iter().any(|a| a == "--resume")).expect("retry resumes");
    let args = args_of(retry_call);
    let i = args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(args[i + 1], first_session);
    assert!(retry_call["prompt_head"].as_str().unwrap().contains("the button sends nothing"));
}

#[tokio::test]
async fn failed_criteria_are_fixed_automatically_once() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([
            {"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}},
            {"id": "c2", "description": "Le formulaire marche", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "<form></form>"}, "text": "fait"},
        "judge": [
            {"results": [{"id": "c2", "passed": false, "evidence": "the button sends nothing", "file": "index.html", "quote": "<form></form>"}]},
            {"results": [{"id": "c2", "passed": false, "evidence": "still broken", "file": "index.html", "quote": "<form></form>"}]}
        ],
        "second_look": {"findings": [{"id": "c2", "real": false, "evidence": "must not be asked: the quote is in the file"}]}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    // One automatic correction in the same session, then it stops (never loops).
    assert_eq!(t.attempts.len(), 2, "exactly one automatic retry");
    assert_eq!(t.status, TaskStatus::Failed);
    assert_eq!(t.attempts[0].session_id, t.attempts[1].session_id.clone().or(t.attempts[0].session_id.clone()));
    let calls = log(e.dir.path());
    assert!(calls.iter().any(|c| args_of(c).iter().any(|a| a == "--resume")), "the retry resumes the session");
    // Where the time went is recorded for each phase.
    assert!(t.timings.prepare_ms > 0 && t.timings.run_ms > 0 && t.timings.verify_ms > 0, "{:?}", t.timings);

    // Free plan or setting off: no automatic retry.
    let off = Settings { auto_retry: false, ..e.settings.clone() };
    let p2 = Pipeline { settings: &off, ..p };
    let t2 = p2.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Encore", rx.clone()).await.unwrap();
    let t2 = p2.execute(&t2.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t2.attempts.len(), 1);
}

/// The salon of 2026-12-01: the hours were in the page, below the picture. $0.45 were spent on
/// "correcting" them.
#[tokio::test]
async fn a_finding_without_proof_is_doubted_before_anything_is_spent_on_it() {
    let scenario = |second_look: Value| {
        json!({
            "grill": {"ready": true, "questions": []},
            "brief": brief(json!([
                {"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}},
                {"id": "c2", "description": "Opening hours are shown", "check": {"kind": "judge"}},
                {"id": "c3", "description": "The style is classic", "check": {"kind": "judge"}}
            ]), "small"),
            "task": {"files": {"index.html": "<h1>Salon</h1><p>Mon-Fri 9am - 6pm</p>"}, "text": "done"},
            "judge": [{"results": [
                {"id": "c2", "passed": false, "evidence": "the screenshot is cut before the hours", "file": "index.html", "quote": "Monday to Friday"},
                {"id": "c3", "passed": true, "evidence": "serif font"}
            ]}],
            "second_look": second_look
        })
    };
    let run = |second_look: Value| async move {
        let e = env(scenario(second_look));
        let (_tx, rx) = watch::channel(false);
        let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
        let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = plan_task(&p, &e, &rx).await;
        let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        let spent = e.store.spent().unwrap().today_usd;
        (t, spent, e)
    };
    let item = |t: &TaskRecord, id: &str| t.report.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap().clone();

    // Proved wrong: nothing is corrected, and the report says where it was. The stray answers
    // about criteria nobody doubted are ignored.
    let (t, spent, e) = run(json!({"findings": [
        {"id": "c2", "real": false, "evidence": "index.html shows Mon-Fri 9am - 6pm"},
        {"id": "c1", "real": true, "evidence": "nonsense"},
        {"id": "c3", "real": true, "evidence": "nonsense"}
    ]})).await;
    assert_eq!(t.attempts.len(), 1, "no correction");
    assert_eq!((t.status, item(&t, "c2").status), (TaskStatus::Done, ItemStatus::Passed));
    assert!(item(&t, "c2").evidence.contains("Mon-Fri"));
    assert!(item(&t, "c1").status == ItemStatus::Passed && item(&t, "c3").evidence == "serif font");
    let calls = log(e.dir.path());
    assert_eq!(calls.len(), 4, "prepare, run, reviewer, second look: {}", calls.len());
    let look = calls.last().unwrap();
    assert!(look["prompt_head"].as_str().unwrap().starts_with("A reviewer says"), "{look}");
    assert!(args_of(look).iter().any(|a| a.contains("\"findings\"")) && !args_of(look).iter().any(|a| a == "--resume"));
    assert!((t.total_cost_usd - spent).abs() < 1e-9, "the second look is counted: {} and {spent}", t.total_cost_usd);
    assert!((t.report.as_ref().unwrap().judge_cost_usd - 0.02).abs() < 1e-9, "reviewer + second look");

    // Seen by both: corrected.
    let (t, _, e) = run(json!({"findings": [{"id": "c2", "real": true, "evidence": "no hours in any file"}]})).await;
    assert_eq!(t.attempts.len(), 2);
    let retry = log(e.dir.path()).into_iter().find(|c| args_of(c).iter().any(|a| a == "--resume")).unwrap();
    assert!(retry["prompt_head"].as_str().unwrap().contains("no hours in any file"), "{retry}");

    // No second opinion: it stays failed for the user to see, and nothing is corrected on a doubt.
    let (t, _, e) = run(json!({"findings": []})).await;
    assert_eq!((t.attempts.len(), t.status, item(&t, "c2").status), (1, TaskStatus::Failed, ItemStatus::Failed));
    assert!(!item(&t, "c2").proven);
    // The user may still ask for the correction.
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.retry(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.attempts.len(), 2);
}

#[tokio::test]
async fn only_certain_failures_are_in_the_automatic_correction() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([
            {"id": "c1", "description": "The style sheet exists", "check": {"kind": "file_exists", "path": "style.css"}},
            {"id": "c2", "description": "It feels warm", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "<h1>Salon</h1>"}, "text": "done"},
        "judge": [{"results": [{"id": "c2", "passed": false, "evidence": "it feels cold"}]}],
        "second_look": {"findings": []}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.attempts.len(), 2);
    let retry = log(e.dir.path()).into_iter().find(|c| args_of(c).iter().any(|a| a == "--resume")).unwrap();
    let prompt = format!("{}{}", retry["prompt_head"].as_str().unwrap(), retry["prompt_tail"].as_str().unwrap());
    assert!(prompt.contains("style.css not found") && !prompt.contains("cold"), "{prompt}");
}

#[tokio::test]
async fn a_reviewer_that_could_not_work_costs_no_correction() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "It feels warm", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>Salon</h1>"}, "text": "done"},
        "judge": [{"results": []}]
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.report.as_ref().unwrap().items[0].status, ItemStatus::Error);
    assert_eq!(t.attempts.len(), 1, "the work is not to blame");
}

/// The salon of 2026-12-01: /tel:0240112233/ did not find the link tel:+33240112233. The app
/// believed its own search and paid $0.28 for a "correction" of a page that was right.
#[tokio::test]
async fn a_search_that_found_nothing_is_judged_before_anything_is_spent_on_it() {
    let run = |criteria: Value, judge: Value, second_look: Value| async move {
        let e = env(json!({
            "grill": {"ready": true, "questions": []},
            "brief": brief(criteria, "small"),
            "task": {"files": {"index.html": "<h1>Salon</h1><a href='tel:+33240112233'>02 40 11 22 33</a>"}, "text": "done"},
            "judge": [{"results": judge}],
            "second_look": second_look
        }));
        let (_tx, rx) = watch::channel(false);
        let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
        let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = plan_task(&p, &e, &rx).await;
        let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        (t, e)
    };
    let search = |pattern: &str| json!([{"id": "c1", "description": "The phone number can be touched", "check": {"kind": "file_contains", "path": "index.html", "pattern": pattern}}]);
    let reviewers = |e: &Env| log(e.dir.path()).into_iter().filter(|c| args_of(c).iter().any(|a| a.contains("\"results\""))).collect::<Vec<_>>();
    let item = |t: &TaskRecord| t.report.as_ref().unwrap().items[0].clone();

    // Found: free evidence, no reviewer at all.
    let (t, e) = run(search("tel:"), json!([]), json!({"findings": []})).await;
    assert_eq!((t.status, item(&t).status, reviewers(&e).len()), (TaskStatus::Done, ItemStatus::Passed, 0));

    // Not found, and the reviewer sees that the page is right: nothing is corrected.
    let (t, e) = run(search("tel:0240112233"), json!([{"id": "c1", "passed": true, "evidence": "the link calls +33 2 40 11 22 33"}]), json!({"findings": []})).await;
    assert_eq!((t.status, t.attempts.len(), item(&t).status), (TaskStatus::Done, 1, ItemStatus::Passed));
    assert!(item(&t).evidence.contains("+33 2 40"), "{:?}", item(&t));
    let asked = reviewers(&e);
    assert_eq!(asked.len(), 1);
    let prompt = asked[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("- c1: The phone number can be touched\n  (An automatic search failed: index.html does not match /tel:0240112233/."), "{prompt}");

    // The reviewer names the faulty line: corrected, with its words and not the pattern.
    let (t, e) = run(search("tel:0240112234"), json!([{"id": "c1", "passed": false, "evidence": "the link calls another number", "file": "index.html", "quote": "tel:+33240112233"}]), json!({"findings": []})).await;
    assert_eq!(t.attempts.len(), 2);
    let retry = log(e.dir.path()).into_iter().find(|c| args_of(c).iter().any(|a| a == "--resume")).unwrap();
    let prompt = retry["prompt"].as_str().unwrap();
    assert!(prompt.contains("the link calls another number") && !prompt.contains("does not match"), "{prompt}");

    // The reviewer has no proof: doubted like anything else.
    let unsure = json!([{"id": "c1", "passed": false, "evidence": "I see no link"}]);
    let (t, _) = run(search("tel:0240112233"), unsure.clone(), json!({"findings": [{"id": "c1", "real": false, "evidence": "it is at the end of the line"}]})).await;
    assert_eq!((t.status, t.attempts.len(), item(&t).status), (TaskStatus::Done, 1, ItemStatus::Passed));
    let (t, _) = run(search("tel:0240112233"), unsure, json!({"findings": [{"id": "c1", "real": true, "evidence": "there is none"}]})).await;
    assert_eq!(t.attempts.len(), 2);

    // No answer about it: shown to the user as the search left it, and nothing is corrected.
    let (t, e) = run(search("tel:0240112233"), json!([]), json!({"findings": [{"id": "c1", "real": true, "evidence": "nobody asked"}]})).await;
    assert_eq!((t.status, t.attempts.len(), item(&t).status, item(&t).proven), (TaskStatus::Failed, 1, ItemStatus::Failed, false));
    assert!(item(&t).evidence.contains("does not match"));
    assert!(!log(e.dir.path()).iter().any(|c| args_of(c).iter().any(|a| a.contains("\"findings\""))), "nothing was found, nothing is looked at again");

    // A file that is missing is certain.
    let (t, _) = run(json!([{"id": "c1", "description": "The style sheet exists", "check": {"kind": "file_exists", "path": "style.css"}}]), json!([]), json!({"findings": []})).await;
    assert_eq!(t.attempts.len(), 2);
}

/// The to-do list of 2026-12-01: the first call came back as an error without a word, and the
/// whole task stopped there.
#[tokio::test]
async fn a_helper_call_that_fails_is_tried_once_more() {
    let scenario = |errors: u64, early: bool| {
        json!({
            "grill": {"ready": true, "questions": []},
            "brief": brief(json!([{"id": "c1", "description": "It feels warm", "check": {"kind": "judge"}}]), "small"),
            "task": {"files": {"index.html": "<h1>Salon</h1>"}, "text": "done", "cost": 0.05},
            "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "warm colours"}]}],
            "helper_errors": errors, "answer_before_error": early
        })
    };
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();

    // Once: the user sees nothing of it, and the money of the failed call is counted.
    let e = env(scenario(1, false));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create a website for my bakery", rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned);
    assert!((t.total_cost_usd - 0.02).abs() < 1e-9, "{}", t.total_cost_usd);
    assert_eq!(t.usage.input_tokens, 3000, "its tokens too");
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!((t.status, log(e.dir.path()).len()), (TaskStatus::Done, 4));

    // Twice: it stops there, says what is known, and what was spent is in the accounts.
    let e = env(scenario(9, false));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let err = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create a website for my bakery", rx.clone()).await.unwrap_err();
    assert_eq!(err.code(), "claude_failed");
    assert!(err.to_string().contains("error_during_execution, 3 turns, exit code Some(1)"), "{err}");
    assert_eq!(log(e.dir.path()).len(), 2, "never more than two tries");
    assert!((e.store.spent().unwrap().today_usd - 0.02).abs() < 1e-9);

    // The answer arrived before the error: it is taken, and nothing is asked again.
    let e = env(scenario(1, true));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create a website for my bakery", rx.clone()).await.unwrap();
    assert_eq!((t.status, log(e.dir.path()).len()), (TaskStatus::Planned, 1));

    // The brief written after the questions: the money is on the task, which can be planned again.
    let mut s = scenario(0, false);
    s["grill"] = one_question();
    let e = env(s.clone());
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create a website for my bakery", rx.clone()).await.unwrap();
    s["helper_errors"] = json!(2);
    std::fs::write(e.dir.path().join(".fake-claude.json"), s.to_string()).unwrap();
    assert!(p.plan(&t.id, vec![], rx.clone()).await.is_err());
    assert!((p.load(&t.id).unwrap().total_cost_usd - 0.03).abs() < 1e-9, "{}", p.load(&t.id).unwrap().total_cost_usd);
    let t = p.plan(&t.id, vec![], rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned);
    assert!((t.total_cost_usd - e.store.spent().unwrap().today_usd).abs() < 1e-9);

    // Signed out: a second try would change nothing.
    let mut s = scenario(0, false);
    s["auth_error"] = json!(true);
    let e = env(s);
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let err = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Create a website for my bakery", rx).await.unwrap_err();
    assert_eq!((err.code(), log(e.dir.path()).len()), ("not_signed_in", 1));
}

/// The chess club of 2026-12-01: 26 turns and $0.458 to review a page of 4 KB that had cost
/// $0.167.
#[tokio::test]
async fn a_review_has_the_files_in_hand_and_a_price_limit() {
    let run = |limit: Option<&'static str>, judge: Value, cost: f64| async move {
        let mut s = json!({
            "grill": {"ready": true, "questions": []},
            "brief": brief(json!([
                {"id": "c1", "description": "It feels warm", "check": {"kind": "judge"}},
                {"id": "c2", "description": "The phone number can be touched", "check": {"kind": "file_contains", "path": "index.html", "pattern": "tel:024011"}}
            ]), "small"),
            "task": {"files": {"index.html": "<h1>Chess club</h1>"}, "text": "done", "cost": cost},
            "judge": [{"results": judge}],
            "second_look": {"findings": [{"id": "c1", "real": true, "evidence": "cold"}, {"id": "c2", "real": true, "evidence": "no number"}]}
        });
        if let Some(l) = limit {
            s["review_limit"] = json!(l);
        }
        let e = env(s);
        let (_tx, rx) = watch::channel(false);
        let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
        let settings = Settings { screenshots: false, ..e.settings.clone() };
        let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = plan_task(&p, &e, &rx).await;
        let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        assert!((t.total_cost_usd - e.store.spent().unwrap().today_usd).abs() < 1e-9, "what is shown is what is counted");
        (t, e)
    };
    let calls_for = |e: &Env, schema: &str| {
        let s = format!("\"{schema}\"");
        log(e.dir.path()).into_iter().filter(|c| args_of(c).iter().any(|a| a.contains(&s))).collect::<Vec<_>>()
    };
    let value = |c: &Value, flag: &str| args_of(c).iter().position(|a| a == flag).map(|i| args_of(c)[i + 1].clone());
    let yes = json!([{"id": "c1", "passed": true, "evidence": "warm colours"}, {"id": "c2", "passed": true, "evidence": "it is a link"}]);
    let no = json!([{"id": "c1", "passed": false, "evidence": "it feels cold"}, {"id": "c2", "passed": true, "evidence": "it is a link"}]);

    // The usual review: the page is in the message, nothing hidden is, and the price is limited.
    let (t, e) = run(None, yes.clone(), 0.167).await;
    assert_eq!(t.status, TaskStatus::Done);
    let review = &calls_for(&e, "results")[0];
    let prompt = review["prompt"].as_str().unwrap();
    assert!(prompt.contains("--- index.html ---\n<h1>Chess club</h1>\n</files>\nThe project has no other source file.\n\nThe files above are complete"), "{prompt}");
    assert!(!prompt.contains("fake-claude"), "{prompt}");
    assert_eq!((value(review, "--max-budget-usd").unwrap(), value(review, "--max-turns").unwrap()), ("0.1500".to_string(), "12".to_string()));
    // A large work deserves a longer review.
    let (_, e) = run(None, yes.clone(), 2.0).await;
    assert_eq!(value(&calls_for(&e, "results")[0], "--max-budget-usd").unwrap(), "0.4000");

    // The second look has what is left, and the same files.
    let (t, e) = run(None, no.clone(), 0.167).await;
    let look = &calls_for(&e, "findings")[0];
    assert!(look["prompt"].as_str().unwrap().contains("--- index.html ---\n<h1>Chess club</h1>"), "{look}");
    assert_eq!((value(look, "--max-budget-usd").unwrap(), value(look, "--max-turns").unwrap()), ("0.1400".to_string(), "8".to_string()));
    assert_eq!(t.attempts.len(), 2, "seen by both: corrected");

    // It reads for too long: cut, then asked for its answer from what it has in hand.
    for subtype in ["error_max_budget_usd", "error_max_turns"] {
        let (t, e) = run(Some(subtype), yes.clone(), 0.167).await;
        let r = t.report.clone().unwrap();
        assert_eq!((t.status, r.verdict), (TaskStatus::Done, Verdict::Success), "{r:?}");
        let calls = calls_for(&e, "results");
        assert_eq!(calls.len(), 2, "{subtype}: cut once, not tried again the same way");
        assert_eq!((value(&calls[1], "--tools").unwrap().as_str(), value(&calls[1], "--max-budget-usd")), ("", None));
        assert!(calls[1]["prompt"].as_str().unwrap().contains("You cannot open anything any more"), "{}", calls[1]);
        assert!((r.judge_cost_usd - 0.17).abs() < 1e-9, "the long reading is counted: {}", r.judge_cost_usd);
        assert_eq!(r.judge_steps, ["Read page-0.html", "Read page-1.html", "Read page-2.html"], "and one can see what it was");
    }
    // A review that Claude Code itself failed is tried again with the money that is left.
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "It feels warm", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>Chess club</h1>"}, "text": "done", "cost": 0.167},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "warm colours"}]}],
        "review_limit": "error_during_execution"
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    let calls = calls_for(&e, "results");
    assert_eq!(calls.iter().map(|c| value(c, "--max-budget-usd").unwrap()).collect::<Vec<_>>(), ["0.1500", "0.0375"], "0.16 spent of 0.15: a quarter is kept for the answer");
    let r = t.report.unwrap();
    assert_eq!((r.items[0].status, r.judge_steps.len()), (ItemStatus::Error, 6));
    assert!((r.judge_cost_usd - 0.32).abs() < 1e-9, "{}", r.judge_cost_usd);

    // Over the limit, a doubt is left to the user: no second look, no correction.
    let (t, e) = run(Some("error_max_budget_usd"), no, 0.167).await;
    assert_eq!((t.status, t.attempts.len(), calls_for(&e, "findings").len()), (TaskStatus::Failed, 1, 0));
    assert!(!t.report.unwrap().items[0].proven);
}

/// Nothing to show in the message (a picture, a huge file): the review that is cut has no answer.
#[tokio::test]
async fn a_review_cut_with_nothing_in_hand_is_not_a_failure_of_the_work() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "It feels warm", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"big.txt": "x".repeat(30_000)}, "text": "done", "cost": 0.05},
        "review_limit": "error_max_turns"
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    let r = t.report.unwrap();
    assert_eq!((r.items[0].status, t.attempts.len()), (ItemStatus::Error, 1));
    assert!(r.items[0].evidence.contains("error_max_turns") && (r.judge_cost_usd - 0.16).abs() < 1e-9, "{r:?}");
    let review = log(e.dir.path()).into_iter().last().unwrap();
    assert!(review["prompt"].as_str().unwrap().contains("Open only what the criteria depend on"), "{review}");
}

#[tokio::test]
async fn questions_only_read_the_project() {
    use baguette_core::engine::task::TaskKind;
    let e = env(json!({"task": {"text": "The menu is in index.html, inside the <nav> tag.", "cost": 0.02}}));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let mut events = 0;
    let q = p.ask(&project, "Where is the menu?", rx, &mut |_| events += 1).await.unwrap();
    assert_eq!((q.kind, q.status), (TaskKind::Question, TaskStatus::Done));
    assert_eq!(q.attempts[0].summary, "The menu is in index.html, inside the <nav> tag.");
    assert!(events > 0, "the answer streams like a task");
    assert!(q.spec.is_none() && q.report.is_none(), "no brief, no verification");
    // One single Claude Code call, with read-only tools and no structured output.
    let calls = log(e.dir.path());
    assert_eq!(calls.len(), 1);
    let args = args_of(&calls[0]);
    let tools = &args[args.iter().position(|a| a == "--tools").unwrap() + 1];
    assert!(["Read", "Glob", "Grep"].iter().all(|t| tools.contains(t)) && !tools.contains("Write") && !tools.contains("Bash") && !tools.contains("Edit"), "{tools}");
    assert!(args.iter().any(|a| a == "--strict-mcp-config"), "the user's connectors are not loaded for a question");
    assert!(args.iter().any(|a| a == "--fallback-model"), "a question has a backup model too");
    assert!(!args.iter().any(|a| a == "--json-schema"));
    assert!(calls[0]["prompt_head"].as_str().unwrap().contains("Do not modify"));
    // It counts in the spending like everything else, and shows in the history.
    assert!((e.store.spent().unwrap().today_usd - 0.02).abs() < 1e-6);
    assert_eq!(p.list(Some(&project.id), 10).unwrap()[0].kind, TaskKind::Question);
}

#[tokio::test]
async fn continue_a_task_in_the_same_session() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "text": "Page created."}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let first = p.start(&project, "Create the home page", rx.clone()).await.unwrap();
    let first = p.execute(&first.id, rx.clone(), &mut |_| {}).await.unwrap();
    let session = first.last_attempt().unwrap().session_id.clone().unwrap();

    let next = p.follow_up(&first.id, "Add a footer", rx.clone()).await.unwrap();
    assert_eq!(next.parent_id.as_deref(), Some(first.id.as_str()));
    assert_eq!(next.resume_from.as_deref(), Some(session.as_str()));
    assert_eq!(next.request, "Add a footer", "the stored request stays the user's words");
    assert!(next.context.as_deref().unwrap().contains("Page created."), "the helpers know what was done before");
    assert_eq!(next.status, TaskStatus::Planned);

    let next = p.execute(&next.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(next.status, TaskStatus::Done, "still verified");
    let run = log(e.dir.path()).into_iter().rev().find(|c| !args_of(c).iter().any(|a| a == "--json-schema")).unwrap();
    let args = args_of(&run);
    assert_eq!(args[args.iter().position(|a| a == "--resume").unwrap() + 1], session, "same Claude Code session");

    // A question cannot be continued as a task.
    let q = p.ask(&project, "Where is the title?", rx.clone(), &mut |_| {}).await.unwrap();
    assert!(matches!(p.follow_up(&q.id, "Change it", rx).await, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn continue_a_conversation_had_without_baguette() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "text": "Page created."}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let history = tempfile::tempdir().unwrap();
    let transcript = history.path().join("0b1d-session.jsonl");
    assert!(matches!(p.continue_conversation(&project, &transcript, "Bakery site", "Add a footer", rx.clone()).await, Err(Error::NotFound(_))));
    // Its latest answer: Haiku, reading 150k tokens.
    let last = json!({ "type": "assistant", "message": { "model": "claude-haiku-5-5", "id": "msg_1", "role": "assistant", "content": [], "usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 149_990, "cache_creation_input_tokens": 0 } } });
    std::fs::write(&transcript, format!("{{}}\n{last}\n")).unwrap();

    let fresh = p.start(&project, "Add a footer", rx.clone()).await.unwrap();
    let t = p.continue_conversation(&project, &transcript, "Bakery site", "Add a footer", rx.clone()).await.unwrap();
    assert_eq!(t.request, "Add a footer");
    // Priced at the conversation's own model, with reading it again at every answer.
    assert_eq!(t.route.as_ref().unwrap().model, "claude-haiku-5-5");
    assert_eq!(t.resume_context, 150_000);
    let haiku_fresh = baguette_core::quote::base_estimate_usd(t.spec.as_ref().unwrap().size, t.route.as_ref().unwrap().effort.unwrap_or(baguette_core::claude::Effort::Medium), "claude-haiku-5-5", 1.0);
    assert!(t.quote.as_ref().unwrap().likely_usd > haiku_fresh * 1.5, "the long conversation is counted");
    assert_ne!(t.quote.as_ref().unwrap().likely_usd, fresh.quote.as_ref().unwrap().likely_usd);
    assert_eq!(t.resume_from.as_deref(), Some(transcript.to_string_lossy().as_ref()));
    assert!(t.context.as_deref().unwrap().contains("Bakery site"));
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done, "still verified");
    let run = log(e.dir.path()).into_iter().rev().find(|c| !args_of(c).iter().any(|a| a == "--json-schema")).unwrap();
    let args = args_of(&run);
    assert_eq!(args[args.iter().position(|a| a == "--resume").unwrap() + 1], transcript.to_string_lossy(), "resumed from its file");
    assert_eq!(run["cache_ttl"], json!(null), "a conversation of the person's keeps Claude Code's own cache duration");
    assert_eq!(args[args.iter().position(|a| a == "--model").unwrap() + 1], "claude-haiku-5-5", "kept on its model");
    assert!(e.store.learned_model("default").is_none(), "says nothing about the default model");
}

#[tokio::test]
async fn the_first_quote_knows_what_the_history_costs() {
    let scenario = json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "text": "Page created."}
    });
    let e = env(scenario);
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let prior = p.start(&project, "Add a footer", rx.clone()).await.unwrap().quote.unwrap();
    assert!(!prior.calibrated && !prior.from_history);

    // The person's conversations cost about half of the profile.
    e.store.set_history_calibration(&[0.4, 0.5, 0.5, 0.6, 0.5]).unwrap();
    let history = p.start(&project, "Add a footer", rx.clone()).await.unwrap().quote.unwrap();
    assert!(history.calibrated && history.from_history);
    assert!(history.likely_usd < prior.likely_usd);

    // Tasks measured by Baguette itself come first.
    for _ in 0..3 {
        e.store.add_calibration("small", 2.0).unwrap();
    }
    let own = p.start(&project, "Add a footer", rx.clone()).await.unwrap().quote.unwrap();
    assert!(own.calibrated && !own.from_history);
    assert!(own.likely_usd > prior.likely_usd);
}

#[tokio::test]
async fn start_fresh_from_a_summary() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "text": "Page created."}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let summary = "Summary of the previous conversation: the bakery site has a home page and a menu.";
    let t = p.restart_with_summary(&project, summary, "Bakery site", "Add a footer", rx.clone()).await.unwrap();
    assert_eq!(t.request, "Add a footer");
    assert!(t.resume_from.is_none(), "a new session");
    assert!(t.prompt.as_deref().unwrap().starts_with(summary), "the run gets the summary first");
    assert!(t.context.as_deref().unwrap().contains("Bakery site"));
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done);
    let run = log(e.dir.path()).into_iter().rev().find(|c| !args_of(c).iter().any(|a| a == "--json-schema")).unwrap();
    assert!(!args_of(&run).iter().any(|a| a == "--resume"));
    assert!(matches!(p.restart_with_summary(&project, summary, "x", "  ", rx).await, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn denied_irreversible_actions_are_reported() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "manual"}}]), "small"),
        "task": {"denials": ["git push origin main"]}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    let d = &t.last_attempt().unwrap().denials;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].summary, "git push origin main");
}

#[tokio::test]
async fn unsafe_check_commands_wait_for_approval() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "custom check", "check": {"kind": "command", "command": "exit 0"}}]), "small"),
        "task": {}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.report.as_ref().unwrap().items[0].status, ItemStatus::NeedsApproval);
    assert!(p.approve_command(&t.id, "rm -rf /").is_err(), "only commands from the brief can be approved");
    p.approve_command(&t.id, "exit 0").unwrap();
    let t = p.verify(&t.id, rx).await.unwrap();
    assert_eq!(t.report.unwrap().items[0].status, ItemStatus::Passed);
}

#[tokio::test]
async fn expired_login_is_reported_as_not_signed_in() {
    let e = env(json!({"auth_error": true}));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    assert!(matches!(p.start(&project, "x", rx).await, Err(Error::NotSignedIn)));
}

#[tokio::test]
async fn user_can_stop_a_run() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small"),
        "task": {"steps": 200}
    }));
    let (tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::default() };
    let t = plan_task(&p, &e, &rx).await;
    let mut seen = 0;
    let t = p
        .execute(&t.id, rx, &mut |_| {
            seen += 1;
            if seen == 5 {
                let _ = tx.send(true);
            }
        })
        .await
        .unwrap();
    assert_eq!(t.status, TaskStatus::Stopped);
    assert_eq!(t.last_attempt().unwrap().stopped, Some(StopReason::Cancelled));
}

#[tokio::test]
async fn express_path_skips_preparation_and_is_checked_by_the_projects_tests() {
    let e = env(json!({
        "grill": {"ready": true, "questions": [], "clarity": "precise"},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"todo.test.js": "import { test } from 'node:test';\ntest('done', () => {});\n"}, "text": "Added done() and its tests.", "cost": 0.05}
    }));
    std::fs::write(e.dir.path().join("package.json"), r#"{"type":"module","scripts":{"test":"node --test"}}"#).unwrap();
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();

    let t = p.start(&project, "Add an exported function done(todos, id), with tests.", rx.clone()).await.unwrap();
    assert_eq!(t.status, TaskStatus::Planned);
    let spec = t.spec.as_ref().unwrap();
    assert!(spec.express && spec.direct);
    assert!(log(e.dir.path()).is_empty(), "no model call before the run");
    assert!(t.questions.is_empty() && t.total_cost_usd == 0.0);
    assert!(t.prompt.as_ref().unwrap().starts_with("Add an exported function done(todos, id)"), "the user's words, as written");
    assert!(t.prompt.as_ref().unwrap().contains("edge cases"), "a test per edge case is required");

    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done, "{:?}", t.report);
    let report = t.report.as_ref().unwrap();
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].status, ItemStatus::Passed);
    assert_eq!(report.judge_cost_usd, 0.0);
    assert_eq!(log(e.dir.path()).len(), 1, "only the run: no AI reviewer");

    // Express can be refused for one task: the usual preparation takes over.
    let t = p.start(&project, "Add an exported function undone(todos, id), with tests.", rx.clone()).await.unwrap();
    assert!(t.spec.as_ref().unwrap().express);
    let t = p.prepare_fully(&t.id, rx.clone()).await.unwrap();
    let spec = t.spec.as_ref().unwrap();
    assert!(!spec.express && !spec.direct);
    assert!(t.prompt.as_ref().unwrap().contains("# Role"));

    // And switched off in the settings.
    let off = Settings { express: false, ..e.settings.clone() };
    let p = Pipeline { store: &e.store, runner: &runner, settings: &off, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start(&project, "Add an exported function clear(todos), with tests.", rx).await.unwrap();
    assert!(!t.spec.as_ref().unwrap().express);
}

#[tokio::test]
async fn the_automatic_correction_never_costs_more_than_the_first_attempt() {
    // Mostly output, which the stream only gives at the end of each message, and a Claude Code that
    // counts three times the app's list prices ($0.22 here): both must be reflected in the stop.
    let heavy = json!({"input_tokens": 1000, "output_tokens": 2000});
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([
            {"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}},
            {"id": "c2", "description": "Readable on a phone", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "<h1>Bakery</h1>"}, "text": "done", "steps": 10, "usage_per_step": heavy, "cost": 0.66},
        "resume_task": {"text": "still adjusting the layout", "steps": 40, "usage_per_step": heavy},
        "judge": [
            {"results": [{"id": "c2", "passed": false, "evidence": "mobile.png: the title overflows"}]},
            {"results": [{"id": "c2", "passed": true, "evidence": "mobile.png: the title fits"}]}
        ],
        "second_look": {"findings": [{"id": "c2", "real": true, "evidence": "mobile.png: the last word of the title is cut"}]}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.attempts.len(), 2);
    let (first, second) = (&t.attempts[0], &t.attempts[1]);
    assert_eq!(second.stopped, Some(StopReason::RetryLimit), "the 40-step correction is cut at the first attempt's cost");
    assert!((e.store.price_scale(first.model.as_deref().unwrap()) - 3.0).abs() < 0.05);
    assert!((0.64..=0.76).contains(&second.cost_usd), "first ${:.3}, correction ${:.3}", first.cost_usd, second.cost_usd);
    assert!((t.total_cost_usd - e.store.spent().unwrap().today_usd).abs() < 1e-6, "what is shown is what is counted");
    // Stopped at its limit, the work is still verified: here the remark is already fixed.
    assert_eq!(t.status, TaskStatus::Done, "{:?}", t.report);
    assert!(t.report.as_ref().unwrap().items.iter().all(|i| i.status == ItemStatus::Passed));
}

fn tools_of(call: &Value) -> Option<String> {
    let a = args_of(call);
    a.iter().position(|x| x == "--tools").map(|i| a[i + 1].clone())
}

fn main_runs(dir: &std::path::Path) -> Vec<Value> {
    log(dir).into_iter().filter(|c| !args_of(c).iter().any(|a| a == "--json-schema")).collect()
}

#[tokio::test]
async fn small_tasks_load_a_lean_context_and_large_ones_everything() {
    let scenario = |size: &str| json!({"grill": {"ready": true, "questions": []}, "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), size), "task": {"files": {"a.txt": "x"}}});
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    for (size, lean_setting, expected) in [("small", true, true), ("medium", true, true), ("large", true, false), ("small", false, false)] {
        let e = env(scenario(size));
        let (_tx, rx) = watch::channel(false);
        let settings = Settings { lean: lean_setting, ..e.settings.clone() };
        let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Add a file", rx.clone()).await.unwrap();
        p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        let tools = tools_of(&main_runs(e.dir.path())[0]);
        assert_eq!(tools.is_some(), expected, "{size}, setting {lean_setting}: {tools:?}");
        if let Some(t) = tools {
            let list: Vec<&str> = t.split(',').collect();
            for kept in ["Read", "Edit", "Write", "Bash", "ToolSearch"] {
                assert!(list.contains(&kept), "{kept} is needed ({t})");
            }
            assert!(!list.contains(&"Skill"), "no skill can help a plain file: their list is not loaded ({t})");
            assert!(!list.contains(&"Artifact") && !list.contains(&"CronCreate"));
        }
        // A backup model one step cheaper, on by default; never a fallback on itself.
        let a = args_of(&main_runs(e.dir.path())[0]);
        let fallback = a.iter().position(|x| x == "--fallback-model").map(|i| a[i + 1].clone());
        assert!(fallback.is_some(), "{a:?}");
        assert_ne!(fallback, a.iter().position(|x| x == "--model").map(|i| a[i + 1].clone()));
        // Lean or not, a task that needs no connector starts without them (the setting is on by default).
        assert!(args_of(&main_runs(e.dir.path())[0]).iter().any(|a| a == "--strict-mcp-config"));
        // Lean or not, the irreversible actions stay denied.
        assert!(denied(&args_of(&main_runs(e.dir.path())[0])).iter().any(|a| a == "Bash(git push *)"));
    }
}

#[tokio::test]
async fn skills_stay_when_they_may_help_or_the_project_has_its_own() {
    let scenario = |skills: bool| {
        let mut b = brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), "small");
        b["skills"] = json!(skills);
        json!({"grill": {"ready": true, "questions": []}, "brief": b, "task": {"files": {"a.txt": "x"}}})
    };
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    // (brief says a skill helps, the project has one, the setting) -> the Skill tool is there
    for (brief_skills, own, on, expected) in [(false, false, true, false), (true, false, true, true), (false, true, true, true), (false, false, false, true)] {
        let e = env(scenario(brief_skills));
        if own {
            std::fs::create_dir_all(e.dir.path().join(".claude/skills/bakery-style")).unwrap();
            std::fs::write(e.dir.path().join(".claude/skills/bakery-style/SKILL.md"), "x").unwrap();
        }
        let (_tx, rx) = watch::channel(false);
        let settings = Settings { skills_when_needed: on, ..e.settings.clone() };
        let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Add a file", rx.clone()).await.unwrap();
        p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        let tools = tools_of(&main_runs(e.dir.path())[0]).unwrap();
        assert_eq!(tools.split(',').any(|x| x == "Skill"), expected, "brief {brief_skills}, own skills {own}, setting {on}: {tools}");
    }
}

#[tokio::test]
async fn the_report_says_when_the_backup_model_answered() {
    let scenario = |busy: bool| {
        let mut task = json!({"files": {"a.txt": "x"}});
        if busy {
            task["answered_by"] = json!("claude-haiku-4-5");
        }
        json!({"grill": {"ready": true, "questions": []}, "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), "small"), "task": task})
    };
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    for (busy, on, expected) in [(false, true, None), (true, true, Some("claude-haiku-4-5")), (true, false, Some("claude-haiku-4-5"))] {
        let e = env(scenario(busy));
        let (_tx, rx) = watch::channel(false);
        let settings = Settings { fallback_model: on, ..e.settings.clone() };
        let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
        let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "Add a file", rx.clone()).await.unwrap();
        let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
        assert_eq!(t.last_attempt().unwrap().fallback.as_deref(), expected, "busy {busy}, setting {on}");
        let a = args_of(&main_runs(e.dir.path())[0]);
        assert_eq!(a.iter().any(|x| x == "--fallback-model"), on, "the setting turns it off");
    }
}

#[tokio::test]
async fn a_correction_goes_straight_to_the_session() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([
            {"id": "c1", "description": "The page exists", "check": {"kind": "file_exists", "path": "index.html"}},
            {"id": "c2", "description": "It shows the hours", "check": {"kind": "file_contains", "path": "index.html", "pattern": "9 am"}},
            {"id": "c3", "description": "It looks good", "check": {"kind": "judge"}}
        ]), "small"),
        "task": {"files": {"index.html": "<p>9 am</p>"}, "text": "Page created.", "cost": 0.2},
        "resume_task": {"files": {"index.html": "<p>10 am</p>"}, "text": "Changed.", "cost": 0.05},
        "judge": [{"results": [{"id": "c3", "passed": true, "evidence": "ok"}]}]
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = plan_task(&p, &e, &rx).await;
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    // Preparation (2,000 + 500), run (1,000 + 200) and reviewer (2,000 + 500): all counted.
    assert_eq!(t.usage.total(), 6200, "{:?}", t.usage);
    let before = log(e.dir.path()).len();

    let n = p.follow_up(&t.id, "We open at 10 am, not 9.", rx.clone()).await.unwrap();
    assert_eq!(log(e.dir.path()).len(), before, "nothing is spent to prepare a correction");
    assert_eq!((n.status, n.total_cost_usd), (TaskStatus::Planned, 0.0));
    assert!(n.quote.is_some(), "still a price before");
    let prompt = n.prompt.as_ref().unwrap();
    assert!(prompt.starts_with("We open at 10 am, not 9.") && prompt.contains("Change only what is asked above"));
    assert!(!prompt.contains("edge cases"), "no test to write for every correction");
    let n = p.execute(&n.id, rx.clone(), &mut |_| {}).await.unwrap();
    let calls = log(e.dir.path());
    assert_eq!(calls.len(), before + 1, "one call: the correction itself, no reviewer");
    let args = args_of(calls.last().unwrap());
    let parent_session = t.attempts[0].session_id.clone().unwrap();
    assert_eq!(args[args.iter().position(|a| a == "--resume").unwrap() + 1], parent_session);
    let runs = main_runs(e.dir.path());
    assert_eq!(tools_of(&runs[0]), tools_of(runs.last().unwrap()), "same tools, so the cache of the session is kept");
    let model = |c: &Value| { let a = args_of(c); a.iter().position(|x| x == "--model").map(|i| a[i + 1].clone()) };
    assert_eq!(model(&runs[0]), model(runs.last().unwrap()), "same model, for the same reason");
    // The old hours are not "corrected back": only checks a correction cannot contradict remain.
    let report = n.report.as_ref().unwrap();
    assert_eq!(report.items.iter().map(|i| i.kind.as_str()).collect::<Vec<_>>(), ["file_exists", "manual"]);
    assert_eq!((n.status, n.attempts.len()), (TaskStatus::Done, 1));
    assert!(n.total_cost_usd > 0.0 && n.total_cost_usd <= 0.05 + 1e-6, "the session announces both runs: the first is not paid twice");
    assert!(n.usage.total() > 0 && n.usage.total() < t.usage.total(), "every token of the task is counted");

    // A correction of a correction keeps going in the same session.
    let m = p.follow_up(&n.id, "And make it blue.", rx.clone()).await.unwrap();
    assert!(m.spec.as_ref().unwrap().express && m.resume_from.is_some());
    // The full preparation is one click away, and the setting turns this off.
    let full = p.prepare_fully(&m.id, rx.clone()).await.unwrap();
    assert!(!full.spec.as_ref().unwrap().express);
    let off = Settings { express: false, ..e.settings.clone() };
    let p2 = Pipeline { settings: &off, ..p };
    let n2 = p2.follow_up(&t.id, "Add a map.", rx.clone()).await.unwrap();
    assert!(!n2.spec.as_ref().unwrap().express, "full preparation");
    assert_eq!(n2.route.as_ref().unwrap().lean, t.route.as_ref().unwrap().lean, "even then, the session keeps its tools");
    // A correction that names a connected service gets the connectors; one that does not keeps the session's.
    assert!(t.route.as_ref().unwrap().no_connectors && n.route.as_ref().unwrap().no_connectors);
    let mail = p.follow_up(&t.id, "Send the page to my Gmail.", rx).await.unwrap();
    assert!(!mail.route.as_ref().unwrap().no_connectors);
}

#[tokio::test]
async fn a_correction_of_a_large_task_keeps_the_tools_of_its_session() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), "large"),
        "task": {"files": {"a.txt": "x"}}
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Build it all", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    // The other way round: a small task (lean) continued by a large one.
    let e2 = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), "small"),
        "task": {"files": {"a.txt": "x"}}
    }));
    let p2 = Pipeline { store: &e2.store, runner: &runner, settings: &e2.settings, entitlements: Entitlements::new(Plan::Pro) };
    let s = p2.start(&e2.store.upsert_project(e2.dir.path()).unwrap(), "Small", rx.clone()).await.unwrap();
    let s = p2.execute(&s.id, rx.clone(), &mut |_| {}).await.unwrap();
    std::fs::write(
        e2.dir.path().join(".fake-claude.json"),
        json!({"grill": {"ready": true, "questions": []}, "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "a.txt"}}]), "large"), "task": {}}).to_string(),
    )
    .unwrap();
    let big = p2.follow_up(&s.id, &"A long request. ".repeat(100), rx.clone()).await.unwrap();
    assert!(s.route.as_ref().unwrap().lean && big.route.as_ref().unwrap().lean, "the session keeps the tools it started with");

    // A small correction would be lean by itself, but its session started with every tool.
    for text in ["Make it blue.".to_string(), "A long request. ".repeat(100)] {
        let n = p.follow_up(&t.id, &text, rx.clone()).await.unwrap();
        assert!(!n.route.as_ref().unwrap().lean);
        let n = p.override_route(&n.id, RouteOverrides { max_turns: Some(30), ..Default::default() }).unwrap();
        assert!(!n.route.as_ref().unwrap().lean, "also after an Expert change");
        p.execute(&n.id, rx.clone(), &mut |_| {}).await.unwrap();
        let runs = main_runs(e.dir.path());
        assert_eq!((tools_of(&runs[0]), tools_of(runs.last().unwrap())), (None, None), "same tools: the session's cache is kept");
    }
}

#[tokio::test]
async fn open_questions_are_typed_and_empty_answers_are_not_remembered() {
    let e = env(json!({
        "grill": {"ready": false, "clarity": "vague", "questions": [
            {"key": "facts", "question": "Which facts must it show?", "why": "w", "open": true, "options": [], "recommended": 0},
            {"key": "must", "question": "Anything it must not have?", "why": "w", "open": true, "options": [], "recommended": 0}
        ]},
        "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "judge"}}]), "small")
    }));
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start(&project, "Make me a page", rx.clone()).await.unwrap();
    assert_eq!(t.questions.len(), 2);
    let answers = vec![
        Answer { key: "facts".into(), question: t.questions[0].question.clone(), answer: "The shop is called Zoe, 3 rue Haute.".into() },
        Answer { key: "must".into(), question: t.questions[1].question.clone(), answer: "  ".into() },
    ];
    p.plan(&t.id, answers, rx).await.unwrap();
    let memory = e.store.memory(&project.id).unwrap();
    assert_eq!(memory.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["facts"], "an empty answer is not a preference");
    // What the brief call receives is tested in prompts.rs.
}

#[tokio::test]
async fn a_correction_of_a_page_is_photographed_for_the_user() {
    if baguette_core::screens::find_browser().is_none() {
        return;
    }
    let _alone = BROWSER.lock().await;
    let mut e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "x", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
        "task": {"files": {"index.html": "<h1>Bakery</h1>"}}
    }));
    let data = tempfile::tempdir().unwrap();
    e.store = Arc::new(Store::open(&data.path().join("baguette.db")).unwrap());
    let (_tx, rx) = watch::channel(false);
    let runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start(&e.store.upsert_project(e.dir.path()).unwrap(), "A page", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    let n = p.follow_up(&t.id, "Make it blue.", rx.clone()).await.unwrap();
    let n = p.execute(&n.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(n.attempts[0].screenshots.len(), 2, "no reviewer looks: the user must be able to");
}

#[tokio::test]
async fn every_run_records_the_use_of_the_week() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "The home page exists", "check": {"kind": "file_exists", "path": "index.html"}}]), "small"),
    }));
    let (_tx, rx) = watch::channel(false);
    let mut runner = Runner::new(fake_bin(), ConnectionMode::Subscription, None).unwrap();
    let store = e.store.clone();
    runner.on_rate_limit = Some(RateLimitHook(Arc::new(move |info| usage::record(&store, info, baguette_core::store::now_ts()).unwrap())));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    p.start(&project, "Create a website for my bakery", rx.clone()).await.unwrap();

    let s = usage::state(&e.store).unwrap();
    assert_eq!(s.seven_day.map(|w| w.pct), Some(52.0));
    assert_eq!(s.five_hour.map(|w| w.pct), Some(30.0));
    let v = usage::current_view(&e.store, Some(15.0), baguette_core::store::now_ts()).unwrap();
    // The first reading of the day is where today's share starts: nothing used yet.
    assert_eq!(v.used_today_pct, Some(0.0));
    assert_eq!(v.blocked_until, None);
    assert!(usage::check_new_request(&e.store, Some(15.0), baguette_core::store::now_ts()).is_ok());
}

/// Plays Anthropic's batch API: answers each request from the schema it carries, or not at all.
struct FakeBatches {
    /// None: every batch is refused.
    answers: Option<Value>,
    sent: std::sync::Mutex<Vec<Value>>,
}

impl baguette_core::claude::batch::Api for FakeBatches {
    fn send<'a>(
        &'a self,
        method: &'static str,
        path: &'a str,
        body: Option<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = baguette_core::Result<(u16, String)>> + Send + 'a>> {
        Box::pin(async move {
            let Some(answers) = &self.answers else { return Ok((400, "{}".into())) };
            if let Some(b) = body {
                self.sent.lock().unwrap().push(serde_json::from_str::<Value>(&b).unwrap()["requests"][0]["params"].clone());
                return Ok((200, json!({"id": "msgbatch_1"}).to_string()));
            }
            assert_eq!(method, "GET");
            if !path.ends_with("/results") {
                return Ok((200, json!({"processing_status": "ended"}).to_string()));
            }
            let last = self.sent.lock().unwrap().last().cloned().unwrap();
            let props = &last["output_config"]["format"]["schema"]["properties"];
            let text = match () {
                _ if props.get("questions").is_some() => answers["grill"].to_string(),
                _ if props.get("results").is_some() => answers["judge"].to_string(),
                _ if props.get("title").is_some() => answers["brief"].to_string(),
                _ => answers["question"].as_str().unwrap().to_string(),
            };
            let message = json!({"model": last["model"], "stop_reason": "end_turn", "content": [{"type": "text", "text": text}], "usage": {"input_tokens": 1_000_000, "output_tokens": 0}});
            Ok((200, json!({"custom_id": "baguette", "result": {"type": "succeeded", "message": message}}).to_string()))
        })
    }
}

fn runner_with_batches(answers: Option<Value>) -> (Runner, Arc<FakeBatches>) {
    use baguette_core::claude::batch::{Batch, Pace};
    let api = Arc::new(FakeBatches { answers, sent: Default::default() });
    let mut runner = Runner::new(fake_bin(), ConnectionMode::ApiKey, Some(Secret::new("sk-ant-api03-test-0123456789abcdefghij"))).unwrap();
    let ms = std::time::Duration::from_millis;
    let mut batch = Batch::new(api.clone());
    batch.pace = Pace { first: ms(2), longest: ms(2), max_wait: ms(2000), settle: ms(20) };
    runner.batch = Some(batch);
    (runner, api)
}

/// A million tokens of Sonnet 5.5 cost $2, and $1 deferred.
const HALF: f64 = 1.0;

#[tokio::test]
async fn only_requests_that_are_not_urgent_are_deferred_and_never_the_work_itself() {
    let criteria = json!([{"id": "c1", "description": "The page is clear", "check": {"kind": "judge"}}]);
    let scenario = json!({
        "grill": one_question(),
        "brief": brief(criteria.clone(), "small"),
        "task": {"files": {"index.html": "<h1>Bakery</h1>"}, "cost": 0.12},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "index.html"}]}]
    });
    let answers = json!({"grill": one_question(), "brief": brief(criteria, "small"), "judge": {"results": [{"id": "c1", "passed": true, "evidence": "seen in index.html"}]}});
    let e = env(scenario);
    let settings = Settings { screenshots: false, caps: Default::default(), ..e.settings.clone() };
    let (_tx, rx) = watch::channel(false);
    let (runner, api) = runner_with_batches(Some(answers));
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let answer = |t: &TaskRecord| vec![Answer { key: t.questions[0].key.clone(), question: t.questions[0].question.clone(), answer: "Classic".into() }];

    // Not urgent: preparation, brief and review are deferred, the work goes through Claude Code.
    let t = p.start_deferred(&project, "Create a website for my bakery", rx.clone()).await.unwrap();
    assert!(t.deferred && t.questions.len() == 1);
    let t = p.plan(&t.id, answer(&t), rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!(t.status, TaskStatus::Done, "{:?}", t.report);
    assert_eq!(t.report.as_ref().unwrap().items[0].evidence, "seen in index.html");
    assert_eq!(api.sent.lock().unwrap().len(), 3);
    assert_eq!(log(e.dir.path()).len(), 1, "one Claude Code call: the work");
    assert!((t.saved_usd - 3.0 * HALF).abs() < 1e-9, "{}", t.saved_usd);
    assert!((t.total_cost_usd - 3.0 * HALF - 0.12).abs() < 1e-9, "{}", t.total_cost_usd);
    assert!((e.store.spent().unwrap().today_usd - t.total_cost_usd).abs() < 1e-9, "the caps see the real price");

    // Any other request: nothing is deferred, although the setting is on.
    e.store.forget(&project.id, "visual_style").unwrap();
    let t = p.start(&project, "Create a website for my bakery", rx.clone()).await.unwrap();
    let t = p.plan(&t.id, answer(&t), rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert!(!t.deferred && t.saved_usd == 0.0);
    assert_eq!(api.sent.lock().unwrap().len(), 3);
    assert_eq!(log(e.dir.path()).len(), 5);
}

#[tokio::test]
async fn a_refused_batch_changes_nothing_but_the_price() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "ok", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}, "text": "Answer."},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "index.html shows ok"}]}]
    }));
    std::fs::write(e.dir.path().join("about.html"), "<p>about</p>").unwrap();
    let (_tx, rx) = watch::channel(false);
    let (runner, _) = runner_with_batches(None);
    let p = Pipeline { store: &e.store, runner: &runner, settings: &e.settings, entitlements: Entitlements::new(Plan::Pro) };
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let t = p.start_deferred(&project, "Make the page", rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx.clone(), &mut |_| {}).await.unwrap();
    assert_eq!((t.status, t.saved_usd), (TaskStatus::Done, 0.0));
    let q = p.ask_deferred(&project, "What is it?", rx, &mut |_| {}).await.unwrap();
    assert_eq!((q.status, q.attempts.len(), q.saved_usd), (TaskStatus::Done, 1, 0.0));
}

#[tokio::test]
async fn the_review_is_done_again_when_the_deferred_one_could_not_decide() {
    let e = env(json!({
        "grill": {"ready": true, "questions": []},
        "brief": brief(json!([{"id": "c1", "description": "It looks good", "check": {"kind": "judge"}}]), "small"),
        "task": {"files": {"index.html": "<h1>ok</h1>"}},
        "judge": [{"results": [{"id": "c1", "passed": true, "evidence": "seen on the picture"}]}]
    }));
    let (_tx, rx) = watch::channel(false);
    let (runner, api) = runner_with_batches(Some(json!({"grill": {"ready": true, "questions": [], "clarity": "vague"}, "brief": brief(json!([{"id": "c1", "description": "It looks good", "check": {"kind": "judge"}}]), "small"), "judge": {"results": []}})));
    let settings = Settings { caps: Default::default(), ..e.settings.clone() };
    let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
    let t = p.start_deferred(&e.store.upsert_project(e.dir.path()).unwrap(), "Make the page", rx.clone()).await.unwrap();
    let t = p.plan(&t.id, vec![], rx.clone()).await.unwrap();
    let t = p.execute(&t.id, rx, &mut |_| {}).await.unwrap();
    assert_eq!(t.report.as_ref().unwrap().items[0].evidence, "seen on the picture");
    assert_eq!(api.sent.lock().unwrap().len(), 3);
    assert!((t.saved_usd - 2.0 * HALF).abs() < 1e-9, "the useless review saved nothing: {}", t.saved_usd);
}

#[tokio::test]
async fn a_question_that_is_not_urgent_goes_with_the_whole_project() {
    use baguette_core::engine::prompts::NOT_ENOUGH;
    let e = env(json!({"task": {"text": "Asked as usual.", "cost": 0.02}}));
    std::fs::write(e.dir.path().join("index.html"), "<nav>Menu</nav>").unwrap();
    let settings = Settings { caps: Default::default(), ..e.settings.clone() };
    let (_tx, rx) = watch::channel(false);
    let project = e.store.upsert_project(e.dir.path()).unwrap();
    let ask = |answer: &str, settings: Settings| {
        let (runner, api) = runner_with_batches(Some(json!({"question": answer})));
        let (e, project, rx) = (&e, &project, rx.clone());
        async move {
            let p = Pipeline { store: &e.store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
            let t = p.ask_deferred(project, "Where is the menu?", rx, &mut |_| {}).await.unwrap();
            let sent = api.sent.lock().unwrap().clone();
            (t, sent)
        }
    };
    let (t, sent) = ask("In index.html.", settings.clone()).await;
    assert_eq!((t.status, t.attempts[0].summary.as_str()), (TaskStatus::Done, "In index.html."));
    assert!((t.saved_usd - HALF).abs() < 1e-9);
    let prompt = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("<nav>Menu</nav>") && !prompt.contains("Grep") && !prompt.contains(".fake-claude"), "{prompt}");
    assert!(sent[0]["output_config"].get("format").is_none());
    assert!(log(e.dir.path()).is_empty(), "Claude Code was not needed");

    // The files were not enough: asked as usual, and no saving is announced.
    let (t, _) = ask(NOT_ENOUGH, settings.clone()).await;
    assert_eq!((t.attempts.len(), t.attempts[0].summary.as_str(), t.saved_usd), (1, "Asked as usual.", 0.0));
    assert!((t.total_cost_usd - HALF - 0.02).abs() < 1e-9);

    // A cap it could go past, or a project too big: not deferred at all.
    let mut tight = settings.clone();
    tight.caps.per_task_usd = Some(0.05);
    assert!(ask("x", tight).await.1.is_empty());
    std::fs::write(e.dir.path().join("big.txt"), "a".repeat(60_000)).unwrap();
    assert!(ask("x", settings).await.1.is_empty());
}
