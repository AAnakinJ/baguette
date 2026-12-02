//! Client benchmark: how much does it take, in total, until a client is satisfied?
//! A = Claude Code alone, B = Baguette. The client of bench/clients.json starts with a vague
//! request, answers questions from either side with the same rule, then asks for what is missing
//! (at most 3 wishes per message, at most 6 rounds). Everything spent on the way is counted.
//!
//! Usage (from the repository root):
//!   cargo run -p baguette-core --example client_bench -- --client all --mode ab --runs 3
//! Options: --client <id[,id...]|all>  --mode a|b|ab  --runs N  --out bench/results
//!          --first-run N  (to spread the runs over several days; the sides keep alternating)
//!          --seed <file>  (tests: copied as .fake-claude.json into every project folder)
//!          --work <dir>   (default: baguette-bench in the home folder)
//! A usage limit stops the benchmark; the sessions already finished are kept.
//!
//! Version 2 (2026-11-30). Version 1 ran inside this repository: agents loaded its Claude Code
//! memory, could list its files, and a page written outside the project folder was not seen. Now
//! each session has a folder of its own, outside any repository, with a neutral name and nothing
//! beside it, and the client says so when nothing was delivered.
//!
//! Version 3 (2026-12-01). The client of version 2 only read sentences ending with "?": a numbered
//! list asking for the date and the place went unanswered, at the expense of Claude Code alone. Now
//! it reads the whole message. On both sides, no browser is downloaded and no window is opened on
//! the owner's computer.
//!
//! Version 4 (2026-12-01). New checks (checks.rs), compared beforehand with judgements made by eye on
//! every version already delivered: --calibrate <dir> does it again, without any model call. The
//! client only says that its folder is empty when it is. Requests, wishes and topics are the same
//! since they were frozen.

use baguette_core::claude::{locate, ConnectionMode, Control, Invocation, PermissionMode, Runner, TokenUsage};
use baguette_core::engine::grill::{Answer, Question};
use baguette_core::engine::routing;
use baguette_core::engine::task::{Pipeline, TaskRecord, TaskStatus};
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::settings::{Irreversible, Settings};
use baguette_core::store::Store;
use serde::Serialize;
use serde_json::Value;
mod checks;
use checks::{files, unmet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio::sync::watch;

const MAX_ROUNDS: u32 = 6;
const PER_MESSAGE: usize = 3;
const NO_PREFERENCE: &str = "No preference, choose what you think is best.";

#[derive(Default, Clone, Serialize)]
struct Spent {
    /// Claude Code's own figure.
    cli_usd: f64,
    usage: TokenUsage,
    /// Tokens read from a cache written before the session: counted as written by the cold cost.
    warm: u64,
    seconds: f64,
}

#[derive(Serialize)]
struct Session {
    client: String,
    mode: String,
    run: u32,
    /// Where the agent worked: to read its transcript and what it delivered.
    folder: String,
    /// Questions asked before building, and how many of them reached a hidden wish.
    questions: usize,
    useful_answers: usize,
    /// Messages asking for corrections.
    rounds: u32,
    satisfied: bool,
    /// Wishes not met after the first build, then after each round.
    unmet: Vec<Vec<String>>,
    first: Spent,
    total: Spent,
    error: Option<String>,
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &dst.join(e.file_name()))?;
        } else {
            std::fs::copy(e.path(), dst.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// The wishes a question touches: the same rule for both sides.
fn touched<'a>(client: &'a Value, text: &str) -> Vec<&'a Value> {
    let words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphanumeric()).map(str::to_string).collect();
    let joined = format!(" {} ", words.join(" "));
    client["wishes"]
        .as_array()
        .unwrap()
        .iter()
        // A topic matches the start of a word ("regist" covers "registration"), not its middle.
        .filter(|w| w["topics"].as_array().unwrap().iter().any(|t| joined.contains(&format!(" {}", t.as_str().unwrap()))))
        .collect()
}

fn say(wishes: &[&Value]) -> String {
    wishes.iter().map(|w| w["say"].as_str().unwrap()).collect::<Vec<_>>().join(" ")
}

