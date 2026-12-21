//! ROUTING: model, effort, permissions and guard-rails for the main run.

use super::spec::{Risk, TaskSpec};
use crate::claude::{Effort, PermissionMode};
use crate::quote::TaskSize;
use crate::settings::{Autonomy, Irreversible, Settings};
use serde::{Deserialize, Serialize};

/// Use the model the user's Claude Code picks by default (no `--model` flag).
pub const DEFAULT_MODEL: &str = "default";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Route {
    /// Claude Code model alias (sonnet, opus, haiku, fable), full id, or "default".
    pub model: String,
    /// `None` = Claude Code's own default effort.
    pub effort: Option<Effort>,
    pub permission_mode: PermissionMode,
    pub max_turns: u32,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub plan_first: bool,
    /// Only `LEAN_TOOLS` are loaded. Kept for the whole session: changing the tools in the middle
    /// of one throws its cache away.
    #[serde(default)]
    pub lean: bool,
    /// None of the person's connectors are loaded (`--strict-mcp-config`): see `needs_connectors`.
    #[serde(default)]
    pub no_connectors: bool,
    /// A lean task starts without the Skill tool, so without the list of every skill the person
    /// has installed (see `needs_skills`). Skills of the project itself keep it.
    #[serde(default)]
    pub no_skills: bool,
}

/// Built-in tools of a lean task. The instructions of the other built-in tools (publishing pages,
/// scheduling, worktrees, notifications, subagents...) are read again at every call. Measured on
/// 2026-12-01 (Claude Code 2.1.220, folder outside any repository, 3 tasks): 25,780 tokens at the
/// start instead of 30,940 for Claude Code alone. Nothing of the user's is taken away: project
/// rules, skills (Skill), permissions and deny rules. Connectors: see `needs_connectors`.
pub const LEAN_TOOLS: &[&str] = &["Read", "Glob", "Grep", "Edit", "Write", "NotebookEdit", "Bash", "PowerShell", "WebFetch", "WebSearch", "Skill", "ToolSearch"];

/// Expert overrides from the UI.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteOverrides {
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub max_turns: Option<u32>,
}

/// Benchmark 2026-11-24: forcing a bigger model / higher effort on small and medium tasks cost
/// 2-4x more for the same result. Claude Code's own defaults are kept there; only tiny tasks
/// go cheaper and huge ones stronger.
pub fn default_model(size: TaskSize) -> &'static str {
    match size {
        TaskSize::Tiny => "haiku",
        TaskSize::Small | TaskSize::Medium | TaskSize::Large => DEFAULT_MODEL,
        TaskSize::Huge => "opus",
    }
}

pub fn default_effort(size: TaskSize) -> Option<Effort> {
    match size {
        TaskSize::Tiny => Some(Effort::Low),
        TaskSize::Small | TaskSize::Medium => None,
        TaskSize::Large => Some(Effort::High),
        TaskSize::Huge => Some(Effort::Xhigh),
    }
}

pub fn default_max_turns(size: TaskSize) -> u32 {
    match size {
        TaskSize::Tiny => 20,
        TaskSize::Small => 50,
        TaskSize::Medium => 100,
        TaskSize::Large => 200,
        TaskSize::Huge => 400,
    }
}

fn shell_rules(prefixes: &[&str], out: &mut Vec<String>) {
    for p in prefixes {
        out.push(format!("Bash({p}:*)"));
        out.push(format!("Bash({p} *)"));
        out.push(format!("PowerShell({p} *)"));
    }
}

/// Deny rules for irreversible actions. Claude Code enforces deny rules in every
/// permission mode; a denied call shows up in the report so the user can decide.
pub fn irreversible_deny_rules(irr: &Irreversible) -> Vec<String> {
    let mut rules = Vec::new();
    if !irr.allow_git_push {
        shell_rules(&["git push", "git push --force", "gh repo delete", "gh release create"], &mut rules);
    }
    if !irr.allow_deploy {
        shell_rules(
            &[
                "vercel", "netlify deploy", "wrangler deploy", "wrangler pages deploy", "firebase deploy", "fly deploy", "flyctl deploy",
                "terraform apply", "terraform destroy", "kubectl apply", "kubectl delete", "docker push", "heroku", "gcloud app deploy",
                "aws s3 rm", "aws s3 sync",
            ],
            &mut rules,
        );
    }
    if !irr.allow_publish {
        shell_rules(&["npm publish", "pnpm publish", "yarn publish", "cargo publish", "twine upload", "gem push", "dotnet nuget push"], &mut rules);
    }
    if !irr.allow_destructive_delete {
        shell_rules(
            &[
                "rm -rf /", "rm -rf ~", "rm -rf ..", "rm -rf *", "git reset --hard", "git clean", "git filter-branch", "mkfs", "dd if=",
                "Remove-Item -Recurse", "Format-Volume", "del /s", "rd /s", "rmdir /s",
            ],
            &mut rules,
        );
    }
    // Never allowed, whatever the settings.
    shell_rules(&["shutdown", "Stop-Computer", "Restart-Computer", "stripe"], &mut rules);
    rules
}

