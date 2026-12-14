//! What needs a browser: the animated picture of a task and the PDF of a statement. The browser
//! of the computer does it, hidden, on a page made here; nothing goes out.

use base64::Engine;
use baguette_core::screens;
use std::path::Path;

/// `src/lib/demoPage.ts` (the drawing code of the window) in one file, made by
/// `npm run build:cli-demo`.
const DEMO: &str = include_str!("../assets/demo.js");

pub async fn demo(input: &serde_json::Value) -> Option<Vec<u8>> {
    // `<` cannot close the script from inside the data.
    let data = input.to_string().replace('<', "\\u003c");
    let html = format!("<!doctype html><meta charset=\"utf-8\"><pre id=\"out\"></pre><script type=\"application/json\" id=\"in\">{data}</script><script>{DEMO}</script>");
    let dom = screens::run_page(&screens::find_browser()?, html).await?;
    let b64 = dom.split("<pre id=\"out\">").nth(1)?.split("</pre>").next()?;
    let gif = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    gif.starts_with(b"GIF89a").then_some(gif)
}

/// False: no browser on this computer, or it could not.
pub async fn pdf(html: String, out: &Path) -> bool {
    match screens::find_browser() {
        Some(b) => screens::print_page(&b, html, out).await,
        None => false,
    }
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
