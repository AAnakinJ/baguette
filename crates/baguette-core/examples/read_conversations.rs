//! Reads the real Claude Code history of a folder (read-only) and prints what Baguette shows.
//! cargo run -p baguette-core --example read_conversations -- <folder> [conversation id]
use baguette_core::claude::{conversations, history};
use std::collections::HashMap;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = history::projects_dir().expect("no home");
    let t = Instant::now();
    let list = conversations::list(&dir, &args[0], &HashMap::new());
    println!("{} conversations in {:?}", list.len(), t.elapsed());
    for c in list.iter().take(8) {
        println!("  {}  {:>9} B  {}", c.id, c.size_bytes, c.title);
    }
    let id = args.get(1).cloned().unwrap_or_else(|| list[0].id.clone());
    let t = Instant::now();
    let c = conversations::read(&dir, &args[0], &id, None).expect("not found");
    let json = serde_json::to_string(&c).unwrap();
    println!("read {} in {:?}: {} entries ({} skipped), {} files, {} KB of JSON", id, t.elapsed(), c.entries.len(), c.skipped, c.files.len(), json.len() / 1024);
    let mut kinds: HashMap<&str, usize> = HashMap::new();
    for e in &c.entries {
        let k = match e { conversations::Entry::You { .. } => "you", conversations::Entry::Claude { .. } => "claude", conversations::Entry::Plan { .. } => "plan", conversations::Entry::Steps { .. } => "steps", conversations::Entry::Action { .. } => "action" };
        *kinds.entry(k).or_default() += 1;
    }
    println!("{kinds:?}");
    if std::env::var("SHOW_YOU").is_ok() {
        for e in &c.entries {
            if let conversations::Entry::You { text, .. } = e {
                println!("  YOU: {}", text.chars().take(90).collect::<String>().replace(char::from(10), " "));
            }
        }
    }
    println!("keep days: {}", conversations::keep_days(&conversations::config_dir().unwrap()));
}