const EDIT_TOOLS: &[&str] = &["Read", "Glob", "Grep", "Edit", "Write", "MultiEdit", "NotebookEdit", "TodoWrite", "Task"];

/// Commands a careful run may execute (tests, builds, linters).
const CAREFUL_COMMANDS: &[&str] = &[
    "npm test", "npm run test", "npm run build", "npm run lint", "npx tsc", "npx vitest", "pnpm test", "pnpm build", "yarn test", "yarn build",
    "cargo test", "cargo build", "cargo check", "pytest", "python -m pytest", "go test", "go build", "dotnet test", "dotnet build", "mvn test",
    "node --test", "git status", "git diff", "git log",
];

pub fn route(spec: &TaskSpec, settings: &Settings, overrides: &RouteOverrides) -> Route {
    let size = spec.size;
    let mut allowed: Vec<String> = EDIT_TOOLS.iter().map(|s| s.to_string()).collect();
    let permission_mode = match settings.autonomy {
        Autonomy::Careful => {
            let mut cmds = Vec::new();
            shell_rules(CAREFUL_COMMANDS, &mut cmds);
            allowed.extend(cmds);
            PermissionMode::AcceptEdits
        }
        Autonomy::Balanced => {
            allowed.extend(["Bash", "PowerShell", "WebFetch", "WebSearch"].iter().map(|s| s.to_string()));
            PermissionMode::AcceptEdits
        }
        Autonomy::Autopilot => {
            allowed.extend(["Bash", "PowerShell", "WebFetch", "WebSearch"].iter().map(|s| s.to_string()));
            PermissionMode::Auto
        }
    };
    // Direct mode mirrors Claude Code used alone (its own model and effort): benchmark
    // 2026-11-25, a "tiny" bug routed to Haiku failed its first attempt and needed a retry.
    let (model, effort) = if spec.direct { (DEFAULT_MODEL, None) } else { (default_model(size), default_effort(size)) };
    Route {
        model: overrides.model.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| model.to_string()),
        effort: overrides.effort.or(effort),
        permission_mode,
        max_turns: overrides.max_turns.unwrap_or_else(|| default_max_turns(size)).clamp(1, 1000),
        allowed_tools: allowed,
        disallowed_tools: irreversible_deny_rules(&settings.irreversible),
        plan_first: !spec.direct && matches!(size, TaskSize::Large | TaskSize::Huge),
        // Large tasks keep everything: subagents and task lists can help them.
        lean: settings.lean && !matches!(size, TaskSize::Large | TaskSize::Huge),
        no_connectors: settings.connectors_when_needed && !needs_connectors(spec),
        no_skills: settings.skills_when_needed && !needs_skills(spec),
    }
}

/// Names of services people connect to Claude, the same in every language, and the word
/// "connector" in the 10 languages of the app. A safety net for the brief's own `connectors`.
const SERVICE_WORDS: &[&str] = &[
    "gmail", "outlook", "google drive", "google docs", "google sheets", "google calendar", "onedrive", "dropbox",
    "canva", "figma", "gamma", "notion", "slack", "discord", "telegram", "hubspot", "klaviyo", "airtable", "jira",
    "asana", "trello", "blender", "hugging face", "supabase", "cloudflare", "ahrefs", "amplitude",
    "supermetrics", "similarweb", "perplexity", "mcp",
];

/// "connector" in the 10 languages of the app; a plural or a gendered ending may follow.
const CONNECTOR_WORDS: &[&str] = &["connector", "connecteur", "conector", "konnektor", "konektor", "コネクタ", "커넥터", "कनेक्टर", "موصل"];

/// "skill" in the 10 languages of the app.
const SKILL_WORDS: &[&str] = &["skill", "compétence", "スキル", "스킬", "स्किल", "مهار"];

/// A ready-made skill may help: the brief says so, or the request speaks of skills.
pub fn needs_skills(spec: &TaskSpec) -> bool {
    spec.skills || mentions(spec, &[], SKILL_WORDS)
}

