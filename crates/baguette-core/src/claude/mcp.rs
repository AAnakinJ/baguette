//! The person's connectors (MCP servers), through Claude Code's own `claude mcp` commands: listed,
//! added, removed and signed in to without opening Claude Code. Baguette never writes Claude
//! Code's files itself, and never handles a connector's password or key: signing in happens in the
//! service's own page, opened by Claude Code.

use super::command::base_command;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

/// Where a connector comes from, which says what Baguette can do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Added to the person's claude.ai account (Gmail, Drive...): removed on claude.ai.
    Account,
    /// Brought by a Claude Code plugin: goes with the plugin.
    Plugin,
    /// Added to Claude Code (by Baguette or by hand): can be removed here.
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Connected,
    /// Works once the person signs in to the service.
    NeedsSignIn,
    Failed,
    NotConfigured,
    /// A project's connector waiting for the person's yes in Claude Code.
    Pending,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connector {
    /// The name Claude Code knows it by ("claude.ai Gmail", "plugin:marketing:notion", "sentry").
    pub name: String,
    /// As people say it: "Gmail", "notion", "sentry".
    pub label: String,
    pub origin: Origin,
    /// For a plugin's connector, the plugin ("marketing").
    pub plugin: Option<String>,
    /// Its address or command, as Claude Code shows it.
    pub target: String,
    pub state: State,
    /// Why it failed, in Claude Code's words.
    pub detail: Option<String>,
}

/// Where a new connector goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Every project on this computer (Claude Code's "user" scope).
    Everywhere,
    /// This project only, for this person (Claude Code's "local" scope).
    Project,
    /// The person's claude.ai account, so their other Claude apps have it too (paid plans).
    Account,
}

/// One line of `claude mcp list`: "name: target - ✔ Connected".
fn parse_line(line: &str) -> Option<Connector> {
    let (name, rest) = line.split_once(": ")?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_control) {
        return None;
    }
    let (target, status) = rest.split_once(" - ")?;
    let status = status.trim().trim_start_matches(['-', ' ']).trim();
    let (state, detail) = if status.contains("Connected") {
        (State::Connected, None)
    } else if status.contains("Needs authentication") {
        (State::NeedsSignIn, None)
    } else if status.contains("Failed") {
        (State::Failed, status.split_once('—').map(|(_, d)| d.trim().to_string()))
    } else if status.contains("Not configured") {
        (State::NotConfigured, None)
    } else if status.contains("Pending") {
        (State::Pending, None)
    } else {
        (State::Unknown, Some(status.trim_start_matches(|c: char| !c.is_alphanumeric()).to_string()))
    };
    let (origin, plugin, label) = if let Some(l) = name.strip_prefix("claude.ai ") {
        (Origin::Account, None, l.to_string())
    } else if let Some(p) = name.strip_prefix("plugin:") {
        let (plugin, l) = p.split_once(':').unwrap_or((p, p));
        (Origin::Plugin, Some(plugin.to_string()), l.to_string())
    } else {
        (Origin::Own, None, name.to_string())
    };
    Some(Connector { name: name.to_string(), label, origin, plugin, target: target.trim().to_string(), state, detail })
}

pub fn parse_list(text: &str) -> Vec<Connector> {
    text.lines().filter_map(parse_line).collect()
}

/// A name Claude Code and the person can both use: letters, digits, "-" and "_", 40 at most,
/// starting with a letter or digit (never read as an option of `claude mcp`).
pub fn valid_name(name: &str) -> bool {
    name.len() <= 40
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A connector's web address: https, or http on this computer only.
pub fn valid_url(url: &str) -> bool {
    if url.len() > 500 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let host = |rest: &str| rest.split(['/', '?', '#']).next().unwrap_or_default().rsplit('@').next().unwrap_or_default().to_string();
    if let Some(rest) = url.strip_prefix("https://") {
        let h = host(rest);
        return !h.is_empty() && !h.starts_with(':');
    }
    url.strip_prefix("http://").map(host).is_some_and(|h| ["localhost", "127.0.0.1", "[::1]"].contains(&h.split(':').next().unwrap_or_default()) || h.starts_with("[::1]"))
}

async fn run(binary: &Path, cwd: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let mut cmd = base_command(binary);
    cmd.arg("mcp").args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let out = tokio::time::timeout(timeout, cmd.output()).await.map_err(|_| Error::Claude("claude mcp took too long".into()))??;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        Ok(text)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let said = if err.trim().is_empty() { text.trim() } else { err.trim() };
        Err(Error::Claude(said.lines().take(4).collect::<Vec<_>>().join(" ")))
    }
}

