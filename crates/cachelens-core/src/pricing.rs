use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Per-million-token pricing for a given LLM model family.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPricing {
    pub model_pattern: &'static str,
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub cache_read_per_mtok: f64,
    pub cache_write_per_mtok: f64,
}

/// Token counts reported by an LLM provider for a single turn or summed across a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageMetrics {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl UsageMetrics {
    pub fn accumulate(&mut self, other: UsageMetrics) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
    }

    pub fn total_prompt_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }
}

/// USD breakdown for a single turn or aggregated session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CostBreakdown {
    pub total_usd: f64,
    pub input_usd: f64,
    pub output_usd: f64,
    pub cache_read_usd: f64,
    pub cache_write_usd: f64,
    pub cache_savings_usd: f64,
    pub cache_hit_ratio: f64,
}

/// Hypothetical cost estimate if the same token volume ran on a different model tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhatIfEstimate {
    pub target_model: String,
    pub estimated_usd: f64,
    pub delta_usd: f64,
    pub savings_pct: f64,
}

const PRICING_TABLE: &[ModelPricing] = &[
    // Anthropic (most specific versions before broader prefixes)
    ModelPricing {
        model_pattern: "claude-opus-4-6",
        input_per_mtok: 15.0,
        output_per_mtok: 75.0,
        cache_read_per_mtok: 1.50,
        cache_write_per_mtok: 18.75,
    },
    ModelPricing {
        model_pattern: "claude-opus-4-5",
        input_per_mtok: 5.0,
        output_per_mtok: 25.0,
        cache_read_per_mtok: 0.50,
        cache_write_per_mtok: 6.25,
    },
    ModelPricing {
        model_pattern: "claude-opus-4",
        input_per_mtok: 15.0,
        output_per_mtok: 75.0,
        cache_read_per_mtok: 1.50,
        cache_write_per_mtok: 18.75,
    },
    ModelPricing {
        model_pattern: "claude-sonnet-4-6",
        input_per_mtok: 3.0,
        output_per_mtok: 15.0,
        cache_read_per_mtok: 0.30,
        cache_write_per_mtok: 3.75,
    },
    ModelPricing {
        model_pattern: "claude-sonnet-4-5",
        input_per_mtok: 3.0,
        output_per_mtok: 15.0,
        cache_read_per_mtok: 0.30,
        cache_write_per_mtok: 3.75,
    },
    ModelPricing {
        model_pattern: "claude-sonnet-4",
        input_per_mtok: 3.0,
        output_per_mtok: 15.0,
        cache_read_per_mtok: 0.30,
        cache_write_per_mtok: 3.75,
    },
    ModelPricing {
        model_pattern: "claude-3-7-sonnet",
        input_per_mtok: 3.0,
        output_per_mtok: 15.0,
        cache_read_per_mtok: 0.30,
        cache_write_per_mtok: 3.75,
    },
    ModelPricing {
        model_pattern: "claude-3-5-sonnet",
        input_per_mtok: 3.0,
        output_per_mtok: 15.0,
        cache_read_per_mtok: 0.30,
        cache_write_per_mtok: 3.75,
    },
    ModelPricing {
        model_pattern: "claude-haiku-4-5",
        input_per_mtok: 1.0,
        output_per_mtok: 5.0,
        cache_read_per_mtok: 0.10,
        cache_write_per_mtok: 1.25,
    },
    ModelPricing {
        model_pattern: "claude-haiku-4",
        input_per_mtok: 0.80,
        output_per_mtok: 4.0,
        cache_read_per_mtok: 0.08,
        cache_write_per_mtok: 1.00,
    },
    ModelPricing {
        model_pattern: "claude-3-5-haiku",
        input_per_mtok: 0.80,
        output_per_mtok: 4.0,
        cache_read_per_mtok: 0.08,
        cache_write_per_mtok: 1.00,
    },
    // OpenAI
    ModelPricing {
        model_pattern: "gpt-5-nano",
        input_per_mtok: 0.05,
        output_per_mtok: 0.40,
        cache_read_per_mtok: 0.005,
        cache_write_per_mtok: 0.05,
    },
    ModelPricing {
        model_pattern: "gpt-5-mini",
        input_per_mtok: 0.25,
        output_per_mtok: 2.00,
        cache_read_per_mtok: 0.025,
        cache_write_per_mtok: 0.25,
    },
    ModelPricing {
        model_pattern: "gpt-5",
        input_per_mtok: 1.25,
        output_per_mtok: 10.00,
        cache_read_per_mtok: 0.125,
        cache_write_per_mtok: 1.25,
    },
    ModelPricing {
        model_pattern: "gpt-4.1-nano",
        input_per_mtok: 0.10,
        output_per_mtok: 0.40,
        cache_read_per_mtok: 0.025,
        cache_write_per_mtok: 0.10,
    },
    ModelPricing {
        model_pattern: "gpt-4.1-mini",
        input_per_mtok: 0.40,
        output_per_mtok: 1.60,
        cache_read_per_mtok: 0.10,
        cache_write_per_mtok: 0.40,
    },
    ModelPricing {
        model_pattern: "gpt-4.1",
        input_per_mtok: 2.00,
        output_per_mtok: 8.00,
        cache_read_per_mtok: 0.50,
        cache_write_per_mtok: 2.00,
    },
    ModelPricing {
        model_pattern: "gpt-4o-mini",
        input_per_mtok: 0.15,
        output_per_mtok: 0.60,
        cache_read_per_mtok: 0.075,
        cache_write_per_mtok: 0.15,
    },
    ModelPricing {
        model_pattern: "gpt-4o",
        input_per_mtok: 2.50,
        output_per_mtok: 10.00,
        cache_read_per_mtok: 1.25,
        cache_write_per_mtok: 2.50,
    },
    ModelPricing {
        model_pattern: "o4-mini",
        input_per_mtok: 1.10,
        output_per_mtok: 4.40,
        cache_read_per_mtok: 0.275,
        cache_write_per_mtok: 1.10,
    },
    ModelPricing {
        model_pattern: "o3-mini",
        input_per_mtok: 1.10,
        output_per_mtok: 4.40,
        cache_read_per_mtok: 0.55,
        cache_write_per_mtok: 1.10,
    },
    ModelPricing {
        model_pattern: "o3",
        input_per_mtok: 2.00,
        output_per_mtok: 8.00,
        cache_read_per_mtok: 0.50,
        cache_write_per_mtok: 2.00,
    },
    // Google Gemini
    ModelPricing {
        model_pattern: "gemini-2.5-pro",
        input_per_mtok: 1.25,
        output_per_mtok: 10.00,
        cache_read_per_mtok: 0.125,
        cache_write_per_mtok: 1.25,
    },
    ModelPricing {
        model_pattern: "gemini-2.5-flash-lite",
        input_per_mtok: 0.10,
        output_per_mtok: 0.40,
        cache_read_per_mtok: 0.01,
        cache_write_per_mtok: 0.10,
    },
    ModelPricing {
        model_pattern: "gemini-2.5-flash",
        input_per_mtok: 0.30,
        output_per_mtok: 2.50,
        cache_read_per_mtok: 0.03,
        cache_write_per_mtok: 0.30,
    },
    ModelPricing {
        model_pattern: "gemini-2.0-flash-lite",
        input_per_mtok: 0.075,
        output_per_mtok: 0.30,
        cache_read_per_mtok: 0.01875,
        cache_write_per_mtok: 0.075,
    },
    ModelPricing {
        model_pattern: "gemini-2.0-flash",
        input_per_mtok: 0.10,
        output_per_mtok: 0.40,
        cache_read_per_mtok: 0.025,
        cache_write_per_mtok: 0.10,
    },
    // DeepSeek (direct or via OpenRouter `deepseek/...`)
    ModelPricing {
        model_pattern: "deepseek-reasoner",
        input_per_mtok: 0.55,
        output_per_mtok: 2.19,
        cache_read_per_mtok: 0.14,
        cache_write_per_mtok: 0.55,
    },
    ModelPricing {
        model_pattern: "deepseek-chat",
        input_per_mtok: 0.27,
        output_per_mtok: 1.10,
        cache_read_per_mtok: 0.07,
        cache_write_per_mtok: 0.27,
    },
];

