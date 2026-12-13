use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::bloat::{BloatBreakdown, BloatOffender};
use crate::cache_diff::SegmentKind;
use crate::pricing::{calculate_cost_usd, lookup_pricing, UsageMetrics};
use crate::provider::Provider;
use crate::store::Store;

/// Summary returned after syncing an Antigravity `brain` directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AntigravityImportSummary {
    pub sessions_scanned: usize,
    pub sessions_imported: usize,
    pub turns_added: usize,
    pub misses_detected: usize,
}

#[derive(Debug, Deserialize)]
struct TranscriptEntry {
    #[serde(default)]
    step_index: u64,
    #[serde(rename = "type", default)]
    entry_type: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<Value>,
}

/// Resolves the local Antigravity `brain` directory from env override or standard `$HOME` locations.
pub fn default_antigravity_brain_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("CACHELENS_ANTIGRAVITY_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    for rel in [".gemini/antigravity-cli/brain", ".gemini/antigravity/brain"] {
        let candidate = home.join(rel);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn conversation_id_from_path(transcript_path: &Path) -> String {
    let mut cur = transcript_path.parent();
    while let Some(dir) = cur {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            if name != "logs" && name != ".system_generated" {
                return name.to_string();
            }
        }
        cur = dir.parent();
    }
    "unknown".to_string()
}

fn build_bloat_from_pending(
    system_chars: usize,
    tools_chars: usize,
    history_chars: usize,
    tool_results_chars: usize,
    mut items: Vec<(SegmentKind, String, usize)>,
) -> BloatBreakdown {
    let total_chars = system_chars + tools_chars + history_chars + tool_results_chars;
    items.sort_by_key(|(_, _, len)| std::cmp::Reverse(*len));
    let top_offenders = items
        .into_iter()
        .take(5)
        .filter(|(_, _, len)| *len > 0)
        .map(|(kind, label, len)| BloatOffender {
            kind,
            label,
            est_tokens: len.div_ceil(4),
            pct_of_prompt: if total_chars > 0 {
                (len as f64 / total_chars as f64) * 100.0
            } else {
                0.0
            },
        })
        .collect();

    BloatBreakdown {
        system_chars,
        tools_chars,
        history_chars,
        tool_results_chars,
        total_chars,
        top_offenders,
    }
}

struct ParsedTelemetryTurn {
    turn_id: String,
    turn_index: u32,
    created_at: String,
    model: String,
    usage: UsageMetrics,
    bloat: BloatBreakdown,
}