/// Every connector Claude Code would give a task started in `cwd`, each one checked (this takes
/// a few seconds: Claude Code contacts each of them).
pub async fn list(binary: &Path, cwd: &Path) -> Result<Vec<Connector>> {
    Ok(parse_list(&run(binary, cwd, &["list"], Duration::from_secs(120)).await?))
}

/// Adds a connector by its web address. Signing in, if the service asks for it, comes after.
pub async fn add(binary: &Path, cwd: &Path, name: &str, url: &str, scope: Scope) -> Result<()> {
    if !valid_name(name) {
        return Err(Error::Invalid(format!("connector name {name:?}")));
    }
    if !valid_url(url) {
        return Err(Error::Invalid(format!("connector address {url:?}")));
    }
    let args: Vec<&str> = match scope {
        Scope::Everywhere => vec!["add", "--transport", "http", "--scope", "user", name, url],
        Scope::Project => vec!["add", "--transport", "http", "--scope", "local", name, url],
        Scope::Account => vec!["add", "--web", name, url],
    };
    run(binary, cwd, &args, Duration::from_secs(60)).await.map(|_| ())
}

/// Removes a connector added to Claude Code. Those of the claude.ai account and of plugins are
/// not touched here.
pub async fn remove(binary: &Path, cwd: &Path, name: &str) -> Result<()> {
    if origin_of(name) != Origin::Own || !valid_name(name) {
        return Err(Error::Invalid(format!("{name} is not removed from here")));
    }
    run(binary, cwd, &["remove", name], Duration::from_secs(60)).await.map(|_| ())
}

/// Where a connector comes from, by the name Claude Code gives it.
pub fn origin_of(name: &str) -> Origin {
    if name.starts_with("claude.ai ") {
        Origin::Account
    } else if name.starts_with("plugin:") {
        Origin::Plugin
    } else {
        Origin::Own
    }
}

/// Signs in to a connector: Claude Code opens the service's page in the browser and waits for
/// the person (10 minutes at most).
pub async fn sign_in(binary: &Path, cwd: &Path, name: &str) -> Result<()> {
    if name.starts_with('-') || name.contains(char::is_control) {
        return Err(Error::Invalid(format!("connector name {name:?}")));
    }
    run(binary, cwd, &["login", name], Duration::from_secs(600)).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Checking MCP server health…\n\n\
claude.ai Gmail: https://gmailmcp.googleapis.com/mcp/v1 - ✔ Connected\n\
claude.ai HubSpot: https://mcp.hubspot.com/anthropic - ! Needs authentication\n\
plugin:marketing:notion: https://mcp.notion.com/mcp (HTTP) - ! Needs authentication\n\
plugin:marketing:gmail:  (HTTP) - - Not configured\n\
plugin:github:github: https://api.githubcopilot.com/mcp/ (HTTP) - ✘ Failed to connect — HTTP 400: bad request\n\
sentry: https://mcp.sentry.dev/mcp (HTTP) - ✔ Connected\n\
local-db: node ./server.js - ⏸ Pending approval\n";

    #[test]
    fn the_list_of_claude_code_is_read() {
        let l = parse_list(LIST);
        assert_eq!(l.len(), 7, "{l:#?}");
        assert_eq!((l[0].label.as_str(), l[0].origin, l[0].state), ("Gmail", Origin::Account, State::Connected));
        assert_eq!(l[1].state, State::NeedsSignIn);
        assert_eq!((l[2].label.as_str(), l[2].plugin.as_deref(), l[2].origin), ("notion", Some("marketing"), Origin::Plugin));
        assert_eq!((l[3].state, l[3].target.as_str()), (State::NotConfigured, "(HTTP)"));
        assert_eq!((l[4].state, l[4].detail.as_deref()), (State::Failed, Some("HTTP 400: bad request")));
        assert_eq!((l[5].name.as_str(), l[5].origin, l[5].target.as_str()), ("sentry", Origin::Own, "https://mcp.sentry.dev/mcp (HTTP)"));
        assert_eq!(l[6].state, State::Pending);
    }

    #[test]
    fn names_and_addresses_are_checked() {
        assert!(valid_name("sentry") && valid_name("my_tool-2"));
        assert!(!valid_name("") && !valid_name("a b") && !valid_name("--scope") && !valid_name("-x"));
        assert!(!valid_name("x;rm") && !valid_name(&"a".repeat(41)));
        assert!(valid_url("https://mcp.notion.com/mcp") && valid_url("http://localhost:3000/mcp"));
        assert!(!valid_url("http://example.com/mcp") && !valid_url("file:///etc/passwd") && !valid_url("notion"));
    }
}
