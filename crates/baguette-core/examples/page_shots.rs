//! Photographs and measures a page exactly as Baguette does after a task, without any model call.
//! Usage: cargo run -p baguette-core --example page_shots -- <page.html> <output folder>

use baguette_core::screens;
use std::path::Path;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [page, out] = args.as_slice() else { return Err("usage: page_shots <page.html> <output folder>".into()) };
    let browser = screens::find_browser().ok_or("no Edge, Chrome or Chromium on this computer")?;
    let clock = std::time::Instant::now();
    for s in screens::capture(&browser, Path::new(page), Path::new(out)).await? {
        println!("{} {}x{} | measure {:?} | sheet {}", s.device, s.width, s.height, s.measure, s.sheet.as_deref().unwrap_or("none"));
    }
    println!("{:.1}s", clock.elapsed().as_secs_f64());
    Ok(())
}