const FALLBACK_PRICING: ModelPricing = ModelPricing {
    model_pattern: "default",
    input_per_mtok: 3.0,
    output_per_mtok: 15.0,
    cache_read_per_mtok: 0.30,
    cache_write_per_mtok: 3.75,
};

#[derive(Debug, Clone, Deserialize)]
struct ExternalPricingEntry {
    model_pattern: String,
    input_per_mtok: f64,
    output_per_mtok: f64,
    cache_read_per_mtok: f64,
    cache_write_per_mtok: f64,
}

#[derive(Debug, Clone)]
struct OwnedPricingEntry {
    model_pattern: &'static str,
    input_per_mtok: f64,
    output_per_mtok: f64,
    cache_read_per_mtok: f64,
    cache_write_per_mtok: f64,
}

static EXTERNAL_PRICING: OnceLock<Vec<OwnedPricingEntry>> = OnceLock::new();

fn external_pricing_entries() -> &'static [OwnedPricingEntry] {
    EXTERNAL_PRICING.get_or_init(|| {
        let path = std::env::var("CACHELENS_PRICING_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                crate::config::user_home_dir().map(|h| h.join(".cachelens").join("pricing.json"))
            });
        let Some(path) = path else {
            return Vec::new();
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let Ok(entries) = serde_json::from_str::<Vec<ExternalPricingEntry>>(&raw) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .filter(|e| !e.model_pattern.trim().is_empty())
            .map(|e| {
                let leaked: &'static str =
                    Box::leak(e.model_pattern.trim().to_ascii_lowercase().into_boxed_str());
                OwnedPricingEntry {
                    model_pattern: leaked,
                    input_per_mtok: e.input_per_mtok,
                    output_per_mtok: e.output_per_mtok,
                    cache_read_per_mtok: e.cache_read_per_mtok,
                    cache_write_per_mtok: e.cache_write_per_mtok,
                }
            })
            .collect()
    })
}

