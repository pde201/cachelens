use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cache_diff::SegmentKind;
use crate::store::{CacheMissRecord, TurnRecord};

/// Actionable optimization recommendation derived from a session's misses and prompt composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub estimated_savings_usd: f64,
    pub occurrences: usize,
}

/// Generates ranked, actionable cost and cache-efficiency fixes for a recorded session.
pub fn generate_recommendations(
    turns: &[TurnRecord],
    misses: &[CacheMissRecord],
) -> Vec<Recommendation> {
    let mut grouped: BTreeMap<&'static str, (usize, f64, u64)> = BTreeMap::new();
    for miss in misses {
        let bucket = match miss.cause_kind.as_str() {
            "tools_reordered" => "sort_tools",
            "system_block_changed" => "stabilize_system_prompt",
            "tool_schema_mutated" | "tool_count_changed" => "stabilize_tool_schemas",
            "model_switched" => "avoid_mid_session_model_switch",
            "cache_dropped" => "warm_cache_ttl",
            "history_mutated" => "preserve_message_prefix",
            _ => continue,
        };
        let entry = grouped.entry(bucket).or_insert((0, 0.0, 0));
        entry.0 += 1;
        entry.1 += miss.wasted_usd;
        entry.2 = entry.2.saturating_add(miss.wasted_tokens);
    }

    let mut recs = Vec::new();
    for (id, (occurrences, wasted_usd, wasted_tokens)) in grouped {
        let (title, detail) = match id {
            "sort_tools" => (
                "Enable --sort-tools to prevent MCP tool reordering".to_string(),
                format!(
                    "Tools were reordered {occurrences} time(s) (~{wasted_tokens} wasted tokens). Start CacheLens with `--sort-tools` to sort tool schemas deterministically before forwarding."
                ),
            ),
            "stabilize_system_prompt" => (
                "Remove dynamic text from system prompts".to_string(),
                format!(
                    "System blocks mutated {occurrences} time(s) (~{wasted_tokens} wasted tokens). Move timestamps or changing metadata to the end of user messages so the cached prefix stays static."
                ),
            ),
            "stabilize_tool_schemas" => (
                "Keep MCP tool definitions static across turns".to_string(),
                format!(
                    "Tool schemas or counts changed {occurrences} time(s) (~{wasted_tokens} wasted tokens). Register a fixed tool list upfront so mid-session schema edits don't bust the prefix."
                ),
            ),
            "avoid_mid_session_model_switch" => (
                "Compact or start fresh before switching models".to_string(),
                format!(
                    "Model changed mid-session {occurrences} time(s) (~{wasted_tokens} cold tokens). Run `/compact` or open a new session before switching models on large threads."
                ),
            ),
            "warm_cache_ttl" => (
                "Batch follow-up turns while prompt cache is warm".to_string(),
                format!(
                    "Cached prefix dropped {occurrences} time(s) (~{wasted_tokens} cold tokens from TTL expiry or prefix shift). Group follow-ups within the cache TTL window or reset after long idle gaps."
                ),
            ),
            "preserve_message_prefix" => (
                "Avoid editing earlier messages in-place".to_string(),
                format!(
                    "Historical messages changed {occurrences} time(s) (~{wasted_tokens} wasted tokens). Keep prior turns append-only so cached message prefixes remain reusable."
                ),
            ),
            _ => continue,
        };
        recs.push(Recommendation {
            id: id.to_string(),
            title,
            detail,
            estimated_savings_usd: wasted_usd,
            occurrences,
        });
    }

    if let Some(last) = turns.last() {
        let b = &last.bloat;
        if b.total_chars > 0 {
            let tool_result_pct = b.tool_results_chars as f64 / b.total_chars as f64 * 100.0;
            if tool_result_pct >= 45.0 {
                let est_tok = b.tool_results_chars.div_ceil(4);
                let top_seg = b
                    .top_offenders
                    .iter()
                    .find(|o| o.kind == SegmentKind::Message && o.label.contains("tool"))
                    .map(|o| format!(" Largest: `{}` (~{} tok).", o.label, o.est_tokens))
                    .unwrap_or_default();
                recs.push(Recommendation {
                    id: "reduce_tool_result_bloat".to_string(),
                    title: "Truncate oversized tool outputs".to_string(),
                    detail: format!(
                        "Tool results are {tool_result_pct:.1}% (~{est_tok} tokens) of the latest prompt.{top_seg} Cap verbose command logs or read narrower line ranges."
                    ),
                    estimated_savings_usd: 0.0,
                    occurrences: 1,
                });
            }

            let tools_pct = b.tools_chars as f64 / b.total_chars as f64 * 100.0;
            if tools_pct >= 20.0 {
                let est_tok = b.tools_chars.div_ceil(4);
                recs.push(Recommendation {
                    id: "prune_unused_tools".to_string(),
                    title: "Disable unused MCP servers / tool schemas".to_string(),
                    detail: format!(
                        "Tool schemas consume {tools_pct:.1}% (~{est_tok} tokens) of the latest prompt. Turning off unused MCP tools cuts per-turn context and cache-write spend."
                    ),
                    estimated_savings_usd: 0.0,
                    occurrences: 1,
                });
            }
        }
    }

    recs.sort_by(|a, b| {
        b.estimated_savings_usd
            .total_cmp(&a.estimated_savings_usd)
            .then_with(|| b.occurrences.cmp(&a.occurrences))
            .then_with(|| a.id.cmp(&b.id))
    });

    recs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::seed_demo_session;
    use crate::store::Store;

    #[test]
    fn demo_advisor_ranks_tool_reordering_system_change_and_bloat() {
        let store = Store::open_in_memory().unwrap();
        seed_demo_session(&store, "adv-demo").unwrap();
        let turns = store.get_session_turns("adv-demo").unwrap();
        let misses = store.get_session_misses("adv-demo").unwrap();

        let recs = generate_recommendations(&turns, &misses);
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0].id, "sort_tools");
        assert!((recs[0].estimated_savings_usd - 0.4137).abs() < 1e-4);
        assert_eq!(recs[1].id, "stabilize_system_prompt");
        assert!((recs[1].estimated_savings_usd - 0.0009).abs() < 1e-4);
        assert_eq!(recs[2].id, "reduce_tool_result_bloat");
        assert!(recs[2].detail.contains("84.9%"));
    }

    #[test]
    fn advisor_handles_antigravity_model_switch_and_cache_drop() {
        let misses = vec![
            CacheMissRecord {
                id: 1,
                session_id: "agy".into(),
                turn_index: 12,
                created_at: "2026-12-13T00:00:00Z".into(),
                cause_kind: "cache_dropped".into(),
                summary: "dropped".into(),
                before_snippet: String::new(),
                after_snippet: String::new(),
                wasted_tokens: 60_000,
                wasted_usd: 0.18,
            },
            CacheMissRecord {
                id: 2,
                session_id: "agy".into(),
                turn_index: 19,
                created_at: "2026-12-13T00:01:00Z".into(),
                cause_kind: "model_switched".into(),
                summary: "switched".into(),
                before_snippet: String::new(),
                after_snippet: String::new(),
                wasted_tokens: 150_000,
                wasted_usd: 0.45,
            },
        ];
        let recs = generate_recommendations(&[], &misses);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].id, "avoid_mid_session_model_switch");
        assert_eq!(recs[1].id, "warm_cache_ttl");
    }
}
