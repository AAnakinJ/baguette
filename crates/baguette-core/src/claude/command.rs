use crate::secrets::Secret;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    /// Bring your own Anthropic API key (default).
    #[default]
    ApiKey,
    /// The user's own Pro/Max/Ultra subscription, signed in through Claude Code itself.
    Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn as_cli(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// `bypassPermissions` is deliberately not representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    Manual,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
}

impl PermissionMode {
    pub fn as_cli(self) -> &'static str {
        match self {
            PermissionMode::Manual => "manual",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::Auto => "auto",
            PermissionMode::DontAsk => "dontAsk",
        }
    }
}

/// How the child process authenticates.
#[derive(Debug, Clone)]
pub enum AuthEnv {
    ApiKey(Secret),
    Subscription,
}

/// One headless Claude Code run (`claude -p`). The prompt is sent on stdin.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Invocation {
    pub prompt: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub permission_mode: Option<PermissionMode>,
    pub max_budget_usd: Option<f64>,
    pub max_turns: Option<u32>,
    /// `Some(vec![])` disables every tool (pure text/JSON answer).
    pub tools: Option<Vec<String>>,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub append_system_prompt: Option<String>,
    /// Replaces Claude Code's default system prompt (helper calls only).
    pub system_prompt: Option<String>,
    /// `--safe-mode`: no CLAUDE.md, skills, plugins, hooks or MCP from the user's setup.
    pub safe_mode: bool,
    /// `--strict-mcp-config` with no configuration: none of the user's connectors are loaded.
    pub no_connectors: bool,
    /// `--include-partial-messages`: usage as it streams, so that a stopped run is counted fully.
    pub partial_messages: bool,
    pub json_schema: Option<serde_json::Value>,
    pub resume_session: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub persist_session: bool,
    /// A run made in one go (Baguette's tasks, questions and helpers): Claude Code is asked for
    /// the 5-minute prompt cache instead of the 1-hour one it uses on a subscription, unless the
    /// person chose a duration themself (see `SHORT_CACHE_TTL`).
    #[serde(default)]
    pub short_cache: bool,
    /// `--fallback-model`: used when the main model is busy or unavailable; Claude Code tries the
    /// main one again at each turn.
    #[serde(default)]
    pub fallback_model: Option<String>,
}

impl Invocation {
    pub fn new(prompt: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Invocation { prompt: prompt.into(), cwd: cwd.into(), persist_session: true, ..Default::default() }
    }

    /// Command-line arguments, in a stable order (tested).
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = vec!["-p".into(), "--output-format".into(), "stream-json".into(), "--verbose".into()];
        if let Some(m) = &self.model {
            a.push("--model".into());
            a.push(m.clone());
        }
        if let Some(m) = &self.fallback_model {
            a.push("--fallback-model".into());
            a.push(m.clone());
        }
        if let Some(e) = self.effort {
            a.push("--effort".into());
            a.push(e.as_cli().into());
        }
        if let Some(p) = self.permission_mode {
            a.push("--permission-mode".into());
            a.push(p.as_cli().into());
        }
        if let Some(b) = self.max_budget_usd {
            a.push("--max-budget-usd".into());
            a.push(format!("{:.4}", b.max(0.0)));
        }
        if let Some(t) = self.max_turns {
            a.push("--max-turns".into());
            a.push(t.to_string());
        }
        if let Some(tools) = &self.tools {
            a.push("--tools".into());
            a.push(tools.join(","));
        }
        // One value each: Claude Code 2.1.333 refuses to start on some lists given as several
        // values ("put the list in one value, such as --allowedTools \"Read,Edit,Write\"").
        // No rule of Baguette contains a comma (tested).
        if !self.allowed_tools.is_empty() {
            a.push("--allowedTools".into());
            a.push(self.allowed_tools.join(","));
        }
        if !self.disallowed_tools.is_empty() {
            a.push("--disallowedTools".into());
            a.push(self.disallowed_tools.join(","));
        }
        if let Some(s) = &self.system_prompt {
            a.push("--system-prompt".into());
            a.push(s.clone());
        }
        if let Some(s) = &self.append_system_prompt {
            a.push("--append-system-prompt".into());
            a.push(s.clone());
        }
        if self.safe_mode {
            a.push("--safe-mode".into());
        }
        if self.no_connectors {
            a.push("--strict-mcp-config".into());
        }
        if self.partial_messages {
            a.push("--include-partial-messages".into());
        }
        if let Some(s) = &self.json_schema {
            a.push("--json-schema".into());
            a.push(s.to_string());
        }
        if let Some(id) = &self.resume_session {
            a.push("--resume".into());
            a.push(id.clone());
        }
        if !self.add_dirs.is_empty() {
            a.push("--add-dir".into());
            a.extend(self.add_dirs.iter().map(|p| p.display().to_string()));
        }
        if !self.persist_session {
            a.push("--no-session-persistence".into());
        }
        a
    }

    pub fn command(&self, binary: &Path, auth: &AuthEnv) -> Command {
        let mut cmd = base_command(binary);
        cmd.args(self.args())
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        apply_auth(&mut cmd, auth);
        if self.short_cache && !chose_cache_ttl(&self.cwd) {
            cmd.env(CACHE_TTL_VAR, SHORT_CACHE_TTL);
        }
        cmd
    }
}