fn complaint(missing: &[&Value], again: bool) -> String {
    let list = missing.iter().take(PER_MESSAGE).map(|w| format!("- {}", w["say"].as_str().unwrap())).collect::<Vec<_>>().join("\n");
    let opening = if again { "I looked at the files again, and they did not change. These things are still not what I wanted:" } else { "Thanks. A few things are not what I wanted:" };
    format!("{opening}\n{list}")
}

/// What the client says when a message delivered nothing. Never a false thing: a folder that holds
/// files is not empty.
fn nothing_new(dir: &Path) -> &'static str {
    if state(dir).is_empty() {
        "I do not see anything in my project folder. Please put the result there, as files."
    } else {
        "Nothing has changed in my project folder. Please do it there, in the files."
    }
}

/// Every file of a project with its content, to know whether a message delivered something.
fn state(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v = Vec::new();
    files(dir, &mut v);
    v.into_iter().map(|p| (p.clone(), std::fs::read(p).unwrap_or_default())).collect()
}

/// A folder no agent can learn anything from: outside any repository, alone in its parent.
fn fresh_folder(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join(uuid::Uuid::new_v4().to_string()).join("my-project");
    std::fs::create_dir_all(&dir)?;
    assert!(!dir.ancestors().any(|a| a.join(".git").exists()), "the work folder must be outside any repository: {}", dir.display());
    Ok(dir)
}

/// What both sides may not do to the owner's computer: the same file for both, read by Claude Code
/// itself. Not counted as delivered (names starting with a dot never are).
fn protect_the_computer(dir: &Path) -> std::io::Result<()> {
    let mut deny = Vec::new();
    for c in ["start", "explorer", "explorer.exe", "cmd /c start", "cmd //c start", "cmd.exe /c start", "npx playwright install", "npx -y playwright install", "npx --yes playwright install"] {
        deny.extend([format!("Bash({c}:*)"), format!("Bash({c} *)"), format!("PowerShell({c} *)")]);
    }
    deny.extend(["Start-Process", "saps", "Invoke-Item", "ii"].map(|c| format!("PowerShell({c} *)")));
    std::fs::create_dir_all(dir.join(".claude"))?;
    std::fs::write(dir.join(".claude").join("settings.json"), serde_json::json!({ "permissions": { "deny": deny } }).to_string())
}

/// The lines of a message that ask something: a question, or an item of a list when the message
/// asks at all. Only used to count them.
fn asking_lines(text: &str) -> Vec<&str> {
    if !text.contains('?') && !text.contains(':') {
        return vec![];
    }
    let item = |l: &str| l.starts_with(['-', '*', '•']) || l.split_once(['.', ')']).is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    text.lines().map(str::trim).filter(|l| l.contains('?') || item(l)).collect()
}

/// What the client answers to a message that asks instead of building: every wish the message
/// touches, wherever it does. Generous on purpose: Baguette's questions are matched one by one.
fn reply(client: &Value, text: &str) -> String {
    let t = touched(client, text);
    let mut answer = if t.is_empty() { NO_PREFERENCE.to_string() } else { say(&t) };
    if client["fixture"].is_string() {
        answer.push_str(" It is about the program that is in this folder.");
    }
    format!("{answer}\nFor the rest, choose what you think is best. Please build it now.")
}

/// One message to Claude Code alone.
async fn say_to_a(runner: &Runner, text: &str, dir: &Path, session: &mut Option<String>, spent: &mut Spent) -> Result<String, String> {
    let mut inv = Invocation::new(text, dir);
    inv.permission_mode = Some(PermissionMode::AcceptEdits);
    inv.allowed_tools = ["Read", "Glob", "Grep", "Edit", "Write", "MultiEdit", "NotebookEdit", "TodoWrite", "Task", "Bash", "PowerShell", "WebFetch", "WebSearch"].iter().map(|s| s.to_string()).collect();
    inv.disallowed_tools = routing::irreversible_deny_rules(&Irreversible::default());
    // A benchmark must never try to publish a page on the owner's account.
    inv.disallowed_tools.push("Artifact".into());
    inv.resume_session = session.clone();
    let started = Instant::now();
    let (_tx, rx) = watch::channel(false);
    let o = runner.run(&inv, rx, |_| Control::Continue).await.map_err(|e| e.to_string())?;
    spent.seconds += started.elapsed().as_secs_f64();
    spent.cli_usd += o.cost_usd();
    let r = o.result.clone().unwrap_or_default();
    spent.usage.add(if r.usage.total() > 0 { &r.usage } else { &o.usage });
    if session.is_none() {
        spent.warm += o.first_cache_read;
    }
    *session = o.session_id.clone().or(session.take());
    match o.api_error.clone().or_else(|| r.is_error.then(|| r.text.clone())) {
        Some(e) => Err(e),
        None => Ok(r.text),
    }
}

