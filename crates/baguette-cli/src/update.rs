//! New versions. The same rule as the window: only a file signed with the project's key is
//! installed.

use crate::app::{faint, Cli, Cost, Res, Stop};
use crate::args::Args;
use baguette_app::VERSION;
use baguette_core::error::{Error, ErrorPayload};
use baguette_core::product::REPO_URL;
use baguette_core::skillhub::{Curl, Fetch};
use base64::Engine;
use std::path::Path;

const MAX: u64 = 80 << 20;

/// The file of this computer, as named on the release page (.github/workflows/release.yml).
const ASSET: &str = if cfg!(windows) {
    "Baguette-Terminal-Windows.exe"
} else if cfg!(target_os = "macos") {
    "Baguette-Terminal-Mac"
} else {
    "Baguette-Terminal-Linux"
};

/// The latest version, when it is newer than this one.
pub async fn newer() -> Result<Option<String>, Error> {
    let bytes = Curl.get(&format!("{REPO_URL}/releases/latest/download/latest.json"), 1 << 20).await?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)?;
    let version = v["version"].as_str().unwrap_or_default().trim_start_matches('v').to_string();
    Ok((parts(&version) > parts(VERSION)).then_some(version))
}

fn parts(v: &str) -> Option<[u32; 3]> {
    let mut n = v.split('.').map(|p| p.parse().ok());
    Some([n.next()??, n.next()??, n.next()??]).filter(|_| n.next().is_none())
}

/// The public key the window trusts too.
fn public_key() -> Option<minisign_verify::PublicKey> {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../../../src-tauri/tauri.conf.json")).ok()?;
    minisign_verify::PublicKey::decode(&plain(conf["plugins"]["updater"]["pubkey"].as_str()?)?).ok()
}

/// The signing tool writes its files in base64.
fn plain(s: &str) -> Option<String> {
    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(s.trim()).ok()?).ok()
}

fn signed(file: &[u8], signature: &str, key: Option<minisign_verify::PublicKey>) -> bool {
    let check = || {
        let signature = minisign_verify::Signature::decode(&plain(signature)?).ok()?;
        key?.verify(file, &signature, true).ok()
    };
    check().is_some()
}

/// Puts `new` in the place of the running program (which Windows lets be renamed, not replaced).
fn replace(exe: &Path, new: &[u8]) -> std::io::Result<()> {
    let fresh = exe.with_extension("new");
    std::fs::write(&fresh, new)?;
    #[cfg(unix)]
    std::fs::set_permissions(&fresh, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    #[cfg(windows)]
    {
        let old = exe.with_extension("old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old)?;
        // Back to the old one if the new one cannot take its place.
        std::fs::rename(&fresh, exe).inspect_err(|_| drop(std::fs::rename(&old, exe)))
    }
    #[cfg(unix)]
    std::fs::rename(&fresh, exe)
}

/// What a previous update left behind.
pub fn clean() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("old"));
    }
}

