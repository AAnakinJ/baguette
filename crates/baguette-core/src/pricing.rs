//! List prices used for quotes and live cost tracking (USD per million tokens).
//! Source: Anthropic first-party API price list cached 2026-11-03. The CLI's own
//! `total_cost_usd` stays the reference for finished runs; this table only estimates.
//! Checked on the pricing page on 2026-11-30 (Sonnet 5 stays at $2 / $10).
//! Cache writes = 1.25x input for 5 minutes, 2x for one hour; cache reads as listed or 0.1x input.
//! The CLI's table can differ (2.1.220 still counts Sonnet 5 at $3 / $15): the app learns the ratio
//! from finished runs so that live figures, caps and stopped runs use the same scale.

use crate::claude::TokenUsage;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_write: f64,
    pub cache_read: f64,
}

const fn p(input: f64, output: f64, cache_read: f64) -> ModelPrice {
    ModelPrice { input, output, cache_write: input * 1.25, cache_read }
}

/// Haiku 5.5 only: a request whose prompt (cache reads and writes included) is above this size pays
/// five times the listed rates. Source: platform.claude.com pricing page, read on 2026-12-01.
const HAIKU_5_5_LONG_PROMPT: u64 = 100_000;
const HAIKU_5_5_LONG_FACTOR: f64 = 5.0;

/// First match wins, so more specific ids come first.
const TABLE: &[(&str, ModelPrice)] = &[
    ("fable-5-2", p(8.0, 40.0, 0.20)),
    ("mythos-5-2", p(8.0, 40.0, 0.20)),
    // 5.1: same list price as 5, cheaper cache reads (pricing page, 2026-12-01).
    ("fable-5-1", p(10.0, 50.0, 0.25)),
    ("mythos-5-1", p(10.0, 50.0, 0.25)),
    ("fable-5", p(10.0, 50.0, 1.00)),
    ("mythos-5", p(10.0, 50.0, 1.00)),
    ("opus-5-5", p(4.0, 20.0, 0.20)),
    ("opus-5", p(5.0, 25.0, 0.50)),
    ("opus-4", p(5.0, 25.0, 0.50)),
    ("sonnet-5-5", p(2.0, 10.0, 0.10)),
    ("sonnet-5", p(2.0, 10.0, 0.20)),
    ("sonnet-4", p(3.0, 15.0, 0.30)),
    ("haiku-5-5", p(0.10, 0.50, 0.01)),
    ("haiku-4-5", p(1.0, 5.0, 0.10)),
    ("haiku", p(1.0, 5.0, 0.10)),
];

/// Claude Code aliases -> current model ids. The real mapping depends on the installed
/// CLI version; the app learns it from each run's `init` event and stores it.
pub fn default_alias_target(alias: &str) -> Option<&'static str> {
    match alias {
        "fable" => Some("claude-fable-5-2"),
        "opus" => Some("claude-opus-5-5"),
        // "default" = whatever Claude Code picks; Sonnet until the app has seen a run.
        "sonnet" | "default" => Some("claude-sonnet-5-5"),
        "haiku" => Some("claude-haiku-5-5"),
        _ => None,
    }
}

/// A model id as people say it: "claude-opus-5-5[1m]" -> "Opus 5.5", "claude-haiku-4-5-20251001"
/// -> "Haiku 4.5". Anything else is returned as it is.
pub fn display_name(id: &str) -> String {
    let base = id.split('[').next().unwrap_or(id);
    let Some(rest) = base.strip_prefix("claude-") else { return id.to_string() };
    let mut parts = rest.split('-');
    let Some(family) = parts.next().filter(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_alphabetic())) else { return id.to_string() };
    let version: Vec<&str> = parts.take_while(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())).collect();
    let mut name: String = family[..1].to_uppercase() + &family[1..];
    if !version.is_empty() {
        name = format!("{name} {}", version.join("."));
    }
    name
}

/// Claude Code version from which a subscription runs Opus when no model is named (it was
/// Sonnet on Pro and Team before; monthly watch of December 2026).
pub const OPUS_BY_DEFAULT_SINCE: (u32, u32, u32) = (2, 1, 280);

/// What Claude Code runs when no model is named, before Baguette has seen it run once: Opus on a
/// subscription with a recent Claude Code (or an unknown version: people install the latest),
/// Sonnet otherwise. After the first run, the model Claude Code really used is learned instead.
pub fn default_model_guess(subscription: bool, claude_version: Option<(u32, u32, u32)>) -> &'static str {
    if subscription && claude_version.is_none_or(|v| v >= OPUS_BY_DEFAULT_SINCE) {
        "claude-opus-5-5"
    } else {
        "claude-sonnet-5-5"
    }
}

