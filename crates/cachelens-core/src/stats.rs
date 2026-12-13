use serde::{Deserialize, Serialize};

use crate::store::SessionSummary;

/// Per-provider usage and savings rollup across all sessions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderStats {
    pub provider: String,
    pub sessions: usize,
    pub turns: u64,
    pub total_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub wasted_usd: f64,
    pub cache_read_ratio: f64,
}

/// Per-model usage and savings rollup across all sessions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelStats {
    pub model: String,
    pub turns: u64,
    pub total_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub cache_read_ratio: f64,
}

/// Aggregated cache-invalidation cause metrics across all sessions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MissCauseStats {
    pub cause_kind: String,
    pub occurrences: u64,
    pub wasted_tokens: u64,
    pub wasted_usd: f64,
}

/// Global analytics snapshot across the entire local SQLite store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GlobalStats {
    pub total_sessions: usize,
    pub total_turns: u64,
    pub total_cost_usd: f64,
    pub total_saved_usd: f64,
    pub total_wasted_usd: f64,
    pub overall_cache_read_ratio: f64,
    pub by_provider: Vec<ProviderStats>,
    pub by_model: Vec<ModelStats>,
    pub by_miss_cause: Vec<MissCauseStats>,
    pub top_sessions: Vec<SessionSummary>,
}