impl Cli {
    pub async fn update(&self, a: &Args) -> Res {
        let failed = |e: Error| ErrorPayload::from(&e);
        let version = self.work(&self.t("update.checking"), "", Cost::default(), async { newer().await.map_err(failed) }).await.map_err(|e| match e {
            Stop::Failed(_) => Stop::Said(self.t("update.error")),
            e => e,
        })?;
        if self.json(&serde_json::json!({ "installed": VERSION, "available": version })) && a.word(1).is_none() {
            return Ok(());
        }
        self.say(self.tv("update.current", &[("version", VERSION)]));
        let Some(version) = version else {
            self.ok(self.t("update.upToDate"));
            return Ok(());
        };
        self.say(self.tv("update.available", &[("product", baguette_core::product::PRODUCT_NAME), ("version", &version)]));
        match a.word(1) {
            None if !self.confirm(&self.tv("update.installVersion", &[("version", &version)]), a).await? => return Ok(()),
            None | Some("install") => {}
            _ => return Err(Stop::Usage("update")),
        }
        let url = format!("{REPO_URL}/releases/download/v{version}/{ASSET}");
        let get = async {
            let file = Curl.get(&url, MAX).await.map_err(failed)?;
            let signature = Curl.get(&format!("{url}.sig"), 1 << 16).await.map_err(failed)?;
            Ok((file, signature))
        };
        let label = self.tv("update.installing", &[("pct", "…")]).replace(" …", "").replace('%', "");
        let (file, signature) = self.work(label.trim(), "", Cost::default(), get).await.map_err(|e| match e {
            Stop::Failed(_) => Stop::Said(format!("{}\n{}", self.t("update.error"), faint(format!("{REPO_URL}/releases")))),
            e => e,
        })?;
        if !signed(&file, &String::from_utf8_lossy(&signature), public_key()) {
            return Err(Stop::Said(self.t("cli.badSignature")));
        }
        let exe = std::env::current_exe().and_then(|e| e.canonicalize()).map_err(|e| Stop::Said(e.to_string()))?;
        replace(&exe, &file).map_err(|e| Stop::Said(format!("{}: {e}", exe.display())))?;
        self.ok(self.tv("cli.updated", &[("version", &version)]));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parts("0.1.21") > parts("0.1.9"));
        assert!(parts("1.0.0") > parts("0.99.99"));
        assert_eq!(parts("0.1"), None);
        assert_eq!(parts("0.1.2-beta"), None);
        assert!(parts(VERSION).is_some());
    }

    #[test]
    fn only_the_signature_of_the_project_is_accepted() {
        assert!(public_key().is_some(), "the key of the window is readable");
        assert!(!signed(b"anything", "bm90IGEgc2lnbmF0dXJl", public_key()));
        // The signature of another file, made with the right key, is refused too.
        let other = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTaVRSWi9kY2tpS0c4b3VvN2VheXozMStDN0U1enhMM3ZlVjF3SUEvVmdHOHVORVJHWVNHaHdHaTJNcFBLMmdzWEcxenR1M0tUQ2ZvNit2M1RiUHZQOFA2M1ZVUkNCd2drPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2ODIzMjY1CWZpbGU6QmFndWV0dGVfMC4xLjIwX2FtZDY0LkFwcEltYWdlCXZlcnNpb246MC4xLjIwCmpOQWtoK0FtbWxnYThKZTQ0RExqbE4wZ3d1WU5odmF1UHgvRXIyQndnb1AyNzcvcGFnbVFRRFRoeDFiY3gwZHB0SzV4UDQ3bEM4UE9zbFlCdHd1L0FRPT0K";
        assert!(plain(other).is_some_and(|s| s.contains("trusted comment")));
        assert!(!signed(b"anything", other, public_key()));
    }

    /// Signed by `npx tauri signer sign`, as at a release, with a key made for this test only.
    #[test]
    fn a_signed_file_is_accepted_as_it_is() {
        let key = || minisign_verify::PublicKey::decode(&plain("dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEJERDkzMjYxQUE4NDA0NzAKUldSd0JJU3FZVExadmNVWjEwMG03bkY3dFRlM20zUGF5SFJKYklhTFh1TWRWWFBwMEt6bEZhblUK").unwrap()).ok();
        let signature = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSd0JJU3FZVExadllMam1FU096TFhtejNLb1VqcFBPYVhCTi9vRHRUZmZBTEZYaU8vNmVkRDFtOUFIRDBnS3czOHd0RlNETVpRbTdHb2pkc0lldTFkekVEd1BjQldBUFFZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3MjY5MzY4CWZpbGU6aGVsbG8uYmluCjNWVVA5M0tNNjNBajFjZ3FPT2JGajBIeXI3TmtRRkxJazM3RXdqMU0zZEtxejQrV1pVdU1PYTJTRHVlQXZXN2JpZ1FQNDhITzZxOTlkbXJORVFUQ0FBPT0K";
        assert!(signed(b"hello", signature, key()));
        assert!(!signed(b"hellO", signature, key()));
        assert!(!signed(b"hello", signature, public_key()));
    }

    #[test]
    fn the_running_file_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join(if cfg!(windows) { "b.exe" } else { "b" });
        std::fs::write(&exe, "old").unwrap();
        replace(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    }
}
