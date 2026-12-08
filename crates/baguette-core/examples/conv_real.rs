//! Real "continue here" and "start fresh with a summary" against the installed Claude Code
//! (subscription mode), headless. The folder must already hold a Claude Code conversation
//! had without Baguette (for example `claude -p "..."` run in it).
//! Usage: cargo run -p baguette-core --example conv_real -- <folder> continue|restart|quote "<request>"

use baguette_core::claude::{conversations, history, locate, ConnectionMode, Event, Runner};
use baguette_core::engine::task::{Pipeline, TaskRecord};
use baguette_core::entitlements::{Entitlements, Plan};
use baguette_core::settings::Settings;
use baguette_core::store::Store;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;
use tokio::sync::watch;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().ok_or("folder required")?);
    let mode = args.next().ok_or("continue or restart")?;
    let request = args.next().ok_or("request required")?;
    let folder = dir.canonicalize()?.to_string_lossy().trim_start_matches(r"\\?\").to_string();

    let projects_dir = history::projects_dir().ok_or("no home")?;
    let index = conversations::refresh(&projects_dir, &conversations::Index::default(), &history::Hide::usual(Vec::new()));
    let list = conversations::list(&index, &folder, &[folder.clone()], &HashMap::new(), &HashMap::new());
    // CONV=<start of an id> picks one; else the latest.
    let wanted = std::env::var("CONV").ok();
    let last = match &wanted {
        Some(id) => list.iter().find(|c| c.id.starts_with(id.as_str())),
        None => list.iter().max_by_key(|c| c.updated_at.clone()),
    }
    .ok_or("no conversation in this folder")?;
    let info = index.files.iter().find(|f| f.id == last.id).ok_or("not indexed")?;
    let conv = conversations::read(info, None).ok_or("unreadable")?;
    println!("== CONVERSATION {} \"{}\": {} entries, {} tokens, context {} tokens", &conv.id[..8], last.title, conv.entries.len(), last.tokens, conv.context_tokens);

    let store = Store::open(&dir.join(".baguette-e2e.db"))?;
    let settings = Settings { language: "fr".into(), ..Settings::default() };
    let runner = Runner::new(locate::find_claude().ok_or("claude not found")?, ConnectionMode::Subscription, None)?;
    let p = Pipeline { store: &store, runner: &runner, settings: &settings, entitlements: Entitlements::new(Plan::Trial) };
    let project = store.upsert_project(&dir)?;
    let (_tx, rx) = watch::channel(false);
    let t0 = Instant::now();

    let t: TaskRecord = if mode == "restart" {
        let handover = conversations::handover(&conv);
        println!("== HANDOVER ({} chars)\n{}\n== END HANDOVER", handover.chars().count(), handover);
        p.restart_with_summary(&project, &handover, &last.title, &request, rx.clone()).await?
    } else {
        p.continue_conversation(&project, std::path::Path::new(&info.file), &last.title, &request, rx.clone()).await?
    };
    println!("  resume_from: {:?}", t.resume_from);
    if let Some(spec) = &t.spec {
        println!("  title: {}  size: {:?}", spec.title, spec.size);
        for c in &spec.success_criteria {
            println!("  criterion [{}] {} ({})", c.id, c.description, c.check.kind());
        }
    }
    if let Some(q) = &t.quote {
        println!("  quote: likely ${:.3} (range ${:.3}-${:.3}), quota {:?}", q.likely_usd, q.low_usd, q.high_usd, q.quota.as_ref().map(|x| x.likely_pct));
    }
    println!("  prepare cost so far: ${:.4}", t.total_cost_usd);
    println!("  route model: {:?}  resume model: {:?}  resume context: {}", t.route.as_ref().map(|r| &r.model), t.resume_model, t.resume_context);
    if mode == "quote" {
        return Ok(());
    }

    println!("== RUN");
    let t = p
        .execute(&t.id, rx.clone(), &mut |ev| {
            if let Event::ToolUse { name, summary, .. } = &ev.event {
                println!("  - {name} {summary}");
            }
        })
        .await?;
    let a = t.last_attempt().unwrap();
    println!("  status: {:?}  turns: {}  run cost: ${:.4}  session: {:?}  error: {:?}", t.status, a.turns, a.cost_usd, a.session_id, a.error);
    println!("  summary: {}", a.summary.chars().take(400).collect::<String>());
    if let Some(rep) = &t.report {
        println!("== REPORT {:?}  passed {} failed {} pending {}", rep.verdict, rep.passed, rep.failed, rep.pending);
        for it in &rep.items {
            println!("  [{:?}] {} :: {}", it.status, it.description, it.evidence.lines().next().unwrap_or(""));
        }
    }
    println!("== TOTAL: ${:.4} in {:.0}s", t.total_cost_usd, t0.elapsed().as_secs_f64());
    Ok(())
}
