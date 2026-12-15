//! The real `baguette` program, from the keyboard to the files, against the fake Claude Code
//! (no tokens spent) and in folders of its own.

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Computer {
    dir: tempfile::TempDir,
}

struct Out {
    code: i32,
    text: String,
    errors: String,
}

/// Beside `baguette`; made here when only the tests of this crate are run.
fn fake_claude() -> PathBuf {
    static MADE: std::sync::Once = std::sync::Once::new();
    MADE.call_once(|| {
        let ok = Command::new(env!("CARGO")).args(["build", "-q", "-p", "fake-claude"]).current_dir(env!("CARGO_MANIFEST_DIR")).status().unwrap();
        assert!(ok.success());
    });
    PathBuf::from(env!("CARGO_BIN_EXE_baguette")).with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
}

impl Computer {
    fn new(scenario: Value) -> Computer {
        let c = Computer { dir: tempfile::tempdir().unwrap() };
        for d in ["bakery", "data", "claude"] {
            std::fs::create_dir(c.dir.path().join(d)).unwrap();
        }
        std::fs::write(c.project().join(".fake-claude.json"), scenario.to_string()).unwrap();
        // No pictures: these tests do not start a browser.
        assert_eq!(c.run(&["settings", "language", "en"]).code, 0);
        assert_eq!(c.run(&["settings", "connection", "subscription"]).code, 0);
        assert_eq!(c.run(&["settings", "screenshots", "off"]).code, 0);
        c
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("bakery")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_baguette"));
        c.args(args)
            .current_dir(self.project())
            .env("BAGUETTE_DATA_DIR", self.dir.path().join("data"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("claude"))
            .env("BATON_CLAUDE_BIN", fake_claude())
            .env_remove("BAGUETTE_INTERACTIVE");
        c
    }

    fn run(&self, args: &[&str]) -> Out {
        self.typed(self.command(args), "")
    }

    /// A conversation: what the person types, line by line.
    fn talk(&self, lines: &str) -> Out {
        let mut c = self.command(&[]);
        c.env("BAGUETTE_INTERACTIVE", "1");
        self.typed(c, lines)
    }

    fn typed(&self, mut c: Command, input: &str) -> Out {
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let o = child.wait_with_output().unwrap();
        Out { code: o.status.code().unwrap_or(-1), text: String::from_utf8(o.stdout).unwrap(), errors: String::from_utf8(o.stderr).unwrap() }
    }

    fn json(&self, args: &[&str]) -> Value {
        let o = self.run(&[args, &["--json"]].concat());
        serde_json::from_str(&o.text).unwrap_or_else(|e| panic!("{args:?}: {e}\n{}\n{}", o.text, o.errors))
    }

    fn page(&self) -> bool {
        self.project().join("index.html").is_file()
    }
}

fn bakery() -> Value {
    json!({
        "grill": {"ready": false, "questions": [{
            "key": "Visual Style", "question": "Which style for the site?", "why": "w", "recommended": 1,
            "options": [{"label": "Modern", "description": "d"}, {"label": "Classic", "description": "d"}]
        }]},
        "brief": {
            "title": "Bakery site", "role": "r", "context": "c", "objective": "o", "constraints": [],
            "deliverables": ["index.html"], "output_format": "List", "size": "small", "risks": [],
            "success_criteria": [
                {"id": "c1", "description": "The home page exists", "check": {"kind": "file_exists", "path": "index.html"}},
                {"id": "c2", "description": "You like it", "check": {"kind": "manual"}}
            ]
        },
        "task": {"files": {"index.html": "<h1>Dupont</h1>"}, "text": "I created the site.", "cost": 0.12}
    })
}

#[test]
fn a_task_command_by_command() {
    let c = Computer::new(bakery());
    // The question stops it; nothing has been done yet.
    let o = c.run(&["run", "a site for my bakery"]);
    assert_eq!(o.code, 3, "{}", o.errors);
    assert!(o.text.contains("Which style for the site?") && o.text.contains("--answer"), "{}", o.text);
    // With the answer, the price; still nothing done.
    let o = c.run(&["task", "last", "--answer", "2"]);
    assert_eq!(o.code, 0, "{}", o.errors);
    assert!(o.text.contains("Bakery site") && o.text.contains('%'), "{}", o.text);
    assert!(!c.page());
    // The work, then the proof.
    let o = c.run(&["task", "last", "run"]);
    assert_eq!(o.code, 0, "{}", o.errors);
    assert!(c.page() && o.text.contains("The home page exists"), "{}", o.text);
    let t = c.json(&["task", "last", "show"]);
    assert_eq!(t["report"]["passed"], 1);
    assert_eq!(c.run(&["task", "last", "tick", "2", "yes"]).code, 0);
    assert_eq!(c.json(&["task", "last", "show"])["report"]["passed"], 2);
    // Nothing is undone without a yes.
    assert_eq!(c.run(&["task", "last", "undo"]).code, 1);
    assert!(c.page());
    assert_eq!(c.run(&["task", "last", "undo", "--yes"]).code, 0);
    assert!(!c.page());
    assert!(c.run(&["timeline"]).text.contains("Bakery site"));
}

#[test]
fn one_command_does_it_all_for_a_program() {
    let c = Computer::new(bakery());
    let t = c.json(&["run", "a site for my bakery", "--yes"]);
    assert_eq!(t["status"], "done");
    assert!(c.page());
    assert_eq!(c.json(&["history"]).as_array().unwrap().len(), 1);
    // Any function of the engine, as the window calls it.
    assert_eq!(c.json(&["call", "task_list", r#"{"projectId":null}"#])[0]["id"], t["id"]);
    // An error is for the program too.
    let o = c.run(&["call", "nosuch", "--json"]);
    assert_eq!((o.code, serde_json::from_str::<Value>(&o.text).unwrap()["error"]["code"].is_string()), (1, true));
}

#[test]
fn where_the_money_went_and_the_monthly_alert() {
    let c = Computer::new(bakery());
    assert_eq!(c.run(&["settings", "spend-alert", "0.01"]).code, 0);
    let first = c.run(&["run", "a site for my bakery", "--answer", "1", "--yes"]);
    assert!(first.text.contains("Spending alert"), "{}\n{}", first.text, first.errors);
    let again = c.run(&["run", "a second page", "--answer", "1", "--yes"]);
    assert!(!again.text.contains("Spending alert"), "once a month: {}", again.text);
    let s = c.json(&["spending"]);
    assert_eq!(s["months"].as_array().unwrap().len(), 6);
    assert!(s["month_usd"].as_f64().unwrap() > 0.2, "{s}");
    assert_eq!(s["by_project"][0]["key"], "bakery");
    assert_eq!(s["by_project"][0]["tasks"], 2);
    assert!(s["by_model"].as_array().unwrap().iter().all(|l| l["key"].as_str().is_some_and(|k| k.starts_with("claude-"))), "every line knows its model: {s}");
    let text = c.run(&["spending"]).text;
    assert!(text.contains("This month, by model") && text.contains("has reached your alert"), "{text}");
}

#[test]
fn connectors_without_opening_claude_code() {
    let c = Computer::new(bakery());
    let names = |c: &Computer| c.json(&["connectors"]).as_array().unwrap().iter().map(|x| format!("{}={}", x["label"].as_str().unwrap(), x["state"].as_str().unwrap())).collect::<Vec<_>>();
    assert_eq!(names(&c), ["Gmail=connected"]);
    // Checked before Claude Code sees them.
    assert_ne!(c.run(&["connectors", "add", "--scope", "https://x.example/mcp"]).code, 0);
    assert_eq!(c.run(&["connectors", "add", "evil", "http://example.com/mcp"]).code, 1);
    assert_eq!(c.run(&["connectors", "add", "stripe", "https://mcp.stripe.com"]).code, 0);
    assert_eq!(names(&c), ["Gmail=connected", "stripe=needs_sign_in"]);
    assert_eq!(c.run(&["connectors", "sign-in", "stripe"]).code, 0);
    assert_eq!(names(&c), ["Gmail=connected", "stripe=connected"]);
    // The account's connectors are removed on claude.ai; ours only with a yes.
    assert!(c.run(&["connectors", "remove", "1"]).text.contains("claude.ai/settings/connectors"));
    assert_eq!(c.run(&["connectors", "remove", "2"]).code, 1);
    assert_eq!(c.run(&["connectors", "remove", "2", "--yes"]).code, 0);
    assert_eq!(names(&c), ["Gmail=connected"]);
    let log = std::fs::read_to_string(c.project().join(".fake-claude-mcp.log")).unwrap();
    assert!(log.contains(r#"["add","--transport","http","--scope","local","stripe","https://mcp.stripe.com"]"#), "{log}");
    assert!(!log.contains("evil") && !log.contains("Gmail\",\"remove"), "{log}");
}

#[test]
fn a_quote_alone_starts_nothing() {
    let c = Computer::new(bakery());
    assert_eq!(c.run(&["run", "a site", "--answer", "1", "--quote"]).code, 0);
    assert!(!c.page());
}

#[test]
fn a_conversation() {
    let c = Computer::new(bakery());
    let o = c.talk(
        "\n1\n\
         1\n\
         a site for my bakery\n2\n1\n\
         1\n\
         /settings lean off\n\
         ? how many pages\n\
         /nosuch\n\
         /quit\n",
    );
    assert_eq!(o.code, 0, "{}\n{}", o.text, o.errors);
    assert!(c.page(), "{}", o.text);
    // A command typed in the menu of the finished task is a command, not a change to make.
    assert!(o.text.contains("lean = "), "{}", o.text);
    assert!(o.text.contains("I created the site."));
    assert!(o.errors.contains("nosuch") || o.text.contains("nosuch"));
    let tasks = c.json(&["history"]);
    assert_eq!(tasks.as_array().unwrap().len(), 2, "{tasks}");
    assert_eq!(c.json(&["settings", "lean"]), false);
    // The first start is not asked again.
    let again = c.talk("/quit\n");
    assert!(!again.text.contains("1  English"), "{}", again.text);
}

#[test]
fn the_night_the_client_and_the_statement() {
    let c = Computer::new(bakery());
    assert_eq!(c.run(&["run", "a site", "--answer", "1", "--night"]).code, 0);
    assert!(!c.page());
    let o = c.run(&["night", "start", "--budget", "5", "--yes"]);
    assert_eq!(o.code, 0, "{}", o.errors);
    assert!(c.page());
    assert!(c.run(&["night", "report"]).text.contains("Bakery site"));

    for (field, value) in [("client", "=1+1; Dupont"), ("rate", "60")] {
        assert_eq!(c.run(&["client", "set", field, value]).code, 0);
    }
    assert_eq!(c.run(&["client", "time", "last", "30"]).code, 0);
    assert_eq!(c.run(&["client", "statement", "--csv", "s.csv"]).code, 0);
    let csv = std::fs::read_to_string(c.project().join("s.csv")).unwrap();
    assert!(csv.contains("Bakery site,1/2,30,30.00,30.00"), "{csv}");
}

#[test]
fn later_then_not_at_all() {
    let c = Computer::new(bakery());
    let o = c.run(&["run", "a site", "--later", "tomorrow"]);
    assert_eq!(o.code, 0, "{}", o.errors);
    assert!(c.run(&["waiting"]).text.contains("a site"));
    assert_eq!(c.run(&["waiting", "edit", "1", "a", "shop"]).code, 0);
    assert!(c.run(&["waiting"]).text.contains("a shop"));
    assert_eq!(c.run(&["waiting", "remove", "1"]).code, 0);
    assert!(!c.run(&["waiting"]).text.contains("a shop"));
}

#[test]
fn mistakes_are_said() {
    let c = Computer::new(bakery());
    for (args, code) in [(&["run"][..], 2), (&["run", "x", "--zz"], 2), (&["bogus"], 1), (&["settings", "autonomy", "wild"], 1), (&["task", "nosuch"], 1), (&[], 2)] {
        assert_eq!(c.run(args).code, code, "{args:?}");
    }
    // Not with a subscription: never turned on in silence.
    assert_eq!(c.run(&["settings", "not-urgent", "on"]).code, 1);
    // The whole home folder is not a project.
    let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
    assert_eq!(c.run(&["run", "x", "--project", &home]).code, 1);
}
