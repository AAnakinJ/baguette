//! Downloads the suggested skills from their official repositories into a test folder and
//! prints what the antivirus says about each (nothing is executed).
//! cargo run -p baguette-core --example skills_real -- <empty folder>
use baguette_core::skillhub::{self, Curl};
use baguette_core::skillscan::SkillPolicy;
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("folder required"));
    std::fs::create_dir_all(&dir).unwrap();
    for e in skillhub::CATALOG {
        let o = skillhub::install(&Curl, e.id, &dir, SkillPolicy::Standard).await;
        let r = o.report.as_ref();
        println!("{:<26} score {:>3} {:<9} files {:>3} error {:?}", e.id, r.map_or(0, |r| r.score), r.map_or("-".into(), |r| format!("{:?}", r.verdict)), r.map_or(0, |r| r.files), o.error);
        for f in r.map(|r| r.findings.as_slice()).unwrap_or_default().iter().take(6) {
            println!("    {:?} {} {}:{} {}", f.severity, f.kind, f.path, f.line, f.excerpt.chars().take(90).collect::<String>());
        }
    }
}
