use anyhow::{bail, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

use crate::advisor::{generate_recommendations, Recommendation};
use crate::pricing::{simulate_what_if, UsageMetrics, WhatIfEstimate};
use crate::store::{BudgetEventRecord, CacheMissRecord, SessionSummary, Store, TurnRecord};

const WHAT_IF_MODELS: [&str; 5] = [
    "claude-sonnet-4",
    "claude-haiku-4",
    "gpt-4.1",
    "gpt-4.1-mini",
    "gpt-4o-mini",
];

/// Aggregate cost and cache-efficiency metrics for an exported session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportTotals {
    pub total_turns: usize,
    pub total_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub estimated_miss_usd: f64,
    pub cache_read_ratio: f64,
    pub usage: UsageMetrics,
}

/// Complete portable JSON representation of a recorded CacheLens session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionExport {
    pub schema_version: u32,
    pub exported_at: String,
    pub session: SessionSummary,
    pub totals: ExportTotals,
    pub recommendations: Vec<Recommendation>,
    pub turns: Vec<TurnRecord>,
    pub misses: Vec<CacheMissRecord>,
    pub budget_events: Vec<BudgetEventRecord>,
    pub what_if: Vec<WhatIfEstimate>,
}

/// Builds a structured session export snapshot from the SQLite trace store.
pub fn build_session_export(store: &Store, session_id: &str) -> Result<SessionExport> {
    let Some(session) = store
        .list_sessions()?
        .into_iter()
        .find(|s| s.id == session_id)
    else {
        bail!("Session '{session_id}' not found.");
    };

    let turns = store.get_session_turns(session_id)?;
    let misses = store.get_session_misses(session_id)?;
    let budget_events = store.get_budget_events(session_id)?;

    let mut usage = UsageMetrics::default();
    let mut total_cost_usd = 0.0f64;
    let mut cache_saved_usd = 0.0f64;
    for t in &turns {
        usage.accumulate(t.usage);
        total_cost_usd += t.cost.total_usd;
        cache_saved_usd += t.cost.cache_savings_usd;
    }
    let estimated_miss_usd: f64 = misses.iter().map(|m| m.wasted_usd).sum();
    let total_prompt = usage.total_prompt_tokens();
    let cache_read_ratio = if total_prompt > 0 {
        usage.cache_read_tokens as f64 / total_prompt as f64
    } else {
        0.0
    };

    let mut what_if = simulate_what_if(total_cost_usd, &usage, &WHAT_IF_MODELS);
    what_if.sort_by(|a, b| a.estimated_usd.total_cmp(&b.estimated_usd));
    let recommendations = generate_recommendations(&turns, &misses);

    Ok(SessionExport {
        schema_version: 1,
        exported_at: Utc::now().to_rfc3339(),
        session,
        totals: ExportTotals {
            total_turns: turns.len(),
            total_cost_usd,
            cache_saved_usd,
            estimated_miss_usd,
            cache_read_ratio,
            usage,
        },
        recommendations,
        turns,
        misses,
        budget_events,
        what_if,
    })
}

/// Renders a session report as pretty-printed JSON.
pub fn export_session_json(store: &Store, session_id: &str) -> Result<String> {
    let export = build_session_export(store, session_id)?;
    Ok(serde_json::to_string_pretty(&export)?)
}

fn md_cell(raw: &str) -> String {
    raw.replace('|', "\\|").replace(['\r', '\n'], " ")
}

