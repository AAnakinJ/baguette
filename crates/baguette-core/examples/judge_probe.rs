//! Runs Baguette's reviewer on finished pages, exactly as after a task (photos included), without
//! doing the work again: the criteria come from the task saved in a benchmark database. Used to
//! compare reviewer models on pages whose defects are known.
//! Usage (from the repository root):
//!   cargo run -p baguette-core --example judge_probe -- <task .db> <page folder> [<task .db> <page folder>...]
//! The folder is copied first: nothing is written into it. The reviewer's model is the one the app
//! would use with the installed Claude Code; set BAGUETTE_PROBE_MODEL (haiku, sonnet...) to try another.

use baguette_core::claude::{locate, ConnectionMode, Runner};
use baguette_core::engine::task::TaskRecord;
use baguette_core::engine::verify::{self, VerifyInput};
use baguette_core::screens;
use baguette_core::store::Store;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use tokio::sync::watch;

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        // Sites with several languages keep pages in sub-folders (en/, css/, js/): copy them too.
        if e.file_type()?.is_file() {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        } else if e.file_type()?.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Every file under `dir`, as paths relative to `root` with forward slashes ("en/index.html").
fn files(root: &Path, dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(root, &p));
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    out
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.len() % 2 != 0 {
        return Err("usage: judge_probe <task .db> <page folder> [...]".into());
    }
    let runner = Runner::new(locate::find_claude().ok_or("claude not found")?, ConnectionMode::Subscription, None)?;
    let browser = screens::find_browser().ok_or("no Edge, Chrome or Chromium on this computer")?;
    let version = baguette_core::claude::auth::version(&runner.binary).await.ok().and_then(|v| baguette_core::claude::auth::parse_semver(&v));
    let model = std::env::var("BAGUETTE_PROBE_MODEL").unwrap_or_else(|_| baguette_core::engine::helper_model(version).to_string());
    println!("reviewer model: {model}");
    let mut total = 0.0;
    for pair in args.chunks(2) {
        // A copy of the database: opening a store may add tables to it.
        let work = tempfile::tempdir()?;
        std::fs::copy(&pair[0], work.path().join("task.db"))?;
        let store = Store::open(&work.path().join("task.db"))?;
        let json = store.list_task_json(None, 1)?.into_iter().next().ok_or("no task in this database")?;
        let task: TaskRecord = serde_json::from_str(&json)?;
        let spec = task.spec.ok_or("the task has no brief")?;
        let dir = work.path().join("project");
        copy(Path::new(&pair[1]), &dir)?;
        let shots = screens::capture(&browser, &dir.join("index.html"), &work.path().join("shots")).await.unwrap_or_default();
        let changed = files(&dir, &dir);
        let (approved, manual) = (HashSet::new(), HashMap::new());
        let (_tx, rx) = watch::channel(false);
        let started = std::time::Instant::now();
        let report = verify::verify(
            &runner,
            VerifyInput {
                spec: &spec,
                cwd: &dir,
                lang: "en",
                approved_commands: &approved,
                manual: &manual,
                command_timeout: Duration::from_secs(60),
                screenshots: &shots,
                changed: &changed,
                budget_usd: 1.0,
                helper_model: &model,
                deferred: false,
            },
            rx,
        )
        .await?;
        total += report.judge_cost_usd;
        println!("\n## {} | {} ({:.0} s, ${:.3})", spec.title, pair[1], started.elapsed().as_secs_f64(), report.judge_cost_usd);
        for item in &report.items {
            let evidence: String = item.evidence.chars().take(220).collect();
            println!("  {} [{}] {:?}{} {} | {}", item.id, item.kind, item.status, if item.proven { " proven" } else { "" }, item.description, evidence.replace('\n', " "));
        }
    }
    println!("\ntotal reviewer cost ${total:.3}");
    Ok(())
}