async fn run_a(runner: &Runner, client: &Value, dir: &Path, bench: &Path, s: &mut Session) -> Result<(), String> {
    let mut session = None;
    let before = state(dir);
    let mut text = say_to_a(runner, client["request"].as_str().unwrap(), dir, &mut session, &mut s.total).await?;
    // It may ask instead of building: the client answers, like any client would (twice at most).
    for _ in 0..2 {
        if state(dir) != before {
            break;
        }
        let asked = asking_lines(&text);
        if asked.is_empty() {
            text = say_to_a(runner, nothing_new(dir), dir, &mut session, &mut s.total).await?;
            continue;
        }
        s.questions += asked.len();
        s.useful_answers += asked.iter().filter(|q| !touched(client, q).is_empty()).count();
        text = say_to_a(runner, &reply(client, &text), dir, &mut session, &mut s.total).await?;
    }
    s.first = s.total.clone();
    let mut again = false;
    loop {
        let missing = unmet(client, dir, bench);
        s.unmet.push(missing.iter().map(|w| w["id"].as_str().unwrap().to_string()).collect());
        s.satisfied = missing.is_empty();
        if s.satisfied || s.rounds == MAX_ROUNDS {
            return Ok(());
        }
        s.rounds += 1;
        let still = state(dir);
        let words = if still.is_empty() { nothing_new(dir).to_string() } else { complaint(&missing, again) };
        say_to_a(runner, &words, dir, &mut session, &mut s.total).await?;
        again = state(dir) == still;
    }
}

fn answers(client: &Value, questions: &[Question], s: &mut Session) -> Vec<Answer> {
    questions
        .iter()
        .map(|q| {
            let t = touched(client, &q.question);
            s.questions += 1;
            s.useful_answers += usize::from(!t.is_empty());
            Answer { key: q.key.clone(), question: q.question.clone(), answer: if t.is_empty() { NO_PREFERENCE.to_string() } else { say(&t) } }
        })
        .collect()
}

/// One message through Baguette: prepared, answered, run, checked, corrected once by the app.
async fn through_b(p: &Pipeline<'_>, t: TaskRecord, client: &Value, s: &mut Session, started: Instant) -> Result<TaskRecord, String> {
    let (_tx, rx) = watch::channel(false);
    let e = |e: baguette_core::Error| format!("{}: {e}", e.code());
    let t = if t.status == TaskStatus::Draft {
        let a = answers(client, &t.questions, s);
        p.plan(&t.id, a, rx.clone()).await.map_err(e)?
    } else {
        t
    };
    let t = p.execute(&t.id, rx, &mut |_| {}).await.map_err(e)?;
    s.total.seconds += started.elapsed().as_secs_f64();
    s.total.cli_usd += t.total_cost_usd;
    s.total.usage.add(&t.usage);
    s.total.warm += t.warm_tokens;
    Ok(t)
}