fn normalize_model_name(model: &str) -> &str {
    let trimmed = model.trim();
    trimmed
        .strip_prefix("anthropic/")
        .or_else(|| trimmed.strip_prefix("openai/"))
        .or_else(|| trimmed.strip_prefix("google/"))
        .or_else(|| trimmed.strip_prefix("deepseek/"))
        .or_else(|| trimmed.strip_prefix("models/"))
        .unwrap_or(trimmed)
}

fn pattern_matches(normalized: &str, pattern: &str) -> bool {
    let Some(rest) = normalized.strip_prefix(pattern) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with('-')
        || rest.starts_with('.')
        || rest.starts_with(':')
        || rest.starts_with('@')
}

/// Resolves pricing for a model name and indicates whether fallback pricing was used.
pub fn lookup_pricing_status(model: &str) -> (ModelPricing, bool) {
    let lower = model.trim().to_ascii_lowercase();
    let normalized = normalize_model_name(&lower);
    for entry in external_pricing_entries() {
        if pattern_matches(normalized, entry.model_pattern) {
            return (
                ModelPricing {
                    model_pattern: entry.model_pattern,
                    input_per_mtok: entry.input_per_mtok,
                    output_per_mtok: entry.output_per_mtok,
                    cache_read_per_mtok: entry.cache_read_per_mtok,
                    cache_write_per_mtok: entry.cache_write_per_mtok,
                },
                false,
            );
        }
    }
    for entry in PRICING_TABLE {
        if pattern_matches(normalized, entry.model_pattern) {
            return (*entry, false);
        }
    }
    (FALLBACK_PRICING, true)
}

/// Resolves pricing for a model name using normalized boundary-aware matching.
/// More specific patterns (e.g. `gpt-4.1-mini`, `gpt-4o-mini`) appear before
/// their prefixes (`gpt-4.1`, `gpt-4o`) in `PRICING_TABLE`.
pub fn lookup_pricing(model: &str) -> ModelPricing {
    lookup_pricing_status(model).0
}

/// Computes exact USD cost breakdown and prompt-cache savings for a model turn.
pub fn calculate_cost_usd(model: &str, usage: &UsageMetrics) -> CostBreakdown {
    let pricing = lookup_pricing(model);
    let mtok = 1_000_000.0;

    let input_usd = (usage.input_tokens as f64 / mtok) * pricing.input_per_mtok;
    let output_usd = (usage.output_tokens as f64 / mtok) * pricing.output_per_mtok;
    let cache_read_usd = (usage.cache_read_tokens as f64 / mtok) * pricing.cache_read_per_mtok;
    let cache_write_usd = (usage.cache_write_tokens as f64 / mtok) * pricing.cache_write_per_mtok;
    let total_usd = input_usd + output_usd + cache_read_usd + cache_write_usd;

    let full_input_equiv_of_reads =
        (usage.cache_read_tokens as f64 / mtok) * pricing.input_per_mtok;
    let cache_savings_usd = (full_input_equiv_of_reads - cache_read_usd).max(0.0);

    let total_prompt = usage.total_prompt_tokens();
    let cache_hit_ratio = if total_prompt > 0 {
        usage.cache_read_tokens as f64 / total_prompt as f64
    } else {
        0.0
    };

    CostBreakdown {
        total_usd,
        input_usd,
        output_usd,
        cache_read_usd,
        cache_write_usd,
        cache_savings_usd,
        cache_hit_ratio,
    }
}