/// Imports a single Antigravity `transcript.jsonl` into `store` idempotently.
/// Returns `(turns_added, misses_detected)`.
pub fn import_antigravity_transcript(
    store: &Store,
    transcript_path: &Path,
    session_id_override: Option<&str>,
    redact_prompts: bool,
) -> Result<(usize, usize)> {
    let raw = std::fs::read_to_string(transcript_path)?;
    let conv_id = conversation_id_from_path(transcript_path);
    let short_conv = &conv_id[..conv_id.len().min(8)];
    let session_id = session_id_override
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("agy-{short_conv}"));

    let mut session_created_at: Option<String> = None;
    let mut parsed_turns = Vec::new();
    let mut next_turn_idx: u32 = 1;

    let mut sys_chars = 0usize;
    let mut hist_chars = 0usize;
    let mut tool_res_chars = 0usize;
    let mut pending_items: Vec<(SegmentKind, String, usize)> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<TranscriptEntry>(trimmed) else {
            // Live transcripts may occasionally have an incomplete trailing line while flushing.
            continue;
        };

        if session_created_at.is_none() && !entry.created_at.is_empty() {
            session_created_at = Some(entry.created_at.clone());
        }

        let content_len = entry
            .content
            .as_ref()
            .map(|c| c.chars().count())
            .unwrap_or(0);

        match entry.entry_type.as_str() {
            "USER_INPUT" => {
                hist_chars += content_len;
                if content_len > 0 {
                    pending_items.push((
                        SegmentKind::Message,
                        format!("user_input[{}]", entry.step_index),
                        content_len,
                    ));
                }
            }
            "SYSTEM_MESSAGE" => {
                sys_chars += content_len;
                if content_len > 0 {
                    pending_items.push((
                        SegmentKind::System,
                        format!("system[{}]", entry.step_index),
                        content_len,
                    ));
                }
            }
            "PLANNER_RESPONSE" => {
                let has_telemetry = entry.input_tokens.is_some()
                    || entry.cache_read_tokens.is_some()
                    || entry.output_tokens.is_some();
                if !has_telemetry {
                    continue;
                }

                let mut tools_chars = 0usize;
                for call in &entry.tool_calls {
                    let call_json = serde_json::to_string(call).unwrap_or_default();
                    let call_len = call_json.chars().count();
                    tools_chars += call_len;
                    let name = call
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    pending_items.push((SegmentKind::Tool, format!("tool:{name}"), call_len));
                }

                let bloat = build_bloat_from_pending(
                    sys_chars,
                    tools_chars,
                    hist_chars,
                    tool_res_chars,
                    std::mem::take(&mut pending_items),
                );
                sys_chars = 0;
                hist_chars = 0;
                tool_res_chars = 0;

                let model = entry
                    .model
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| "antigravity-unknown".to_string());
                let usage = UsageMetrics {
                    input_tokens: entry.input_tokens.unwrap_or(0),
                    output_tokens: entry.output_tokens.unwrap_or(0),
                    cache_read_tokens: entry.cache_read_tokens.unwrap_or(0),
                    cache_write_tokens: 0,
                };
                let created_at = if entry.created_at.is_empty() {
                    session_created_at
                        .clone()
                        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
                } else {
                    entry.created_at
                };

                parsed_turns.push(ParsedTelemetryTurn {
                    turn_id: format!("agy-{conv_id}-{}", entry.step_index),
                    turn_index: next_turn_idx,
                    created_at,
                    model,
                    usage,
                    bloat,
                });
                next_turn_idx += 1;
            }
            _ => {
                if content_len > 0 {
                    tool_res_chars += content_len;
                    let kind_label = entry.entry_type.to_ascii_lowercase();
                    pending_items.push((
                        SegmentKind::Message,
                        format!("tool_output:{kind_label}[{}]", entry.step_index),
                        content_len,
                    ));
                }
            }
        }
    }

    if parsed_turns.is_empty() {
        return Ok((0, 0));
    }

    let sess_ts = session_created_at.unwrap_or_else(|| parsed_turns[0].created_at.clone());
    let existing = store.existing_turn_ids(&session_id)?;
    let mut turns_added = 0usize;
    let mut misses_detected = 0usize;

    for (idx, turn) in parsed_turns.iter().enumerate() {
        if existing.contains(&turn.turn_id) {
            continue;
        }
        let cost = calculate_cost_usd(&turn.model, &turn.usage);
        let inserted = store.record_imported_turn(
            &turn.turn_id,
            &session_id,
            &sess_ts,
            turn.turn_index,
            &turn.created_at,
            Provider::Antigravity,
            &turn.model,
            "/antigravity/transcript",
            &turn.usage,
            &cost,
            &turn.bloat,
        )?;
        if !inserted {
            continue;
        }
        turns_added += 1;

        if idx > 0 {
            let prev = &parsed_turns[idx - 1];
            let prev_read = prev.usage.cache_read_tokens;
            let curr_read = turn.usage.cache_read_tokens;
            let pricing = lookup_pricing(&turn.model);
            let spread = (pricing.input_per_mtok - pricing.cache_read_per_mtok).max(0.0);

            if prev.model != turn.model && prev_read > 0 && curr_read.saturating_mul(2) < prev_read
            {
                let wasted_tokens = prev_read.saturating_sub(curr_read);
                let wasted_usd = (wasted_tokens as f64 / 1_000_000.0) * spread;
                let summary = format!(
                    "Model switched ({} -> {}); prompt cache cold",
                    prev.model, turn.model
                );
                store.record_raw_cache_miss(
                    &session_id,
                    turn.turn_index,
                    &turn.created_at,
                    "model_switched",
                    &summary,
                    &prev.model,
                    &turn.model,
                    wasted_tokens,
                    wasted_usd,
                    redact_prompts,
                )?;
                misses_detected += 1;
            } else if prev.model == turn.model
                && prev_read >= 2_000
                && curr_read.saturating_mul(2) < prev_read
                && turn.usage.input_tokens > prev.usage.input_tokens
            {
                let wasted_tokens = prev_read.saturating_sub(curr_read);
                let wasted_usd = (wasted_tokens as f64 / 1_000_000.0) * spread;
                let summary = format!(
                    "Prompt cache read dropped ({prev_read} -> {curr_read} tokens; prefix changed or TTL expired)"
                );
                let before = format!("cache_read: {prev_read} tokens");
                let after = format!(
                    "cache_read: {curr_read} tokens, uncached: {}",
                    turn.usage.input_tokens
                );
                store.record_raw_cache_miss(
                    &session_id,
                    turn.turn_index,
                    &turn.created_at,
                    "cache_dropped",
                    &summary,
                    &before,
                    &after,
                    wasted_tokens,
                    wasted_usd,
                    redact_prompts,
                )?;
                misses_detected += 1;
            }
        }
    }

    Ok((turns_added, misses_detected))
}