async fn run_b(runner: &Runner, client: &Value, dir: &Path, bench: &Path, db: &Path, s: &mut Session) -> Result<(), String> {
    let store = Store::open(db).map_err(|e| e.to_string())?;
    let mut settings = Settings { language: "en".into(), ..Settings::default() };
    settings.caps.per_task_usd = None;
    let p = Pipeline { store: &store, runner, settings: &settings, entitlements: Entitlements::new(Plan::Pro) };
    let e = |e: baguette_core::Error| format!("{}: {e}", e.code());
    let project = store.upsert_project(dir).map_err(e)?;
    let (_tx, rx) = watch::channel(false);
    let started = Instant::now();
    let t = p.start(&project, client["request"].as_str().unwrap(), rx.clone()).await.map_err(e)?;
    let empty = state(dir);
    let mut t = through_b(&p, t, client, s, started).await?;
    if state(dir) == empty {
        let started = Instant::now();
        let n = p.follow_up(&t.id, nothing_new(dir), rx.clone()).await.map_err(e)?;
        t = through_b(&p, n, client, s, started).await?;
    }
    s.first = s.total.clone();
    let mut again = false;
    loop {
        let missing = unmet(client, dir, bench);
        s.unmet.push(missing.iter().map(|w| w["id"].as_str().unwrap().to_string()).collect());
        s.satisfied = missing.is_empty();
        if s.satisfied || s.rounds == MAX_ROUNDS {
            return Ok(());
        }
        s.rounds += 1;
        let started = Instant::now();
        let still = state(dir);
        let words = if still.is_empty() { nothing_new(dir).to_string() } else { complaint(&missing, again) };
        let n = p.follow_up(&t.id, &words, rx.clone()).await.map_err(e)?;
        t = through_b(&p, n, client, s, started).await?;
        again = state(dir) == still;
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |k: &str, d: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| d.to_string());
    let (only, mode, runs, out, seed) = (arg("--client", "all"), arg("--mode", "ab"), arg("--runs", "1").parse::<u32>()?, PathBuf::from(arg("--out", "bench/results")), arg("--seed", ""));
    let bench = std::env::current_dir()?.join("bench");
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(bench.join("clients.json"))?)?;
    let calibration = arg("--calibrate", "");
    if !calibration.is_empty() {
        let (n, wrong) = checks::calibrate(&spec, Path::new(&calibration), &bench)?;
        wrong.iter().for_each(|w| println!("{w}"));
        println!("{n} judgements, {} disagreements", wrong.len());
        std::process::exit(i32::from(!wrong.is_empty()));
    }
    let runner = Runner::new(locate::find_claude().ok_or("claude not found")?, ConnectionMode::Subscription, None)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).ok_or("no home folder")?;
    let root = PathBuf::from(arg("--work", &home.join("baguette-bench").to_string_lossy()));
    let projects = root.join("projects");
    // Baguette's records stay away from the folders the agents work in.
    let records = bench.join("work").join(format!("client-{stamp}"));
    std::fs::create_dir_all(&records)?;
    std::fs::create_dir_all(&out)?;
    // Read by the installers themselves: an agent that tries anyway downloads nothing.
    std::env::set_var("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD", "1");
    std::env::set_var("PUPPETEER_SKIP_DOWNLOAD", "1");
    let mut sessions: Vec<Session> = Vec::new();

    let first_run = arg("--first-run", "1").parse::<u32>()?;
    'all: for run in first_run..first_run + runs {
        for client in spec["clients"].as_array().unwrap() {
            let id = client["id"].as_str().unwrap();
            if only != "all" && !only.split(',').any(|c| c.trim() == id) {
                continue;
            }
            // Sides alternate, so that neither always runs first on a warm or cold cache.
            let order: Vec<char> = if run % 2 == 1 { vec!['a', 'b'] } else { vec!['b', 'a'] };
            for m in order.into_iter().filter(|m| mode.contains(*m)) {
                let dir = fresh_folder(&projects)?;
                match client["fixture"].as_str() {
                    Some(f) => copy_dir(&bench.join("fixtures").join(f), &dir)?,
                    None => {}
                }
                protect_the_computer(&dir)?;
                if !seed.is_empty() {
                    std::fs::copy(&seed, dir.join(".fake-claude.json"))?;
                }
                println!("== {id} | {} | run {run}", m.to_ascii_uppercase());
                let mut s = Session { client: id.into(), mode: m.to_ascii_uppercase().to_string(), run, folder: dir.display().to_string(), questions: 0, useful_answers: 0, rounds: 0, satisfied: false, unmet: vec![], first: Spent::default(), total: Spent::default(), error: None };
                let r = if m == 'a' { run_a(&runner, client, &dir, &bench, &mut s).await } else { run_b(&runner, client, &dir, &bench, &records.join(format!("{id}-{run}.db")), &mut s).await };
                s.error = r.err();
                println!(
                    "   satisfied {} after {} corrections | unmet {:?} | questions {} (useful {}) | first ${:.3} total ${:.3} | {} tokens | {:.0}s | error {:?}",
                    s.satisfied,
                    s.rounds,
                    s.unmet.iter().map(Vec::len).collect::<Vec<_>>(),
                    s.questions,
                    s.useful_answers,
                    s.first.cli_usd,
                    s.total.cli_usd,
                    s.total.usage.total(),
                    s.total.seconds,
                    s.error
                );
                let limited = s.error.as_deref().is_some_and(|e| e.contains("rate_limit"));
                sessions.push(s);
                // Written after every session: nothing is lost if the machine or the quota stops.
                std::fs::write(out.join(format!("clients-{stamp}.json")), serde_json::to_string_pretty(&sessions)?)?;
                if limited {
                    println!("   usage limit: stopping, the sessions already finished are kept");
                    break 'all;
                }
            }
        }
    }
    println!("results: {}", out.join(format!("clients-{stamp}.json")).display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Value {
        serde_json::json!({"wishes": [
            {"id": "date", "say": "On Monday.", "topics": ["date", "when"]},
            {"id": "place", "say": "At the town hall.", "topics": ["address", "location"]},
            {"id": "colour", "say": "In red.", "topics": ["colour", "style"]}
        ]})
    }

    /// The very shape of the message that went unanswered in version 2.
    #[test]
    fn a_numbered_list_is_answered_like_questions() {
        let text = "To build this I need a few details:\n\n1. **Name**\n2. **Date & time** of the event\n3. **Location/address**\n4. Any extras (free?)\n\nThen I'll build it.";
        let r = reply(&client(), text);
        assert!(r.contains("On Monday.") && r.contains("At the town hall."), "{r}");
        assert!(!r.contains("In red."), "only what the message touches");
        assert_eq!(asking_lines(text).len(), 4);
    }

    #[test]
    fn lists_without_a_question_mark_are_questions_too() {
        assert_eq!(asking_lines("Please send me:\n- the date\n- the location").len(), 2);
        assert!(reply(&client(), "Please send me:\n- the date\n- the location").contains("town hall"));
        assert!(asking_lines("I will build it later.").is_empty());
    }

    #[test]
    fn the_client_never_says_a_false_thing() {
        let d = tempfile::tempdir().unwrap();
        assert!(nothing_new(d.path()).contains("do not see anything"));
        std::fs::write(d.path().join("index.html"), "<p>").unwrap();
        assert!(nothing_new(d.path()).contains("Nothing has changed"), "{}", nothing_new(d.path()));
        let c = client();
        let w: Vec<&Value> = c["wishes"].as_array().unwrap().iter().collect();
        assert!(complaint(&w, false).starts_with("Thanks.") && complaint(&w, false).contains("- On Monday."));
        assert!(complaint(&w, true).starts_with("I looked at the files again, and they did not change."));
    }

    #[test]
    fn the_client_says_which_program_it_is_about() {
        let mut c = client();
        assert!(!reply(&c, "Which list do you mean?").contains("in this folder"));
        assert!(reply(&c, "Which list do you mean?").starts_with(NO_PREFERENCE));
        c["fixture"] = "todo".into();
        assert!(reply(&c, "Which list do you mean?").contains("the program that is in this folder"));
    }

    #[test]
    fn the_protection_is_not_a_delivery() {
        let d = tempfile::tempdir().unwrap();
        let empty = state(d.path());
        protect_the_computer(d.path()).unwrap();
        assert!(state(d.path()) == empty, "nothing counted as delivered");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".claude/settings.json")).unwrap()).unwrap();
        let deny = v["permissions"]["deny"].as_array().unwrap();
        for rule in ["Bash(start:*)", "Bash(npx --yes playwright install:*)", "PowerShell(Start-Process *)"] {
            assert!(deny.iter().any(|d| d == rule), "{rule}");
        }
    }
}
