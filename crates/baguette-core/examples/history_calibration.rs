//! What the user's Claude Code history says about the cost of a new request (read-only): the
//! calibration the quote uses before Baguette has measured tasks of its own.
//! cargo run -p baguette-core --example history_calibration
use baguette_core::claude::{conversations, history};
use baguette_core::quote;

fn main() {
    let dir = history::projects_dir().expect("no home");
    let index = conversations::refresh(&dir, &conversations::Index::default(), &history::Hide::usual(Vec::new()));
    let firsts = index.files.iter().filter(|f| f.first_request.is_some()).count();
    println!("{} conversations, {} with a first request", index.files.len(), firsts);
    let mut r = conversations::history_calibration(&index);
    let (lo, mid, hi, ok) = quote::ratios(&r);
    println!("{} ratios | quote low {lo:.2} likely {mid:.2} high {hi:.2} (calibrated {ok})", r.len());
    if r.len() >= 3 {
        r.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let q = |p: f64| r[((r.len() - 1) as f64 * p) as usize];
        println!("p10 {:.2} p25 {:.2} p50 {:.2} p75 {:.2} p90 {:.2}", q(0.1), q(0.25), q(0.5), q(0.75), q(0.9));
    }
}
