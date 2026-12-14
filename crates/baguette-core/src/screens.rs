//! Screenshots of web results (desktop + phone) as visual proof, taken with the browser already
//! on the computer (Edge on Windows, Chrome/Chromium/Edge on Linux) in headless mode, with a
//! throw-away profile. Nothing is downloaded and the user's browser profile is never used.

use crate::claude::command::base_command;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shot {
    /// "desktop" or "mobile".
    pub device: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Every screen of the page side by side, for the reviewer. None when the page fits on one
    /// screen, or could not be measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    /// Measured in the browser. None: not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
}

/// What the browser says of the page at the device's size: facts, where a picture is an opinion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measure {
    /// Screens needed to see the whole page.
    pub screens: u32,
    /// How many pixels the content is wider than the screen.
    pub overflow_px: u32,
}

pub const DEVICES: &[(&str, u32, u32)] = &[("desktop", 1280, 800), ("mobile", 390, 844)];

/// The sheet of a device: (columns, most screens shown). Larger pictures would be shrunk anyway
/// before the reviewer sees them.
pub fn sheet_layout(device: &str) -> (u32, u32) {
    if device == "mobile" { (4, 8) } else { (2, 4) }
}

const GAP: u32 = 8;

pub fn find_browser() -> Option<PathBuf> {
    if cfg!(windows) {
        let bases = [std::env::var_os("ProgramFiles(x86)"), std::env::var_os("ProgramFiles"), std::env::var_os("LOCALAPPDATA")];
        for base in bases.into_iter().flatten() {
            for rel in ["Microsoft\\Edge\\Application\\msedge.exe", "Google\\Chrome\\Application\\chrome.exe", "Chromium\\Application\\chrome.exe"] {
                let p = PathBuf::from(&base).join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        return None;
    }
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
        for base in [Some(PathBuf::from("/Applications")), home].into_iter().flatten() {
            for app in ["Google Chrome.app/Contents/MacOS/Google Chrome", "Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "Chromium.app/Contents/MacOS/Chromium"] {
                let p = base.join(app);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable"] {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// The page to photograph: a static entry point of the project, if any.
pub fn find_entry_page(project: &Path) -> Option<PathBuf> {
    ["index.html", "dist/index.html", "build/index.html", "public/index.html", "docs/index.html", "site/index.html"]
        .iter()
        .map(|rel| project.join(rel))
        .find(|p| p.is_file())
}

fn file_url(p: &Path) -> String {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy().replace('\\', "/");
    let s = s.trim_start_matches('/');
    // Percent-encode the few characters that break file URLs.
    let enc: String = s.chars().map(|c| match c {
        ' ' => "%20".to_string(),
        '#' => "%23".to_string(),
        '?' => "%3F".to_string(),
        c => c.to_string(),
    }).collect();
    format!("file:///{enc}")
}

/// A page that shows `page` in a frame of exactly w x h. Headless Edge and Chrome on Windows
/// never lay a window out narrower than about 490 px: a "390 px" shot taken directly is a wider
/// page cut on the right, which looks like text overflowing. A frame has the real device width.
fn frame_html(page: &Path, w: u32, h: u32) -> String {
    let url = file_url(page).replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    format!("<!doctype html><meta charset=\"utf-8\"><style>html,body{{margin:0;overflow:hidden;background:#fff}}iframe{{display:block;border:0;width:{w}px;height:{h}px}}</style><iframe src=\"{url}\"></iframe>")
}

/// Added to a copy of the page (never to the project): tells the frame above the size of the page
/// and scrolls where the frame asks. A page of another file cannot be looked into from outside.
const PROBE: &str = "<script>(()=>{addEventListener('load',()=>setTimeout(()=>{const d=document.documentElement,b=document.body;\
parent.postMessage({baguette:1,height:Math.max(d.scrollHeight,b?b.scrollHeight:0),overflow:Math.max(0,d.scrollWidth-d.clientWidth)},'*')},300));\
addEventListener('message',e=>{if(e.source===parent&&e.data&&typeof e.data.baguetteScroll==='number'){document.documentElement.style.scrollBehavior='auto';scrollTo(0,e.data.baguetteScroll)}})})()</script>";

/// A copy of `page` that can be measured and scrolled. Its relative addresses still lead to the
/// project. None when the page sets its own base address: the copy would not show the same thing.
fn instrumented(page: &Path) -> Option<Vec<u8>> {
    let html = std::fs::read(page).ok()?;
    let find = |re: &str| regex::bytes::Regex::new(re).ok().and_then(|r| r.find(&html).map(|m| m.end()));
    if find(r"(?i)<base[\s>]").is_some() {
        return None;
    }
    // Inside the head when there is one, and always after the doctype: before it, the browser
    // would fall back to the layout rules of the 1990s.
    let at = find(r"(?i)<head(\s[^>]*)?>").or_else(|| find(r"(?i)<html(\s[^>]*)?>")).or_else(|| find(r"(?i)<!doctype[^>]*>")).unwrap_or(0);
    let base = file_url(page).replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    let mut out = html[..at].to_vec();
    out.extend_from_slice(format!("<base href=\"{base}\">{PROBE}").as_bytes());
    out.extend_from_slice(&html[at..]);
    Some(out)
}

/// A page with one frame per device, which writes down what each copy of the page reports.
fn measure_html(copy: &Path) -> String {
    let url = file_url(copy);
    let frames: String = DEVICES.iter().map(|(d, w, h)| format!("<iframe id=\"{d}\" style=\"border:0;width:{w}px;height:{h}px\" src=\"{url}\"></iframe>")).collect();
    format!("<!doctype html><meta charset=\"utf-8\"><pre id=\"baguette\">{{}}</pre><script>const r={{}};addEventListener('message',e=>{{for(const f of document.querySelectorAll('iframe'))if(f.contentWindow===e.source&&e.data&&e.data.baguette)r[f.id]=e.data;document.getElementById('baguette').textContent=JSON.stringify(r)}})</script>{frames}")
}

/// What `measure_html` wrote, read in the page the browser printed.
fn parse_measures(dom: &str) -> Vec<(&'static str, Measure)> {
    let Some(json) = dom.split("<pre id=\"baguette\">").nth(1).and_then(|s| s.split("</pre>").next()) else { return vec![] };
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    DEVICES
        .iter()
        .filter_map(|(d, _, h)| {
            let height = v[d]["height"].as_f64()?.clamp(1.0, 1e6) as u32;
            let overflow_px = v[d]["overflow"].as_f64()?.clamp(0.0, 1e5) as u32;
            // A few pixels below the fold are not another screen.
            let screens = height.saturating_sub(8).div_ceil(*h).max(1);
            Some((*d, Measure { screens, overflow_px }))
        })
        .collect()
}

/// The screens of the page side by side, each in a frame of the device's exact size (a single tall
/// frame would stretch everything sized after the screen).
fn sheet_html(copy: &Path, w: u32, h: u32, columns: u32, screens: u32) -> String {
    let url = file_url(copy);
    let frames: String = (0..screens).map(|_| format!("<iframe src=\"{url}\"></iframe>")).collect();
    format!("<!doctype html><meta charset=\"utf-8\"><style>html,body{{margin:0;overflow:hidden;background:#888}}body{{display:grid;grid-template-columns:repeat({columns},{w}px);gap:{GAP}px}}iframe{{display:block;border:0;width:{w}px;height:{h}px;background:#fff}}</style><script>addEventListener('message',e=>{{if(e.data&&e.data.baguette)document.querySelectorAll('iframe').forEach((f,i)=>{{if(f.contentWindow===e.source)e.source.postMessage({{baguetteScroll:i*{h}}},'*')}})}})</script>{frames}")
}

/// One headless run of the browser, with a throw-away profile of its own (several run together).
async fn run_browser(browser: &Path, work: &Path, window: (u32, u32), action: String, html: String) -> Option<String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let profile = work.join(&id[..4]);
    std::fs::create_dir(&profile).ok()?;
    let page = profile.join("frame.html");
    std::fs::write(&page, html).ok()?;
    let mut cmd = base_command(browser);
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-sync",
        "--mute-audio",
        "--virtual-time-budget=4000",
        "--no-pdf-header-footer",
    ])
    .arg(format!("--user-data-dir={}", profile.join("d").display()))
    .arg(format!("--window-size={},{}", window.0, window.1))
    .arg(action)
    .arg(file_url(&page))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let out = cmd.spawn().ok()?.wait_with_output();
    let out = tokio::time::timeout(Duration::from_secs(40), out).await.ok()?.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Opens a page made by Baguette itself and returns what it shows once its scripts have run.
pub async fn run_page(browser: &Path, html: String) -> Option<String> {
    let work = tempfile_dir(&std::env::temp_dir()).ok()?;
    let dom = run_browser(browser, &work, (1280, 800), "--dump-dom".into(), html).await;
    let _ = std::fs::remove_dir_all(&work);
    dom
}

/// Prints a page made by Baguette itself into a PDF file.
pub async fn print_page(browser: &Path, html: String, out: &Path) -> bool {
    let (Ok(work), Ok(out)) = (tempfile_dir(&std::env::temp_dir()), std::path::absolute(out)) else { return false };
    // Printed beside first: the browser says nothing when it could not write.
    let made = work.join("page.pdf");
    run_browser(browser, &work, (1280, 800), format!("--print-to-pdf={}", made.display()), html).await;
    let ok = std::fs::read(&made).is_ok_and(|b| b.starts_with(b"%PDF")) && std::fs::copy(&made, &out).is_ok();
    let _ = std::fs::remove_dir_all(&work);
    ok
}

async fn photograph(browser: &Path, work: &Path, window: (u32, u32), out: &Path, html: String) -> bool {
    let _ = std::fs::remove_file(out);
    run_browser(browser, work, window, format!("--screenshot={}", out.display()), html).await.is_some() && out.metadata().is_ok_and(|m| m.len() > 0)
}

/// The picture of all the screens of a page, when it has several.
async fn sheet(browser: &Path, work: &Path, copy: &Path, out_dir: &Path, shot: Option<&Shot>) -> Option<String> {
    let shot = shot?;
    let (columns, most) = sheet_layout(&shot.device);
    let screens = shot.measure?.screens.min(most);
    if screens < 2 {
        return None;
    }
    let (columns, rows) = (columns.min(screens), screens.div_ceil(columns));
    let window = (columns * shot.width + (columns - 1) * GAP, rows * shot.height + (rows - 1) * GAP);
    let out = out_dir.join(format!("{}-page.png", shot.device));
    photograph(browser, work, window, &out, sheet_html(copy, shot.width, shot.height, columns, screens)).await.then(|| out.display().to_string())
}

/// Photographs `page` for each device into `out_dir`, and measures it. Returns the shots that worked.
pub async fn capture(browser: &Path, page: &Path, out_dir: &Path) -> Result<Vec<Shot>> {
    std::fs::create_dir_all(out_dir)?;
    let work = tempfile_dir(out_dir)?;
    let copy = work.join("page.html");
    let copied = instrumented(page).is_some_and(|html| std::fs::write(&copy, html).is_ok());

    let pictures: Vec<PathBuf> = DEVICES.iter().map(|(d, _, _)| out_dir.join(format!("{d}.png"))).collect();
    let [(_, dw, dh), (_, mw, mh)] = [DEVICES[0], DEVICES[1]];
    let measure = || async {
        if !copied {
            return vec![];
        }
        parse_measures(&run_browser(browser, &work, (1800, 900), "--dump-dom".into(), measure_html(&copy)).await.unwrap_or_default())
    };
    let (mut desktop, mut mobile, mut measures) = tokio::join!(
        photograph(browser, &work, (dw, dh), &pictures[0], frame_html(page, dw, dh)),
        photograph(browser, &work, (mw, mh), &pictures[1], frame_html(page, mw, mh)),
        measure(),
    );
    // Three browsers at once can be too much for a slow or busy computer: one photo was missing on
    // a GitHub Windows machine (2026-12-02). What failed gets one more try, alone.
    if !desktop {
        desktop = photograph(browser, &work, (dw, dh), &pictures[0], frame_html(page, dw, dh)).await;
    }
    if !mobile {
        mobile = photograph(browser, &work, (mw, mh), &pictures[1], frame_html(page, mw, mh)).await;
    }
    if copied && measures.is_empty() {
        measures = measure().await;
    }
    let mut shots: Vec<Shot> = DEVICES
        .iter()
        .zip(&pictures)
        .zip([desktop, mobile])
        .filter(|(_, ok)| *ok)
        .map(|(((d, w, h), path), _)| Shot {
            device: d.to_string(),
            path: path.display().to_string(),
            width: *w,
            height: *h,
            sheet: None,
            measure: measures.iter().find(|(m, _)| m == d).map(|(_, m)| *m),
        })
        .collect();

    // The rest of the page, when there is one.
    let (first, second) = tokio::join!(sheet(browser, &work, &copy, out_dir, shots.first()), sheet(browser, &work, &copy, out_dir, shots.get(1)));
    for (shot, sheet) in shots.iter_mut().zip([first, second]) {
        shot.sheet = sheet;
    }

    let _ = std::fs::remove_dir_all(&work);
    if shots.is_empty() {
        return Err(Error::Invalid("screenshot_failed".into()));
    }
    Ok(shots)
}

fn tempfile_dir(parent: &Path) -> Result<PathBuf> {
    // Short on purpose: browsers stop working when their profile path nears 260 characters (Windows).
    let id = uuid::Uuid::new_v4().simple().to_string();
    let d = parent.join(format!(".profile-{}", &id[..6]));
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// PNG file -> data URL, only for files inside `allowed_root` (the app's screenshot folder).
pub fn data_url(path: &Path, allowed_root: &Path) -> Result<String> {
    let (p, root) = (std::path::absolute(path)?, std::path::absolute(allowed_root)?);
    if !p.starts_with(&root) || p.extension().and_then(|e| e.to_str()) != Some("png") {
        return Err(Error::Invalid("screenshot path".into()));
    }
    let bytes = std::fs::read(&p)?;
    Ok(format!("data:image/png;base64,{}", base64(&bytes)))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test at a time starts browsers: each capture already starts three of them.
    static BROWSER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A browser whose first photo fails and whose next ones work (a tiny PNG), like a busy computer.
    /// None when Node.js is missing.
    fn browser_failing_once(dir: &Path) -> Option<PathBuf> {
        std::process::Command::new("node").arg("--version").output().ok().filter(|o| o.status.success())?;
        std::fs::write(
            dir.join("browser.mjs"),
            r#"import { writeFileSync } from "node:fs";
const shot = process.argv.find((a) => a.startsWith("--screenshot="));
if (!shot) process.exit(0);
try { writeFileSync(process.env.FIRST_FAILS, "", { flag: "wx" }); process.exit(1); } catch {}
writeFileSync(shot.slice("--screenshot=".length), Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64"));
"#,
        )
        .ok()?;
        #[cfg(windows)]
        let bin = dir.join("browser.cmd");
        #[cfg(windows)]
        std::fs::write(&bin, "@node \"%~dp0browser.mjs\" %*\r\n").ok()?;
        #[cfg(not(windows))]
        let bin = dir.join("browser.sh");
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&bin, "#!/bin/sh\nexec node \"$(dirname \"$0\")/browser.mjs\" \"$@\"\n").ok()?;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).ok()?;
        }
        Some(bin)
    }

    #[tokio::test]
    async fn a_photo_that_failed_is_taken_again_alone() {
        let tools = tempfile::tempdir().unwrap();
        let Some(browser) = browser_failing_once(tools.path()) else { return };
        let marker = tools.path().join("first-failed");
        std::env::set_var("FIRST_FAILS", &marker);
        let site = tempfile::tempdir().unwrap();
        std::fs::write(site.path().join("index.html"), "<h1>Hello</h1>").unwrap();
        let out = tempfile::tempdir().unwrap();
        let shots = capture(&browser, &site.path().join("index.html"), out.path()).await.unwrap();
        assert!(marker.exists(), "the first photo failed");
        assert_eq!(shots.iter().map(|s| s.device.as_str()).collect::<Vec<_>>(), ["desktop", "mobile"], "both photos are there");
        assert!(shots.iter().all(|s| std::fs::metadata(&s.path).is_ok_and(|m| m.len() > 0)));
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn entry_page_lookup_order() {
        let d = tempfile::tempdir().unwrap();
        assert!(find_entry_page(d.path()).is_none());
        std::fs::create_dir_all(d.path().join("dist")).unwrap();
        std::fs::write(d.path().join("dist/index.html"), "x").unwrap();
        assert!(find_entry_page(d.path()).unwrap().ends_with("dist/index.html"));
        std::fs::write(d.path().join("index.html"), "x").unwrap();
        assert!(find_entry_page(d.path()).unwrap().ends_with("index.html"));
    }

    #[test]
    fn data_url_stays_in_its_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.png"), [137u8, 80, 78, 71]).unwrap();
        assert!(data_url(&d.path().join("a.png"), d.path()).unwrap().starts_with("data:image/png;base64,iVBORw"));
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("b.png"), [1u8]).unwrap();
        assert!(data_url(&other.path().join("b.png"), d.path()).is_err());
    }

    #[test]
    fn the_frame_has_the_device_size_and_a_safe_address() {
        let html = frame_html(Path::new("/tmp/a b&c/index.html"), 390, 844);
        assert!(html.contains("width:390px;height:844px"));
        assert!(html.contains("a%20b&amp;c/index.html\"></iframe>"), "{html}");
    }

    /// The page is plain white only at the exact device sizes, and noisy (a heavy PNG) otherwise.
    #[tokio::test]
    async fn pages_are_laid_out_at_the_true_device_size() {
        let Some(browser) = find_browser() else { return };
        let _alone = BROWSER.lock().await;
        let site = tempfile::tempdir().unwrap();
        let page = site.path().join("index.html");
        std::fs::write(&page, "<!doctype html><meta name=viewport content='width=device-width'><body style='margin:0'><script>\
            const s=innerWidth+'x'+innerHeight;if(s!=='390x844'&&s!=='1280x800'){for(let i=0;i<6000;i++){const d=document.createElement('i');\
            d.style.cssText='position:absolute;width:9px;height:9px;left:'+(i*37%innerWidth)+'px;top:'+(i*53%innerHeight)+'px;background:hsl('+(i*97%360)+' 90% 50%)';document.body.append(d)}}</script>").unwrap();
        let out = tempfile::tempdir().unwrap();
        let shots = capture(&browser, &page, out.path()).await.unwrap();
        assert_eq!(shots.len(), 2);
        for s in &shots {
            let size = std::fs::metadata(&s.path).unwrap().len();
            assert!(size < 20_000, "{} was not laid out at {}x{} ({size} bytes)", s.device, s.width, s.height);
        }
    }

    #[tokio::test]
    async fn real_screenshots_when_a_browser_exists() {
        let Some(browser) = find_browser() else { return };
        let _alone = BROWSER.lock().await;
        let site = tempfile::tempdir().unwrap();
        std::fs::write(site.path().join("index.html"), "<!doctype html><html lang=fr><meta name=viewport content='width=device-width'><body style='background:#f5e6d3'><h1>Bonjour</h1></body></html>").unwrap();
        let out = tempfile::tempdir().unwrap();
        let shots = capture(&browser, &site.path().join("index.html"), out.path()).await.unwrap();
        assert_eq!(shots.len(), 2);
        for s in &shots {
            let bytes = std::fs::read(&s.path).unwrap();
            assert_eq!(&bytes[..4], &[137, 80, 78, 71], "PNG signature");
            assert!(bytes.len() > 1000);
        }
        assert!(std::fs::read_dir(out.path()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".profile")), "temp profile removed");
        assert!(shots.iter().all(|s| s.sheet.is_none() && s.measure == Some(Measure { screens: 1, overflow_px: 0 })), "{shots:?}");
    }

    fn size_of(png: &str) -> (u32, u32) {
        let b = std::fs::read(png).unwrap();
        let n = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
        (n(16), n(20))
    }

    /// The salon page of 2026-12-01: what is below the first screen was said to be missing.
    #[tokio::test]
    async fn the_whole_page_is_shown_and_measured() {
        let Some(browser) = find_browser() else { return };
        let _alone = BROWSER.lock().await;
        let site = tempfile::tempdir().unwrap();
        // A stylesheet next to the page: the copy must still find it. White, except a noisy block
        // which is only reached by scrolling.
        std::fs::write(site.path().join("style.css"), "body{margin:0}header{height:100vh}#more{height:1200px}").unwrap();
        std::fs::write(
            site.path().join("index.html"),
            "<!doctype html><html><head><meta name=viewport content='width=device-width'><link rel=stylesheet href=style.css></head><body><header></header><div id=more></div><script>\
             for(let i=0;i<4000;i++){const d=document.createElement('i');d.style.cssText='position:absolute;width:6px;height:6px;left:'+(i*37%380)+'px;top:'+(i*53%1100)+'px;background:hsl('+(i*97%360)+' 90% 50%)';\
             document.getElementById('more').style.position='relative';document.getElementById('more').append(d)}</script></body></html>",
        )
        .unwrap();
        let before: Vec<_> = std::fs::read_dir(site.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        let out = tempfile::tempdir().unwrap();
        let shots = capture(&browser, &site.path().join("index.html"), out.path()).await.unwrap();
        // 100vh + 1200 px: 2000 px on a computer, 2044 px on a phone.
        assert_eq!(shots[0].measure, Some(Measure { screens: 3, overflow_px: 0 }), "{shots:?}");
        assert_eq!(shots[1].measure, Some(Measure { screens: 3, overflow_px: 0 }), "{shots:?}");
        let (desktop, mobile) = (shots[0].sheet.as_deref().unwrap(), shots[1].sheet.as_deref().unwrap());
        assert_eq!(size_of(desktop), (2 * 1280 + 8, 2 * 800 + 8), "two columns, two rows");
        assert_eq!(size_of(mobile), (3 * 390 + 2 * 8, 844), "three screens in one row");
        let bytes = |p: &str| std::fs::metadata(p).unwrap().len();
        assert!(bytes(&shots[0].path) < 20_000, "nothing on the first screen");
        assert!(bytes(desktop) > 60_000 && bytes(mobile) > 60_000, "the rest is on the sheet: {} and {}", bytes(desktop), bytes(mobile));
        let after: Vec<_> = std::fs::read_dir(site.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before, after, "nothing is written in the project");
    }

    #[tokio::test]
    async fn what_is_wider_than_the_screen_is_measured() {
        let Some(browser) = find_browser() else { return };
        let _alone = BROWSER.lock().await;
        let site = tempfile::tempdir().unwrap();
        let page = site.path().join("index.html");
        std::fs::write(&page, "<!doctype html><html><head><meta name=viewport content='width=device-width'></head><body style='margin:0;overflow-x:hidden'><div style='width:500px'>wide</div></body></html>").unwrap();
        let out = tempfile::tempdir().unwrap();
        let shots = capture(&browser, &page, out.path()).await.unwrap();
        assert_eq!(shots[0].measure.unwrap().overflow_px, 0);
        assert_eq!(shots[1].measure.unwrap().overflow_px, 110, "hidden or not, it is cut on a phone");
    }

    #[test]
    fn the_copy_keeps_the_page_and_its_addresses() {
        let d = tempfile::tempdir().unwrap();
        let page = d.path().join("a b.html");
        let copy = |html: &str| {
            std::fs::write(&page, html).unwrap();
            instrumented(&page).map(|b| String::from_utf8(b).unwrap())
        };
        let c = copy("<!DOCTYPE html>\n<html lang=\"fr\"><head><title>x</title></head><body>é</body></html>").unwrap();
        assert!(c.starts_with("<!DOCTYPE html>\n<html lang=\"fr\"><head><base href=\"file:///"), "{c}");
        assert!(c.contains("a%20b.html\"><script>") && c.ends_with("<title>x</title></head><body>é</body></html>"));
        assert!(copy("<!doctype html><header>x</header>").unwrap().starts_with("<!doctype html><base"), "header is not head");
        assert!(copy("<p>x</p>").unwrap().starts_with("<base"));
        assert!(copy("<head><base href='/app/'></head>").is_none(), "its own base address: not copied");
        assert!(copy("<head></head><body><basefont>x</body>").is_some());
    }

    #[test]
    fn measures_are_bounded_numbers() {
        let dom = |j: &str| format!("<html><pre id=\"baguette\">{j}</pre></html>");
        assert_eq!(parse_measures("<html></html>"), vec![]);
        assert_eq!(parse_measures(&dom("{}")), vec![]);
        assert_eq!(parse_measures(&dom(r#"{"desktop":{"height":"x","overflow":0}}"#)), vec![], "the page under test can send anything");
        assert_eq!(parse_measures(&dom(r#"{"desktop":{"height":805,"overflow":0}}"#)), vec![("desktop", Measure { screens: 1, overflow_px: 0 })]);
        assert_eq!(parse_measures(&dom(r#"{"mobile":{"height":1700,"overflow":12}}"#)), vec![("mobile", Measure { screens: 3, overflow_px: 12 })]);
        assert_eq!(parse_measures(&dom(r#"{"mobile":{"height":-5,"overflow":1e99}}"#)), vec![("mobile", Measure { screens: 1, overflow_px: 100_000 })]);
    }
}