/// Scans `brain_dir` for the newest `limit` Antigravity transcripts and imports new turns.
pub fn sync_antigravity_dir(
    store: &Store,
    brain_dir: &Path,
    limit: usize,
    redact_prompts: bool,
) -> Result<AntigravityImportSummary> {
    let mut transcripts: Vec<(SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(brain_dir) {
        for entry in entries.flatten() {
            let candidate = entry
                .path()
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            if candidate.is_file() {
                let mtime = candidate
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                transcripts.push((mtime, candidate));
            }
        }
    }

    transcripts.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    let mut summary = AntigravityImportSummary {
        sessions_scanned: transcripts.len().min(limit),
        ..Default::default()
    };

    for (_, path) in transcripts.into_iter().take(limit) {
        let (added, misses) = import_antigravity_transcript(store, &path, None, redact_prompts)?;
        if added > 0 {
            summary.sessions_imported += 1;
            summary.turns_added += added;
            summary.misses_detected += misses;
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_transcript(dir: &Path, conv_id: &str, lines: &[&str]) -> PathBuf {
        let log_dir = dir.join(conv_id).join(".system_generated").join("logs");
        std::fs::create_dir_all(&log_dir).unwrap();
        let path = log_dir.join("transcript.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        path
    }

    #[test]
    fn imports_transcript_turns_detects_model_switch_and_cache_drop() {
        let tmp = TempDir::new().unwrap();
        let path = write_transcript(
            tmp.path(),
            "conv-12345678",
            &[
                r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-12T08:00:00Z","content":"Inspect workspace"}"#,
                r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:00:02Z","model":"gemini-4-neon-high","input_tokens":12000,"cache_read_tokens":0,"output_tokens":200,"tool_calls":[{"name":"run_command","args":{"cmd":"ls"}}]}"#,
                r#"{"step_index":2,"type":"GENERIC","created_at":"2026-12-12T08:00:03Z","content":"Cargo.toml src/ tests/"}"#,
                r#"{"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:00:05Z","model":"gemini-4-neon-high","input_tokens":500,"cache_read_tokens":12000,"output_tokens":150,"tool_calls":[]}"#,
                r#"{"step_index":4,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:01:00Z","model":"gemini-4-neon-high","input_tokens":11000,"cache_read_tokens":1500,"output_tokens":180,"tool_calls":[]}"#,
                r#"{"step_index":5,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:01:20Z","model":"gemini-4-hydrogen-high","input_tokens":13000,"cache_read_tokens":0,"output_tokens":220,"tool_calls":[]}"#,
            ],
        );

        let store = Store::open_in_memory().unwrap();
        let (added, misses_count) =
            import_antigravity_transcript(&store, &path, None, false).unwrap();
        assert_eq!(added, 4);
        assert_eq!(misses_count, 2);

        let turns = store.get_session_turns("agy-conv-123").unwrap();
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[0].provider, "antigravity");
        assert_eq!(turns[1].usage.cache_read_tokens, 12_000);

        let misses = store.get_session_misses("agy-conv-123").unwrap();
        assert_eq!(misses.len(), 2);
        assert_eq!(misses[0].cause_kind, "cache_dropped");
        assert_eq!(misses[0].turn_index, 3);
        assert_eq!(misses[1].cause_kind, "model_switched");
        assert_eq!(misses[1].turn_index, 4);
    }

    #[test]
    fn reimport_is_idempotent_and_appends_new_turns_incrementally() {
        let tmp = TempDir::new().unwrap();
        let line0 = r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-12T08:00:00Z","content":"hi"}"#;
        let line1 = r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:00:02Z","model":"gemini-4-neon-high","input_tokens":1000,"cache_read_tokens":0,"output_tokens":50,"tool_calls":[]}"#;
        let path = write_transcript(tmp.path(), "conv-idem", &[line0, line1]);

        let store = Store::open_in_memory().unwrap();
        let summary1 = sync_antigravity_dir(&store, tmp.path(), 10, false).unwrap();
        assert_eq!(summary1.turns_added, 1);

        let summary2 = sync_antigravity_dir(&store, tmp.path(), 10, false).unwrap();
        assert_eq!(summary2.turns_added, 0);

        let line2 = r#"{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-12-12T08:00:08Z","model":"gemini-4-neon-high","input_tokens":200,"cache_read_tokens":1000,"output_tokens":40,"tool_calls":[]}"#;
        std::fs::write(&path, format!("{line0}\n{line1}\n{line2}\n")).unwrap();

        let summary3 = sync_antigravity_dir(&store, tmp.path(), 10, false).unwrap();
        assert_eq!(summary3.turns_added, 1);
        assert_eq!(store.get_session_turns("agy-conv-ide").unwrap().len(), 2);
    }

    #[test]
    fn skips_legacy_transcript_entries_without_token_telemetry() {
        let tmp = TempDir::new().unwrap();
        let path = write_transcript(
            tmp.path(),
            "conv-legacy",
            &[
                r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-06-18T10:00:00Z","content":"old"}"#,
                r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-06-18T10:00:05Z","content":"no token fields"}"#,
            ],
        );

        let store = Store::open_in_memory().unwrap();
        let (added, misses) = import_antigravity_transcript(&store, &path, None, false).unwrap();
        assert_eq!(added, 0);
        assert_eq!(misses, 0);
        assert!(store.list_sessions().unwrap().is_empty());
    }
}