pub fn price_for(model: &str) -> ModelPrice {
    let id = default_alias_target(model).unwrap_or(model).to_ascii_lowercase();
    TABLE
        .iter()
        .find(|(k, _)| id.contains(k))
        .map(|(_, p)| *p)
        // Unknown model: price like the current Sonnet (documented fallback).
        .unwrap_or(p(2.0, 10.0, 0.10))
}

pub fn cost_usd(model: &str, u: &TokenUsage) -> f64 {
    let pr = price_for(model);
    (u.input_tokens as f64 * pr.input
        + u.output_tokens as f64 * pr.output
        + u.cache_creation_input_tokens.saturating_sub(u.cache_creation_1h_input_tokens) as f64 * pr.cache_write
        + u.cache_creation_1h_input_tokens as f64 * pr.input * 2.0
        + u.cache_read_input_tokens as f64 * pr.cache_read)
        / 1_000_000.0
}

/// Cost of ONE request. Unlike `cost_usd`, which also prices totals over many requests, it knows the
/// size of the prompt, so it can apply the long-prompt rates.
pub fn request_cost_usd(model: &str, u: &TokenUsage) -> f64 {
    let id = default_alias_target(model).unwrap_or(model).to_ascii_lowercase();
    let prompt = u.input_tokens + u.cache_creation_input_tokens + u.cache_read_input_tokens;
    let long = id.contains("haiku-5-5") && prompt > HAIKU_5_5_LONG_PROMPT;
    cost_usd(model, u) * if long { HAIKU_5_5_LONG_FACTOR } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_named_as_people_say_them() {
        assert_eq!(display_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(display_name("claude-opus-5-5[1m]"), "Opus 5.5");
        assert_eq!(display_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(display_name("claude-fable-5"), "Fable 5");
        assert_eq!(display_name("<synthetic>"), "<synthetic>");
        assert_eq!(display_name(""), "");
    }

    #[test]
    fn the_first_guess_follows_the_connection_and_the_version() {
        assert_eq!(default_model_guess(true, Some((2, 1, 334))), "claude-opus-5-5");
        assert_eq!(default_model_guess(true, Some((2, 1, 280))), "claude-opus-5-5");
        assert_eq!(default_model_guess(true, Some((2, 1, 220))), "claude-sonnet-5-5", "older Claude Code: Sonnet on Pro");
        assert_eq!(default_model_guess(true, None), "claude-opus-5-5");
        assert_eq!(default_model_guess(false, Some((2, 1, 334))), "claude-sonnet-5-5", "API key: Sonnet");
        assert!(price_for(default_model_guess(true, None)).input > price_for(default_model_guess(false, None)).input);
    }

    #[test]
    fn specific_ids_win() {
        assert_eq!(price_for("claude-opus-5-5").input, 4.0);
        assert_eq!(price_for("claude-opus-5").input, 5.0);
        assert_eq!(price_for("claude-sonnet-5-5").cache_read, 0.10);
        assert_eq!(price_for("claude-haiku-4-5-20251001").input, 1.0);
        assert_eq!(price_for("claude-fable-5-2").output, 40.0);
        assert_eq!(price_for("claude-fable-5-1").cache_read, 0.25);
        assert_eq!(price_for("claude-fable-5").cache_read, 1.00);
        assert_eq!(price_for("sonnet"), price_for("claude-sonnet-5-5"));
    }

    #[test]
    fn haiku_5_5_long_prompts_cost_five_times_more() {
        let at = TokenUsage { input_tokens: 60_000, cache_read_input_tokens: 40_000, ..Default::default() };
        let over = TokenUsage { cache_creation_input_tokens: 1, ..at };
        assert!((request_cost_usd("haiku", &at) - 0.0064).abs() < 1e-9);
        assert!((request_cost_usd("haiku", &over) - 5.0 * cost_usd("haiku", &over)).abs() < 1e-12);
        assert_eq!(request_cost_usd("claude-sonnet-5-5", &over), cost_usd("claude-sonnet-5-5", &over));
        assert_eq!(request_cost_usd("claude-haiku-4-5-20251001", &over), cost_usd("claude-haiku-4-5-20251001", &over));
    }

    #[test]
    fn cost_formula() {
        let u = TokenUsage { input_tokens: 1_000_000, output_tokens: 100_000, cache_read_input_tokens: 1_000_000, ..Default::default() };
        // sonnet 5.5: 2 + 1 + 0.10
        assert!((cost_usd("claude-sonnet-5-5", &u) - 3.10).abs() < 1e-9);
        // One-hour cache writes cost 2x input, five-minute ones 1.25x.
        let w = TokenUsage { cache_creation_input_tokens: 1_000_000, cache_creation_1h_input_tokens: 400_000, ..Default::default() };
        assert!((cost_usd("claude-sonnet-5-5", &w) - (0.6 * 2.5 + 0.4 * 4.0)).abs() < 1e-9);
    }
}
