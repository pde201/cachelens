use anyhow::Result;
use serde_json::json;
use uuid::Uuid;

use crate::cache_diff::{analyze_prefix_diff, CacheMissCause};
use crate::pricing::{calculate_cost_usd, UsageMetrics};
use crate::provider::{parse_request, Provider};
use crate::store::Store;

/// Seeds a realistic 4-turn Claude Code + MCP session into `store` demonstrating:
/// - Turn 1: Cold cache write
/// - Turn 2: Intact prefix cache hit
/// - Turn 3: Dynamic system-prompt timestamp cache bust + 26K-token tool_result bloat
/// - Turn 4: MCP tool-reordering cache bust
pub fn seed_demo_session(store: &Store, session_id: &str) -> Result<()> {
    let model = "claude-opus-4-20250514";

    let mcp_github_schema = "x".repeat(12_000);
    let mcp_postgres_schema = "y".repeat(6_000);
    let huge_grep_dump = "src/main.rs: match found\n".repeat(4_000);

    let tool_github = json!({
        "name": "mcp_github_search",
        "description": "Search repositories and PRs",
        "input_schema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": mcp_github_schema}
            }
        }
    });
    let tool_postgres = json!({
        "name": "mcp_postgres_query",
        "description": "Run read-only SQL",
        "input_schema": {
            "type": "object",
            "properties": {
                "sql": {"type": "string", "description": mcp_postgres_schema}
            }
        }
    });

    let turn_payloads = vec![
        (
            json!({
                "model": model,
                "system": "You are a senior Rust engineer. Current time: 2026-12-12T09:00:00Z. Repo: cachelens.",
                "tools": [tool_github.clone(), tool_postgres.clone()],
                "messages": [{"role": "user", "content": "Inspect workspace structure."}]
            }),
            UsageMetrics {
                input_tokens: 1_200,
                output_tokens: 420,
                cache_read_tokens: 0,
                cache_write_tokens: 48_000,
            },
        ),
        (
            json!({
                "model": model,
                "system": "You are a senior Rust engineer. Current time: 2026-12-12T09:00:00Z. Repo: cachelens.",
                "tools": [tool_github.clone(), tool_postgres.clone()],
                "messages": [
                    {"role": "user", "content": "Inspect workspace structure."},
                    {"role": "assistant", "content": "Checking Cargo.toml and crates."},
                    {"role": "user", "content": "Find all proxy routes."}
                ]
            }),
            UsageMetrics {
                input_tokens: 350,
                output_tokens: 380,
                cache_read_tokens: 48_000,
                cache_write_tokens: 0,
            },
        ),
        (
            json!({
                "model": model,
                "system": "You are a senior Rust engineer. Current time: 2026-12-12T09:03:45Z. Repo: cachelens.",
                "tools": [tool_github.clone(), tool_postgres.clone()],
                "messages": [
                    {"role": "user", "content": "Inspect workspace structure."},
                    {"role": "assistant", "content": "Checking Cargo.toml and crates."},
                    {"role": "user", "content": [{"type": "tool_result", "content": huge_grep_dump.clone()}]}
                ]
            }),
            UsageMetrics {
                input_tokens: 24_500,
                output_tokens: 600,
                cache_read_tokens: 4_500,
                cache_write_tokens: 44_000,
            },
        ),
        (
            json!({
                "model": model,
                "system": "You are a senior Rust engineer. Current time: 2026-12-12T09:03:45Z. Repo: cachelens.",
                "tools": [tool_postgres, tool_github],
                "messages": [
                    {"role": "user", "content": "Inspect workspace structure."},
                    {"role": "assistant", "content": "Checking Cargo.toml and crates."},
                    {"role": "user", "content": [{"type": "tool_result", "content": huge_grep_dump}]},
                    {"role": "assistant", "content": "Summarizing results."}
                ]
            }),
            UsageMetrics {
                input_tokens: 49_000,
                output_tokens: 510,
                cache_read_tokens: 0,
                cache_write_tokens: 49_000,
            },
        ),
    ];

    for (idx, (req_json, usage)) in turn_payloads.into_iter().enumerate() {
        let turn_idx = (idx + 1) as u32;
        let bytes = serde_json::to_vec(&req_json)?;
        let parsed = parse_request(Provider::Anthropic, &bytes)
            .expect("demo request JSON should always parse");
        let cost = calculate_cost_usd(model, &usage);

        if let Some((_, prev_segs)) = store.get_last_turn_segments(session_id)? {
            let diff =
                analyze_prefix_diff(&prev_segs, &parsed.segments, model, usage.cache_read_tokens);
            if !matches!(diff.cause, CacheMissCause::PrefixIntact) {
                store.record_cache_miss(session_id, turn_idx, &diff)?;
            }
        }

        store.record_turn(
            &Uuid::new_v4().to_string(),
            session_id,
            turn_idx,
            Provider::Anthropic,
            model,
            "/v1/messages",
            200,
            &usage,
            &cost,
            &parsed.bloat,
            &parsed.segments,
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_demo_records_four_turns_and_two_misses() {
        let store = Store::open_in_memory().unwrap();
        seed_demo_session(&store, "demo-test").unwrap();

        let turns = store.get_session_turns("demo-test").unwrap();
        assert_eq!(turns.len(), 4);

        let misses = store.get_session_misses("demo-test").unwrap();
        assert_eq!(misses.len(), 2);
        assert_eq!(misses[0].cause_kind, "system_block_changed");
        assert_eq!(misses[1].cause_kind, "tools_reordered");
    }
}