/// Claude Code keeps what it sends in a prompt cache: 1 hour on a subscription, 5 minutes with an
/// API key. Writing to the 1-hour cache costs twice the input price, to the 5-minute one 1.25
/// times. Baguette's runs go in one go, so the 1-hour cache is rarely read again: on a real
/// history (2026-12-09), the 5-minute cache would have made Baguette's tasks 10 to 20 % cheaper,
/// while it would have made conversations with pauses 11 % dearer. So only Baguette's own runs
/// ask for it; a conversation of the person's continued here keeps Claude Code's choice.
pub const SHORT_CACHE_TTL: &str = "5m";
/// Claude Code's variable for the main conversation's cache duration ("5m" or "1h"; it wins over
/// the `promptCacheTtl` setting).
pub const CACHE_TTL_VAR: &str = "CLAUDE_CODE_PROMPT_CACHE_TTL";

/// The person chose a cache duration themself: in the environment, or in a Claude Code settings
/// file (theirs or the project's). Baguette then leaves it as it is.
fn chose_cache_ttl(cwd: &Path) -> bool {
    if std::env::var_os(CACHE_TTL_VAR).is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let mut files = vec![cwd.join(".claude").join("settings.json"), cwd.join(".claude").join("settings.local.json")];
    let config = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| crate::claude::history::home().map(|h| h.join(".claude")));
    if let Some(dir) = config {
        files.push(dir.join("settings.json"));
    }
    files.iter().any(|f| std::fs::read_to_string(f).is_ok_and(|t| sets_cache_ttl(&t)))
}

/// A Claude Code settings file that sets the cache duration (`promptCacheTtl`, or the variable in
/// its `env` block).
fn sets_cache_ttl(settings: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(settings) else { return false };
    let set = |x: Option<&serde_json::Value>| x.is_some_and(|x| !x.is_null());
    set(v.get("promptCacheTtl")) || set(v.get("env").and_then(|e| e.get(CACHE_TTL_VAR)))
}

/// Builds a command for the Claude Code binary without opening a console window on Windows.
pub fn base_command(binary: &Path) -> Command {
    let is_script = binary
        .extension()
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false);
    let mut cmd = if is_script {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(binary);
        c
    } else {
        Command::new(binary)
    };
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // In a terminal, Ctrl-C goes to every program of the group: Baguette alone decides what stops.
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

/// Variables that would make Claude Code bill an API key instead of the subscription.
pub const API_KEY_VARS: &[&str] = &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

