//! GRILL -> REPROMPT -> ROUTING -> EXECUTION -> VERIFICATION.

pub mod express;
pub mod freelance;
pub mod grill;
pub mod llm;
pub mod night;
pub mod project;
pub mod prompts;
pub mod reprompt;
pub mod routing;
pub mod spec;
pub mod task;
pub mod verify;

/// Helper models (cheap and fast) used around the main run.
pub const GRILL_MODEL: &str = "haiku";

/// Claude Code version from which "haiku" is Haiku 5.5.
pub const HAIKU_5_5_SINCE: (u32, u32, u32) = (2, 1, 293);

/// The model that writes the brief and reviews the work. Haiku 5.5 did as well as Sonnet on both
/// (trial of 2026-12-03: the same planted defects found, the same decisions, briefs nearly as
/// complete) for a twentieth of the price. Before Claude Code 2.1.293 "haiku" is Haiku 4.5, tried
/// on 2026-11-25: no cheaper (long reasoning) and weaker briefs, so Sonnet stays.
pub fn helper_model(claude_version: Option<(u32, u32, u32)>) -> &'static str {
    if claude_version.is_some_and(|v| v >= HAIKU_5_5_SINCE) {
        "haiku"
    } else {
        "sonnet"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_use_haiku_once_it_is_haiku_5_5() {
        assert_eq!(helper_model(Some((2, 1, 335))), "haiku");
        assert_eq!(helper_model(Some((2, 1, 293))), "haiku");
        assert_eq!(helper_model(Some((2, 1, 292))), "sonnet");
        assert_eq!(helper_model(Some((2, 1, 220))), "sonnet");
        assert_eq!(helper_model(None), "sonnet", "unknown: as before");
    }
}
