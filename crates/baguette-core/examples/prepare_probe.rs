//! Shows the questions Baguette would ask for a request, without doing the work: one helper
//! call per request (a few cents). Used to try changes to the question rules on requests that
//! are not those of a benchmark.
//! Usage (from the repository root):
//!   cargo run -p baguette-core --example prepare_probe -- <project folder or "-" for an empty one> "<request>" [...]
//! Folders and requests come in pairs. The folder is copied: nothing is written into it.

use baguette_core::claude::{locate, ConnectionMode, Runner};
use baguette_core::engine::task::Pipeline;
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::settings::Settings;
use baguette_core::store::Store;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.len() % 2 != 0 {
        return Err("usage: prepare_probe <folder|-> <request> [<folder|-> <request>...]".into());
    }
    let runner = Runner::new(locate::find_claude().ok_or("claude not found")?, ConnectionMode::Subscription, None)?;
    let settings = Settings { language: "en".into(), ..Settings::default() };
    let mut total = 0.0;
    for pair in args.chunks(2) {
        let work = tempfile::tempdir()?;
        let dir: PathBuf = work.path().join("project");
        if pair[0] == "-" {
            std::fs::create_dir_all(&dir)?;
        } else {
            copy(Path::new(&pair[0]), &dir)?;
        }
        let store = Store::open(&work.path().join("probe.db"))?;
        let p = Pipeline { store: &store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
        let project = store.upsert_project(&dir)?;
        let (_tx, rx) = watch::channel(false);
        let t = p.start(&project, &pair[1], rx).await?;
        total += t.total_cost_usd;
        println!("\n## {} (${:.3})", pair[1], t.total_cost_usd);
        if t.questions.is_empty() {
            println!("  no question{}", if t.spec.is_some() { ", brief written at once" } else { "" });
        }
        // The brief, when it came at once: what the agent will be asked and how it will be checked.
        if let Some(spec) = &t.spec {
            println!("  role: {}", spec.role);
            for c in &spec.constraints {
                println!("  - {c}");
            }
            for c in &spec.success_criteria {
                println!("  {} [{}] {}", c.id, c.check.kind(), c.description);
            }
        }
        for q in &t.questions {
            println!("  ? [{}] {}", q.key, q.question);
            for o in &q.options {
                println!("      - {}: {}", o.label, o.description);
            }
        }
    }
    println!("\ntotal ${total:.3}");
    Ok(())
}