pub fn apply_auth(cmd: &mut Command, auth: &AuthEnv) {
    for v in API_KEY_VARS {
        cmd.env_remove(v);
    }
    if let AuthEnv::ApiKey(key) = auth {
        cmd.env("ANTHROPIC_API_KEY", key.expose());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(a: &[String], flag: &str) -> usize {
        a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("missing {flag}"))
    }

    #[test]
    fn a_cache_duration_chosen_in_claude_code_settings_is_left_alone() {
        assert!(sets_cache_ttl(r#"{"promptCacheTtl": "1h"}"#));
        assert!(sets_cache_ttl(r#"{"env": {"CLAUDE_CODE_PROMPT_CACHE_TTL": "1h"}}"#));
        assert!(!sets_cache_ttl(r#"{"model": "opus", "env": {"OTHER": "1"}}"#));
        assert!(!sets_cache_ttl("not json"));
        // A project that sets it: chosen, whatever the rest of the machine says.
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".claude")).unwrap();
        std::fs::write(d.path().join(".claude").join("settings.local.json"), r#"{"promptCacheTtl": "1h"}"#).unwrap();
        assert!(chose_cache_ttl(d.path()));
        let mut inv = Invocation::new("hi", d.path());
        inv.short_cache = true;
        let cmd = inv.command(Path::new("claude"), &AuthEnv::Subscription);
        assert!(!cmd.as_std().get_envs().any(|(k, _)| k == CACHE_TTL_VAR));
    }

    #[test]
    fn minimal_invocation() {
        let inv = Invocation::new("hello", ".");
        let a = inv.args();
        assert_eq!(&a[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
        assert!(!a.contains(&"--no-session-persistence".to_string()));
        // the prompt never appears on the command line (it goes through stdin)
        assert!(!a.contains(&"hello".to_string()));
        assert!(!a.contains(&"--strict-mcp-config".to_string()) && !a.contains(&"--include-partial-messages".to_string()));
    }

    #[test]
    fn a_fallback_model_comes_right_after_the_model() {
        let mut inv = Invocation::new("x", ".");
        assert!(!inv.args().contains(&"--fallback-model".to_string()));
        inv.model = Some("opus".into());
        inv.fallback_model = Some("sonnet".into());
        let a = inv.args();
        assert_eq!(a[pos(&a, "--fallback-model") + 1], "sonnet");
    }

    #[test]
    fn full_invocation() {
        let mut inv = Invocation::new("x", ".");
        inv.model = Some("sonnet".into());
        inv.effort = Some(Effort::High);
        inv.permission_mode = Some(PermissionMode::AcceptEdits);
        inv.max_budget_usd = Some(1.5);
        inv.max_turns = Some(40);
        inv.tools = Some(vec![]);
        inv.allowed_tools = vec!["Read".into(), "Bash(npm test *)".into()];
        inv.disallowed_tools = vec!["Bash(git push *)".into()];
        inv.json_schema = Some(serde_json::json!({"type":"object"}));
        inv.persist_session = false;
        inv.no_connectors = true;
        inv.partial_messages = true;
        let a = inv.args();
        assert!(a.contains(&"--strict-mcp-config".to_string()) && a.contains(&"--include-partial-messages".to_string()));
        assert_eq!(a[pos(&a, "--model") + 1], "sonnet");
        assert_eq!(a[pos(&a, "--effort") + 1], "high");
        assert_eq!(a[pos(&a, "--permission-mode") + 1], "acceptEdits");
        assert_eq!(a[pos(&a, "--max-budget-usd") + 1], "1.5000");
        assert_eq!(a[pos(&a, "--max-turns") + 1], "40");
        assert_eq!(a[pos(&a, "--tools") + 1], "");
        assert_eq!(a[pos(&a, "--allowedTools") + 1], "Read,Bash(npm test *)", "one value: Claude Code 2.1.333 stops on several");
        assert_eq!(a[pos(&a, "--disallowedTools") + 1], "Bash(git push *)");
        assert_eq!(a[pos(&a, "--allowedTools") + 2], "--disallowedTools");
        assert_eq!(a[pos(&a, "--json-schema") + 1], r#"{"type":"object"}"#);
        assert!(a.contains(&"--no-session-persistence".to_string()));
    }

    #[test]
    fn bypass_permissions_is_never_emitted() {
        for m in [PermissionMode::Manual, PermissionMode::AcceptEdits, PermissionMode::Plan, PermissionMode::Auto, PermissionMode::DontAsk] {
            assert_ne!(m.as_cli(), "bypassPermissions");
        }
    }
}
