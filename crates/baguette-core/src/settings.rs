use crate::budget::Caps;
use crate::claude::ConnectionMode;
use serde::{Deserialize, Serialize};

/// The 10 interface languages (Phase 0 decision).
pub const LANGUAGES: [&str; 10] = ["en", "es", "pt", "fr", "de", "ja", "ko", "hi", "ar", "id"];

pub fn language_name(code: &str) -> &'static str {
    match code {
        "fr" => "French",
        "es" => "Spanish",
        "pt" => "Brazilian Portuguese",
        "de" => "German",
        "ja" => "Japanese",
        "ko" => "Korean",
        "hi" => "Hindi",
        "ar" => "Arabic",
        "id" => "Indonesian",
        _ => "English",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiMode {
    #[default]
    Beginner,
    Expert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Autonomy {
    Careful,
    #[default]
    Balanced,
    Autopilot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionPlan {
    #[default]
    Pro,
    Max5x,
    Max20x,
    Ultra,
    Team,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Currency {
    #[default]
    Eur,
    Usd,
}

/// Colours of the window: follow the system, always light, or always black.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Black,
}

/// Irreversible actions are denied to the agent unless explicitly allowed here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Irreversible {
    pub allow_git_push: bool,
    pub allow_deploy: bool,
    pub allow_publish: bool,
    pub allow_destructive_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: String,
    pub ui_mode: UiMode,
    pub theme: Theme,
    pub autonomy: Autonomy,
    pub connection_mode: ConnectionMode,
    pub currency: Currency,
    /// EUR per USD used to display quotes (refreshed later from the ECB feed).
    pub usd_to_eur: f64,
    pub plan: SubscriptionPlan,
    pub caps: Caps,
    pub irreversible: Irreversible,
    /// Minimum trust score to install a third-party skill.
    pub skill_policy: crate::skillscan::SkillPolicy,
    /// Skills suggested for each kind of project: not at all, suggested, or installed by Baguette.
    pub skill_suggest: crate::skillhub::SkillSuggest,
    /// Photograph web results (desktop + phone) during the verification (Pro).
    pub screenshots: bool,
    /// Fix failed criteria automatically once, in the same session (Pro).
    pub auto_retry: bool,
    /// Express path: small precise requests in projects with tests skip the preparation call
    /// and are checked by the project's tests only.
    pub express: bool,
    /// Lean context: small and medium tasks load only the built-in tools they can use.
    pub lean: bool,
    /// The person's connectors (MCP servers, claude.ai connectors) are loaded only for the tasks
    /// that need one. Measured on 2026-12-15 (Claude Code 2.1.335, the owner's connectors, 3 runs
    /// each side): about half the cost of a small task.
    pub connectors_when_needed: bool,
    /// When the chosen model is busy or unavailable, the model one step cheaper answers instead
    /// of the task failing (Claude Code's `--fallback-model`).
    pub fallback_model: bool,
    /// Small and medium tasks get the Skill tool, and so the list of every installed skill, only
    /// when one may help or the project has its own. Measured on 2026-12-15 (Claude Code 2.1.335,
    /// the owner's 122 skills, 3 runs each side): 26,000 tokens at the start instead of 14,000, and
    /// about 44 to 63 % of the cost of a small task.
    pub skills_when_needed: bool,
    /// With an API key: each request can be marked "not urgent", and the steps that allow it are
    /// then deferred (half price, up to an hour longer). Off: nothing is ever deferred.
    pub batch: bool,
    /// Close to the cap, finish with a cheaper model instead of being stopped there.
    pub cheaper_near_cap: bool,
    /// A task cut short by the usage limit continues by itself once the limit is reset.
    pub resume_after_limit: bool,
    /// With a subscription: use at most this share of the weekly limit per day (percent).
    /// Reached, it stops new requests only; work already started goes on. None = off.
    pub daily_week_pct: Option<f64>,
    /// A notification once a month when the month's spending reaches this amount (USD at list
    /// price, like the caps). It stops nothing. None = off.
    pub spend_alert_usd: Option<f64>,
    /// A second folder (a USB key, a synced folder) that also gets each daily copy of the data, in
    /// its own "baguette-backups" sub-folder. None = only next to the database.
    pub backup_folder: Option<String>,
    /// A desktop notification when a task finishes or a waiting request goes out, while the
    /// window is not in front.
    pub notify: bool,
    pub onboarded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: "en".into(),
            ui_mode: UiMode::Beginner,
            theme: Theme::Auto,
            autonomy: Autonomy::Balanced,
            connection_mode: ConnectionMode::ApiKey,
            currency: Currency::Eur,
            usd_to_eur: 0.87,
            plan: SubscriptionPlan::Pro,
            caps: Caps { per_task_usd: Some(3.0), per_day_usd: None, per_month_usd: None },
            irreversible: Irreversible::default(),
            skill_policy: crate::skillscan::SkillPolicy::Standard,
            skill_suggest: crate::skillhub::SkillSuggest::Suggest,
            screenshots: true,
            auto_retry: true,
            cheaper_near_cap: false,
            resume_after_limit: true,
            express: true,
            lean: true,
            connectors_when_needed: true,
            fallback_model: true,
            skills_when_needed: true,
            batch: false,
            daily_week_pct: None,
            spend_alert_usd: None,
            backup_folder: None,
            notify: true,
            onboarded: false,
        }
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        if !LANGUAGES.contains(&self.language.as_str()) {
            self.language = "en".into();
        }
        if !(self.usd_to_eur.is_finite() && self.usd_to_eur > 0.1 && self.usd_to_eur < 10.0) {
            self.usd_to_eur = 0.87;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe() {
        let s = Settings::default();
        assert_eq!(s.irreversible, Irreversible::default());
        assert!(!s.irreversible.allow_git_push);
        assert_eq!(s.connection_mode, ConnectionMode::ApiKey);
        assert!(s.caps.per_task_usd.is_some());
        assert!(!s.batch, "nobody waits without having asked to");
    }

    #[test]
    fn partial_json_is_filled_with_defaults() {
        let s: Settings = serde_json::from_str(r#"{"language":"fr"}"#).unwrap();
        assert_eq!(s.language, "fr");
        assert_eq!(s.autonomy, Autonomy::Balanced);
        let bad: Settings = serde_json::from_str(r#"{"language":"xx","usd_to_eur":-1}"#).unwrap();
        let bad = bad.normalized();
        assert_eq!(bad.language, "en");
        assert_eq!(bad.usd_to_eur, 0.87);
    }
}