/// The task may use one of the person's connectors: the brief says so, it may send messages, or
/// it names a connected service. Whole words only, so that "mcp" is not found in "mcpherson".
pub fn needs_connectors(spec: &TaskSpec) -> bool {
    spec.connectors || spec.risks.contains(&Risk::ExternalMessages) || mentions(spec, SERVICE_WORDS, CONNECTOR_WORDS)
}

/// The services the brief names, as written in `SERVICE_WORDS` ("mcp" left out): the person
/// may connect them to Claude when they are not yet.
pub fn services_named(spec: &TaskSpec) -> Vec<String> {
    SERVICE_WORDS.iter().filter(|w| **w != "mcp" && mentions(spec, &[**w], &[])).map(|w| w.to_string()).collect()
}

/// Kinds of the skill catalog a request points to, from its words (a project still empty has
/// no files to tell them): a website, office documents, a Unity game.
pub fn kinds_from_words(text: &str) -> Vec<String> {
    let t = text.to_lowercase();
    let tokens: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // Whole words, or their start (sites, pages); other scripts and phrases as they are written.
    let has = |words: &[&str]| words.iter().any(|w| if w.is_ascii() && !w.contains(' ') { tokens.iter().any(|k| k.starts_with(w)) } else { t.contains(w) });
    let mut out = Vec::new();
    if has(&["site", "website", "web", "page", "html", "landing", "navigateur", "browser", "navegador", "webseite", "웹", "ウェブ", "वेबसाइट", "موقع", "situs"]) {
        out.push("static-web".to_string());
    }
    if has(&["pdf", "word", "docx", "excel", "xlsx", "powerpoint", "pptx", "tableur", "spreadsheet", "présentation", "presentation", "diaporama", "slides", "hoja de cálculo", "planilha", "tabelle", "folien"]) {
        out.push("documents".to_string());
    }
    if has(&["unity"]) {
        out.push("unity (c#)".to_string());
    }
    out
}

/// The brief names one of the person's connectors (their names as Claude Code lists them, 3
/// letters at least, whole words).
pub fn names_one_of(spec: &TaskSpec, names: &[String]) -> bool {
    let words: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).filter(|n| n.chars().count() >= 3).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    mentions(spec, &words, &[])
}

/// The brief names one of `exact` (whole words), or one of `stems` (a word that starts so).
fn mentions(spec: &TaskSpec, exact: &[&str], stems: &[&str]) -> bool {
    let mut text = [spec.title.as_str(), &spec.context, &spec.objective].join("\n");
    for s in spec.constraints.iter().chain(&spec.deliverables) {
        text.push('\n');
        text.push_str(s);
    }
    let text = text.to_lowercase();
    let edge = |c: Option<char>| c.map_or(true, |c| !c.is_alphanumeric());
    let found = |w: &str, ending: bool| {
        // Japanese, Korean, Hindi and Arabic words are not cut by spaces the same way.
        if !w.is_ascii() {
            return text.contains(w);
        }
        text.match_indices(w).any(|(i, _)| {
            let after = text[i + w.len()..].chars().next();
            edge(text[..i].chars().next_back()) && (edge(after) || (ending && after.is_some_and(|c| c.is_alphabetic())))
        })
    };
    exact.iter().any(|w| found(w, false)) || stems.iter().any(|w| found(w, true))
}

/// Share of the cap from which the rest can go to a cheaper model.
const NEAR_CAP: f64 = 0.75;
/// Never before this share, however long the conversation is.
const EARLIEST: f64 = 0.5;

/// Alias of the next model down, if there is one.
pub fn cheaper_model(model: &str) -> Option<&'static str> {
    let m = model.to_ascii_lowercase();
    if ["fable", "mythos", "opus"].iter().any(|k| m.contains(k)) {
        Some("sonnet")
    } else if m.contains("sonnet") {
        Some("haiku")
    } else {
        None
    }
}

