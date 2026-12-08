//! Indexes the real Claude Code history (read-only) and prints what Baguette shows for a folder.
//! cargo run -p baguette-core --example read_conversations -- <folder> [conversation id]
use baguette_core::claude::{conversations, history};
use std::collections::HashMap;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = history::projects_dir().expect("no home");
    let t = Instant::now();
    let index = conversations::refresh(&dir, &conversations::Index::default(), &history::Hide::usual(Vec::new()));
    println!("indexed {} conversations in {:?}", index.files.len(), t.elapsed());
    let t = Instant::now();
    let again = conversations::refresh(&dir, &index, &history::Hide::usual(Vec::new()));
    println!("second pass (cache) in {:?}, same: {}", t.elapsed(), again == index);
    let projects = vec![args[0].clone()];
    let list = conversations::list(&index, &args[0], &projects, &HashMap::new(), &HashMap::new());
    println!("{} conversations in {}", list.len(), args[0]);
    for c in list.iter().take(40) {
        println!("  {}  {}  {} tok ${:.2} | {}", &c.id[..8], c.title, c.tokens, c.cost_usd, c.subtitle.as_deref().unwrap_or("").chars().take(60).collect::<String>());
    }
    let total: u64 = list.iter().map(|c| c.tokens).sum();
    println!("project total: {total} tokens");
    if let Ok(q) = std::env::var("SEARCH") {
        let t = Instant::now();
        let hits = conversations::search(&index, &q, &projects, &HashMap::new());
        println!("search {q:?}: {} hits in {:?}", hits.len(), t.elapsed());
        for h in hits.iter().take(5) {
            println!("  {} ({}) {}", h.title, h.count, h.snippet);
        }
    }
    for s in conversations::suggestions(&index, &projects, &history::Hide::usual(Vec::new())).iter().take(12) {
        println!("suggested: {} ({}) {}", s.path, s.conversations, s.title.as_deref().unwrap_or(""));
    }
    if let Some(id) = args.get(1) {
        let info = index.files.iter().find(|f| f.id.starts_with(id.as_str())).expect("not found");
        let c = conversations::read(info, None).unwrap();
        println!("read {}: {} entries, {} files, folder {}", c.id, c.entries.len(), c.files.len(), c.folder);
    }
}