/// Renders a session report as GitHub-flavored Markdown.
pub fn export_session_markdown(store: &Store, session_id: &str) -> Result<String> {
    let export = build_session_export(store, session_id)?;
    let mut out = String::new();

    let _ = writeln!(out, "# CacheLens Session Report: `{}`\n", export.session.id);
    let _ = writeln!(out, "- **Exported:** {}", export.exported_at);
    let _ = writeln!(out, "- **Recorded:** {}\n", export.session.created_at);

    let _ = writeln!(out, "## Summary\n");
    let _ = writeln!(out, "| Metric | Value |");
    let _ = writeln!(out, "|---|---:|");
    let _ = writeln!(out, "| Provider | {} |", md_cell(&export.session.provider));
    let _ = writeln!(out, "| Turns | {} |", export.totals.total_turns);
    let _ = writeln!(
        out,
        "| Total Spend | ${:.4} |",
        export.totals.total_cost_usd
    );
    let _ = writeln!(
        out,
        "| Cache Read | {:.1}% |",
        export.totals.cache_read_ratio * 100.0
    );
    let _ = writeln!(
        out,
        "| Read Savings | ${:.4} |",
        export.totals.cache_saved_usd
    );
    let _ = writeln!(
        out,
        "| Est. Miss Cost | ${:.4} |\n",
        export.totals.estimated_miss_usd
    );

    let _ = writeln!(out, "## Turns\n");
    let _ = writeln!(
        out,
        "| Turn | Model | Cache Read | Cache Write | Uncached | Read % | Cost |"
    );
    let _ = writeln!(out, "|---:|---|---:|---:|---:|---:|---:|");
    for t in &export.turns {
        let _ = writeln!(
            out,
            "| #{} | {} | {} | {} | {} | {:.1}% | ${:.4} |",
            t.turn_index,
            md_cell(&t.model),
            t.usage.cache_read_tokens,
            t.usage.cache_write_tokens,
            t.usage.input_tokens,
            t.cost.cache_hit_ratio * 100.0,
            t.cost.total_usd
        );
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Prompt-Cache Miss Diffs\n");
    if export.misses.is_empty() {
        let _ = writeln!(out, "No prompt-prefix invalidations detected.\n");
    } else {
        for m in &export.misses {
            let _ = writeln!(
                out,
                "### Turn #{} — {} (wasted ~{} tok / ${:.4})\n",
                m.turn_index, m.cause_kind, m.wasted_tokens, m.wasted_usd
            );
            let _ = writeln!(out, "{}\n", m.summary);
            if !m.before_snippet.is_empty() || !m.after_snippet.is_empty() {
                let _ = writeln!(out, "```diff");
                if !m.before_snippet.is_empty() {
                    let _ = writeln!(out, "- {}", m.before_snippet);
                }
                if !m.after_snippet.is_empty() {
                    let _ = writeln!(out, "+ {}", m.after_snippet);
                }
                let _ = writeln!(out, "```\n");
            }
        }
    }

    if let Some(last) = export.turns.last() {
        let b = &last.bloat;
        let _ = writeln!(
            out,
            "## Latest Turn Prompt Composition (~{} est. tokens)\n",
            b.total_chars.div_ceil(4)
        );
        let _ = writeln!(
            out,
            "- Tools: ~{} tok · System: ~{} tok · History: ~{} tok · Tool Results: ~{} tok\n",
            b.tools_chars.div_ceil(4),
            b.system_chars.div_ceil(4),
            b.history_chars.div_ceil(4),
            b.tool_results_chars.div_ceil(4),
        );
        if !b.top_offenders.is_empty() {
            let _ = writeln!(out, "| # | Category | Segment | Est. Tokens | Share |");
            let _ = writeln!(out, "|---:|---|---|---:|---:|");
            for (i, off) in b.top_offenders.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {:.1}% |",
                    i + 1,
                    off.kind,
                    md_cell(&off.label),
                    off.est_tokens,
                    off.pct_of_prompt * 100.0
                );
            }
            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "## What-If Cost Simulation\n");
    let _ = writeln!(out, "| Target Model | Est. Cost | Difference | Savings % |");
    let _ = writeln!(out, "|---|---:|---:|---:|");
    for row in &export.what_if {
        let diff = if row.delta_usd >= 0.0 {
            format!("Save ${:.4}", row.delta_usd)
        } else {
            format!("+${:.4}", -row.delta_usd)
        };
        let _ = writeln!(
            out,
            "| {} | ${:.4} | {} | {:.1}% |",
            md_cell(&row.target_model),
            row.estimated_usd,
            diff,
            row.savings_pct
        );
    }

    if !export.recommendations.is_empty() {
        let _ = writeln!(out, "\n## Actionable Recommendations\n");
        for rec in &export.recommendations {
            if rec.estimated_savings_usd > 0.0 {
                let _ = writeln!(
                    out,
                    "- **{}** *(est. impact ≈${:.4})* — {}",
                    rec.title, rec.estimated_savings_usd, rec.detail
                );
            } else {
                let _ = writeln!(out, "- **{}** — {}", rec.title, rec.detail);
            }
        }
    }

    if !export.budget_events.is_empty() {
        let _ = writeln!(out, "\n## Budget Kill-Switch Events\n");
        for evt in &export.budget_events {
            let _ = writeln!(
                out,
                "- `{}` — {} (${:.4} / ${:.4})",
                evt.created_at, evt.reason, evt.current_usd, evt.limit_usd
            );
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::seed_demo_session;

    #[test]
    fn demo_export_json_and_markdown_capture_expected_metrics() {
        let store = Store::open_in_memory().unwrap();
        seed_demo_session(&store, "demo-export").unwrap();

        let json_str = export_session_json(&store, "demo-export").unwrap();
        let parsed: SessionExport = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.session.id, "demo-export");
        assert_eq!(parsed.totals.total_turns, 4);
        assert!((parsed.totals.total_cost_usd - 3.9915).abs() < 1e-4);
        assert!((parsed.totals.cache_saved_usd - 0.7087).abs() < 1e-4);
        assert!((parsed.totals.estimated_miss_usd - 0.4146).abs() < 1e-4);
        assert!((parsed.totals.cache_read_ratio * 100.0 - 19.5).abs() < 0.1);

        assert!(!parsed.recommendations.is_empty());
        assert_eq!(parsed.recommendations[0].id, "sort_tools");

        let md = export_session_markdown(&store, "demo-export").unwrap();
        assert!(md.contains("# CacheLens Session Report: `demo-export`"));
        assert!(md.contains("$3.9915"));
        assert!(md.contains("19.5%"));
        assert!(md.contains("$0.7087"));
        assert!(md.contains("$0.4146"));
        assert!(md.contains("30646"));
        assert!(md.contains("- mcp_github_search"));
        assert!(md.contains("+ mcp_postgres_query"));
        assert!(md.contains("Save $3.9540"));
        assert!(md.contains("## Actionable Recommendations"));
        assert!(md.contains("--sort-tools"));
    }

    #[test]
    fn export_missing_session_returns_clear_error() {
        let store = Store::open_in_memory().unwrap();
        let err = export_session_json(&store, "does-not-exist").unwrap_err();
        assert!(err.to_string().contains("not found"));
    }
}