/// The moment to change model. The new one has to read the whole conversation again (its cache is
/// its own): not worth it when that alone would take more than half of what is left. Under a small
/// cap that is already so at `NEAR_CAP` (first real try, 2026-12-14: 80,000 tokens to read, $0.20,
/// under a $1.20 cap), so the change comes sooner, while it still is worth it.
pub fn switch_now(spent: f64, cap: f64, reading_again: f64) -> bool {
    let left = cap - spent;
    let soon_too_late = spent >= cap * EARLIEST && reading_again * 3.0 > left;
    left > 0.0 && (spent >= cap * NEAR_CAP || soon_too_late) && reading_again * 2.0 <= left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_points_to_skills_and_services_by_its_words() {
        assert_eq!(kinds_from_words("Fais-moi un site pour ma boulangerie"), vec!["static-web"]);
        assert_eq!(kinds_from_words("Turn this table into an Excel file"), vec!["documents"]);
        assert!(kinds_from_words("Rename the variables").is_empty());
        let spec = TaskSpec { title: "Envoie le résumé sur Slack et dans Notion".into(), ..spec(TaskSize::Small) };
        assert_eq!(services_named(&spec), vec!["notion", "slack"]);
    }
    use crate::engine::spec::{Check, Criterion};

    #[test]
    fn the_model_changes_once_and_only_when_it_is_worth_it() {
        assert_eq!(cheaper_model("claude-fable-5-2"), Some("sonnet"));
        assert_eq!(cheaper_model("claude-opus-5-5"), Some("sonnet"));
        assert_eq!(cheaper_model("claude-sonnet-5-5"), Some("haiku"));
        assert_eq!(cheaper_model("claude-haiku-5-5"), None);
        assert!(!switch_now(2.9, 4.0, 0.1), "too early");
        assert!(switch_now(3.1, 4.0, 0.4));
        assert!(!switch_now(3.1, 4.0, 0.5), "reading again would take most of what is left");
        assert!(!switch_now(4.0, 4.0, 0.0), "the cap itself stops");
        // A small cap and a long conversation: sooner, or never.
        assert!(switch_now(0.6, 1.1, 0.2));
        assert!(!switch_now(0.5, 1.1, 0.2), "not in the first half");
        assert!(!switch_now(0.8, 1.1, 0.2));
    }

    fn spec(size: TaskSize) -> TaskSpec {
        TaskSpec {
            title: "t".into(),
            role: "r".into(),
            context: "c".into(),
            objective: "o".into(),
            constraints: vec![],
            deliverables: vec![],
            success_criteria: vec![Criterion { id: "c1".into(), description: "d".into(), check: Check::Judge }],
            output_format: "f".into(),
            size,
            risks: vec![],
            direct: false,
            express: false,
            connectors: false,
            skills: false,
        }
    }

    #[test]
    fn no_rule_contains_a_comma() {
        // The lists go to Claude Code as one comma-separated value (2.1.333 stops on several values).
        let mut s = Settings::default();
        for autonomy in [Autonomy::Careful, Autonomy::Balanced, Autonomy::Autopilot] {
            s.autonomy = autonomy;
            let r = route(&spec(TaskSize::Medium), &s, &RouteOverrides::default());
            assert!(!r.allowed_tools.is_empty() && !r.disallowed_tools.is_empty());
            for rule in r.allowed_tools.iter().chain(&r.disallowed_tools) {
                assert!(!rule.contains(','), "{rule}");
            }
        }
    }

    #[test]
    fn connectors_are_loaded_only_when_the_task_needs_one() {
        let s = Settings::default();
        assert!(s.connectors_when_needed, "on by default");
        let plain = spec(TaskSize::Small);
        assert!(route(&plain, &s, &RouteOverrides::default()).no_connectors);
        let off = Settings { connectors_when_needed: false, ..Settings::default() };
        assert!(!route(&plain, &off, &RouteOverrides::default()).no_connectors, "the setting turns it off");
        let mut flagged = spec(TaskSize::Small);
        flagged.connectors = true;
        assert!(!route(&flagged, &s, &RouteOverrides::default()).no_connectors, "the brief says so");
        let mut messages = spec(TaskSize::Small);
        messages.risks = vec![Risk::ExternalMessages];
        assert!(needs_connectors(&messages));
        let mut big = spec(TaskSize::Huge);
        big.objective = "Build the whole app".into();
        assert!(route(&big, &s, &RouteOverrides::default()).no_connectors, "large tasks too");
        for text in ["Send the menu to my Gmail", "Make a poster in Canva", "Utilise mon connecteur Notion", "Usa mis conectores", "Use the MCP server", "Konnektoren nutzen", "Figma のデザイン", "Gmailのコネクタで送って"] {
            let mut t = spec(TaskSize::Small);
            t.objective = text.into();
            assert!(needs_connectors(&t), "{text}");
        }
        for text in ["Draw on a canvas element", "A linear-gradient background", "The McPherson family bakery", "Contact: hello@example.com", "Add a calendar of events to the page"] {
            let mut t = spec(TaskSize::Small);
            t.objective = text.into();
            assert!(!needs_connectors(&t), "{text}");
        }
    }

    #[test]
    fn the_person_s_own_connectors_are_known_by_name() {
        let names = vec!["Stripe".to_string(), "sentry".to_string(), "x".to_string()];
        let mut t = spec(TaskSize::Small);
        t.objective = "Check the last Stripe payments".into();
        assert!(names_one_of(&t, &names));
        t.objective = "A page about stripes and a sentryman".into();
        assert!(!names_one_of(&t, &names), "whole words");
        t.objective = "x marks the spot".into();
        assert!(!names_one_of(&t, &names), "too short to mean anything");
    }

    #[test]
    fn skills_are_offered_only_when_one_may_help() {
        let s = Settings::default();
        assert!(s.skills_when_needed, "on by default");
        assert!(route(&spec(TaskSize::Small), &s, &RouteOverrides::default()).no_skills);
        let off = Settings { skills_when_needed: false, ..Settings::default() };
        assert!(!route(&spec(TaskSize::Small), &off, &RouteOverrides::default()).no_skills);
        let mut flagged = spec(TaskSize::Small);
        flagged.skills = true;
        assert!(needs_skills(&flagged), "the brief says so");
        for text in ["Use my pdf skill", "Utilise mes compétences", "スキルを使って"] {
            let mut t = spec(TaskSize::Small);
            t.objective = text.into();
            assert!(needs_skills(&t), "{text}");
        }
        let mut t = spec(TaskSize::Small);
        t.objective = "A page for my bakery".into();
        assert!(!needs_skills(&t));
    }

    #[test]
    fn size_drives_model_and_effort() {
        let s = Settings::default();
        let r = route(&spec(TaskSize::Tiny), &s, &RouteOverrides::default());
        assert_eq!((r.model.as_str(), r.effort), ("haiku", Some(Effort::Low)));
        let r = route(&spec(TaskSize::Medium), &s, &RouteOverrides::default());
        assert_eq!((r.model.as_str(), r.effort), (DEFAULT_MODEL, None), "Claude Code's defaults are kept");
        let r = route(&spec(TaskSize::Huge), &s, &RouteOverrides::default());
        assert_eq!((r.model.as_str(), r.effort), ("opus", Some(Effort::Xhigh)));
        assert!(r.plan_first);
    }

    #[test]
    fn direct_mode_uses_claude_codes_defaults() {
        let mut s = spec(TaskSize::Tiny);
        s.direct = true;
        let r = route(&s, &Settings::default(), &RouteOverrides::default());
        assert_eq!((r.model.as_str(), r.effort), (DEFAULT_MODEL, None));
        assert!(r.disallowed_tools.iter().any(|x| x == "Bash(git push *)"), "guard-rails stay");
    }

    #[test]
    fn irreversible_actions_are_denied_by_default() {
        let r = route(&spec(TaskSize::Small), &Settings::default(), &RouteOverrides::default());
        for needle in ["Bash(git push *)", "Bash(npm publish *)", "Bash(vercel *)", "PowerShell(Remove-Item -Recurse *)", "Bash(shutdown *)"] {
            assert!(r.disallowed_tools.iter().any(|x| x == needle), "missing {needle}");
        }
    }

    #[test]
    fn explicit_authorization_lifts_only_that_rule() {
        let mut s = Settings::default();
        s.irreversible.allow_git_push = true;
        let r = route(&spec(TaskSize::Small), &s, &RouteOverrides::default());
        assert!(!r.disallowed_tools.iter().any(|x| x.contains("git push")));
        assert!(r.disallowed_tools.iter().any(|x| x.contains("npm publish")));
        assert!(r.disallowed_tools.iter().any(|x| x.contains("shutdown")), "never-allowed rules stay");
    }

    #[test]
    fn autonomy_levels() {
        let mut s = Settings::default();
        s.autonomy = Autonomy::Careful;
        let r = route(&spec(TaskSize::Small), &s, &RouteOverrides::default());
        assert_eq!(r.permission_mode, PermissionMode::AcceptEdits);
        assert!(!r.allowed_tools.iter().any(|t| t == "Bash"), "careful runs have no blanket shell access");
        assert!(r.allowed_tools.iter().any(|t| t == "Bash(npm test *)"));
        s.autonomy = Autonomy::Autopilot;
        assert_eq!(route(&spec(TaskSize::Small), &s, &RouteOverrides::default()).permission_mode, PermissionMode::Auto);
    }

    #[test]
    fn expert_overrides() {
        let o = RouteOverrides { model: Some("fable".into()), effort: Some(Effort::Max), max_turns: Some(5000) };
        let r = route(&spec(TaskSize::Small), &Settings::default(), &o);
        assert_eq!(r.model, "fable");
        assert_eq!(r.effort, Some(Effort::Max));
        assert_eq!(r.max_turns, 1000);
    }
}