/// Estimates cost if the accumulated session usage had executed on alternative models.
pub fn simulate_what_if(
    actual_total_usd: f64,
    usage_totals: &UsageMetrics,
    target_models: &[&str],
) -> Vec<WhatIfEstimate> {
    target_models
        .iter()
        .map(|target| {
            let simulated = calculate_cost_usd(target, usage_totals).total_usd;
            let delta_usd = actual_total_usd - simulated;
            let savings_pct = if actual_total_usd > 0.0 {
                (delta_usd / actual_total_usd) * 100.0
            } else {
                0.0
            };
            WhatIfEstimate {
                target_model: (*target).to_string(),
                estimated_usd: simulated,
                delta_usd,
                savings_pct,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_prefix_distinguishes_mini_variants() {
        let mini = lookup_pricing("gpt-4o-mini-2024-07-18");
        let full = lookup_pricing("gpt-4o-2024-11-20");
        assert_eq!(mini.model_pattern, "gpt-4o-mini");
        assert_eq!(full.model_pattern, "gpt-4o");
        assert!(mini.input_per_mtok < full.input_per_mtok);
    }

    #[test]
    fn calculates_anthropic_cache_savings_and_hit_ratio() {
        let usage = UsageMetrics {
            input_tokens: 1_000,
            output_tokens: 1_000,
            cache_read_tokens: 99_000,
            cache_write_tokens: 0,
        };
        let cost = calculate_cost_usd("claude-sonnet-4-20250514", &usage);
        // 1k input @ $3/M = 0.003; 1k output @ $15/M = 0.015; 99k cache_read @ $0.30/M = 0.0297
        assert!((cost.total_usd - 0.0477).abs() < 1e-6);
        // Savings: 99k * ($3.00 - $0.30) / 1M = 0.2673
        assert!((cost.cache_savings_usd - 0.2673).abs() < 1e-6);
        assert!((cost.cache_hit_ratio - 0.99).abs() < 1e-6);
    }

    #[test]
    fn what_if_computes_tier_savings() {
        let usage = UsageMetrics {
            input_tokens: 50_000,
            output_tokens: 10_000,
            cache_read_tokens: 150_000,
            cache_write_tokens: 0,
        };
        let actual = calculate_cost_usd("claude-opus-4", &usage).total_usd;
        let sim = simulate_what_if(actual, &usage, &["claude-sonnet-4", "claude-haiku-4"]);
        assert_eq!(sim.len(), 2);
        assert!(sim[0].delta_usd > 0.0);
        assert!(sim[1].savings_pct > sim[0].savings_pct);
    }

    #[test]
    fn boundary_matching_avoids_o3_false_positive() {
        let (pricing, is_fallback) = lookup_pricing_status("custom-demo3-model");
        assert!(is_fallback);
        assert_eq!(pricing.model_pattern, "default");

        let (o3, o3_fallback) = lookup_pricing_status("openai/o3-2025-04-16");
        assert!(!o3_fallback);
        assert_eq!(o3.model_pattern, "o3");
    }

    #[test]
    fn fallback_status_distinguishes_unknown_models() {
        let (_, known_fallback) = lookup_pricing_status("anthropic/claude-opus-4-20250514");
        assert!(!known_fallback);

        let (unknown, unknown_fallback) = lookup_pricing_status("my-local-llama-3");
        assert!(unknown_fallback);
        assert_eq!(unknown.model_pattern, "default");
    }

    #[test]
    fn newer_model_families_resolve_cleanly() {
        assert_eq!(
            lookup_pricing("claude-opus-4-5-20251101").input_per_mtok,
            5.0
        );
        assert_eq!(
            lookup_pricing("claude-opus-4-6").model_pattern,
            "claude-opus-4-6"
        );
        assert_eq!(lookup_pricing("claude-haiku-4-5").input_per_mtok, 1.0);
        assert_eq!(lookup_pricing("gpt-5-mini").model_pattern, "gpt-5-mini");
        assert_eq!(lookup_pricing("gpt-5").model_pattern, "gpt-5");
        assert_eq!(lookup_pricing("o3-mini").model_pattern, "o3-mini");
    }

    #[test]
    fn gemini_models_resolve_with_and_without_models_prefix() {
        let (pro, fallback) = lookup_pricing_status("models/gemini-2.5-pro-preview-05-06");
        assert!(!fallback);
        assert_eq!(pro.model_pattern, "gemini-2.5-pro");
        assert_eq!(pro.cache_read_per_mtok, 0.125);

        let flash_lite = lookup_pricing("google/gemini-2.5-flash-lite");
        assert_eq!(flash_lite.model_pattern, "gemini-2.5-flash-lite");
        assert_eq!(flash_lite.input_per_mtok, 0.10);

        let flash = lookup_pricing("gemini-2.5-flash");
        assert_eq!(flash.model_pattern, "gemini-2.5-flash");
    }

    #[test]
    fn openrouter_prefixed_and_deepseek_models_resolve_without_fallback() {
        let (sonnet, sonnet_fb) = lookup_pricing_status("anthropic/claude-sonnet-4:nitro");
        assert!(!sonnet_fb);
        assert_eq!(sonnet.model_pattern, "claude-sonnet-4");

        let (mini, mini_fb) = lookup_pricing_status("openai/gpt-4o-mini");
        assert!(!mini_fb);
        assert_eq!(mini.model_pattern, "gpt-4o-mini");

        let (ds, ds_fb) = lookup_pricing_status("deepseek/deepseek-chat");
        assert!(!ds_fb);
        assert_eq!(ds.model_pattern, "deepseek-chat");
    }
}
