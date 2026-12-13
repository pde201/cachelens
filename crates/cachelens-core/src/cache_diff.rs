use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::pricing::lookup_pricing;

/// Role of a segment inside the provider's prompt-cache prefix hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Tool,
    System,
    Message,
}

impl std::fmt::Display for SegmentKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SegmentKind::Tool => write!(f, "tool"),
            SegmentKind::System => write!(f, "system"),
            SegmentKind::Message => write!(f, "message"),
        }
    }
}

/// Deterministic representation of one segment in a prompt prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefixSegment {
    pub index: usize,
    pub kind: SegmentKind,
    pub label: String,
    pub sha256: String,
    pub char_len: usize,
    pub preview: String,
    pub canonical_text: String,
    #[serde(default)]
    pub is_tool_result: bool,
}

impl PrefixSegment {
    pub fn new(
        index: usize,
        kind: SegmentKind,
        label: String,
        canonical_text: String,
        is_tool_result: bool,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(canonical_text.as_bytes());
        let sha256 = hex::encode(hasher.finalize());
        let char_len = canonical_text.chars().count();
        let preview = truncate_chars(&canonical_text, 80);

        Self {
            index,
            kind,
            label,
            sha256,
            char_len,
            preview,
            canonical_text,
            is_tool_result,
        }
    }
}

/// Root-cause classification of a prompt-cache prefix mismatch between turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CacheMissCause {
    PrefixIntact,
    ToolsReordered {
        first_index: usize,
        expected_tool: String,
        actual_tool: String,
    },
    ToolSchemaMutated {
        index: usize,
        tool_name: String,
        diff_offset: usize,
        before_snippet: String,
        after_snippet: String,
    },
    ToolCountChanged {
        prev_count: usize,
        curr_count: usize,
    },
    SystemBlockChanged {
        index: usize,
        diff_offset: usize,
        before_snippet: String,
        after_snippet: String,
    },
    HistoryMutated {
        index: usize,
        role: String,
        diff_offset: usize,
        before_snippet: String,
        after_snippet: String,
    },
}

impl CacheMissCause {
    pub fn kind_name(&self) -> &'static str {
        match self {
            CacheMissCause::PrefixIntact => "prefix_intact",
            CacheMissCause::ToolsReordered { .. } => "tools_reordered",
            CacheMissCause::ToolSchemaMutated { .. } => "tool_schema_mutated",
            CacheMissCause::ToolCountChanged { .. } => "tool_count_changed",
            CacheMissCause::SystemBlockChanged { .. } => "system_block_changed",
            CacheMissCause::HistoryMutated { .. } => "history_mutated",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            CacheMissCause::PrefixIntact => "Prompt prefix intact (cache preserved)".to_string(),
            CacheMissCause::ToolsReordered {
                first_index,
                expected_tool,
                actual_tool,
            } => format!(
                "Tool array reordered at index {first_index}: expected '{expected_tool}', got '{actual_tool}'"
            ),
            CacheMissCause::ToolSchemaMutated {
                index,
                tool_name,
                diff_offset,
                ..
            } => format!(
                "Tool schema '{tool_name}' (index {index}) changed at char offset {diff_offset}"
            ),
            CacheMissCause::ToolCountChanged {
                prev_count,
                curr_count,
            } => format!("Tool list length changed mid-session ({prev_count} -> {curr_count} tools)"),
            CacheMissCause::SystemBlockChanged {
                index,
                diff_offset,
                ..
            } => format!(
                "System prompt block #{index} mutated at char offset {diff_offset}"
            ),
            CacheMissCause::HistoryMutated {
                index,
                role,
                diff_offset,
                ..
            } => format!(
                "Prior history segment #{index} ({role}) mutated at char offset {diff_offset}"
            ),
        }
    }

    pub fn snippets(&self) -> (String, String) {
        match self {
            CacheMissCause::ToolSchemaMutated {
                before_snippet,
                after_snippet,
                ..
            }
            | CacheMissCause::SystemBlockChanged {
                before_snippet,
                after_snippet,
                ..
            }
            | CacheMissCause::HistoryMutated {
                before_snippet,
                after_snippet,
                ..
            } => (before_snippet.clone(), after_snippet.clone()),
            CacheMissCause::ToolsReordered {
                expected_tool,
                actual_tool,
                ..
            } => (expected_tool.clone(), actual_tool.clone()),
            CacheMissCause::ToolCountChanged {
                prev_count,
                curr_count,
            } => (format!("{prev_count} tools"), format!("{curr_count} tools")),
            CacheMissCause::PrefixIntact => (String::new(), String::new()),
        }
    }
}

/// Complete prefix-diff report comparing turn N-1 to turn N.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheDiffReport {
    pub cause: CacheMissCause,
    pub unchanged_prefix_chars: usize,
    pub invalidated_prefix_chars: usize,
    pub estimated_wasted_tokens: u64,
    pub estimated_wasted_usd: f64,
}

/// Serializes JSON deterministically by sorting object keys recursively while
/// preserving array order (critical for catching tool-list reordering).
pub fn canonicalize_json(value: &serde_json::Value) -> String {
    let normalized = sort_json_keys(value);
    serde_json::to_string(&normalized).unwrap_or_default()
}

fn sort_json_keys(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), sort_json_keys(v));
            }
            let out: serde_json::Map<String, serde_json::Value> = sorted.into_iter().collect();
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(sort_json_keys).collect())
        }
        other => other.clone(),
    }
}

/// Compares previous turn segments against the current turn to identify the
/// earliest prefix divergence and quantify wasted dollars.
pub fn analyze_prefix_diff(
    prev: &[PrefixSegment],
    curr: &[PrefixSegment],
    model: &str,
    actual_cache_read_tokens: u64,
) -> CacheDiffReport {
    if prev.is_empty() {
        return CacheDiffReport {
            cause: CacheMissCause::PrefixIntact,
            unchanged_prefix_chars: 0,
            invalidated_prefix_chars: 0,
            estimated_wasted_tokens: 0,
            estimated_wasted_usd: 0.0,
        };
    }

    let prev_tool_count = prev.iter().filter(|s| s.kind == SegmentKind::Tool).count();
    let curr_tool_count = curr.iter().filter(|s| s.kind == SegmentKind::Tool).count();

    let min_len = prev.len().min(curr.len());
    let mut unchanged_prefix_chars = 0usize;
    let mut first_mismatch: Option<usize> = None;

    for idx in 0..min_len {
        if prev[idx].sha256 == curr[idx].sha256 && prev[idx].kind == curr[idx].kind {
            unchanged_prefix_chars += prev[idx].char_len;
        } else {
            first_mismatch = Some(idx);
            break;
        }
    }

    // If all overlapping segments matched, check if history was truncated.
    let mismatch_idx = match first_mismatch {
        Some(idx) => idx,
        None => {
            if curr.len() < prev.len() {
                let invalidated: usize = prev[min_len..].iter().map(|s| s.char_len).sum();
                let est_tokens = estimate_wasted_tokens(invalidated);
                return CacheDiffReport {
                    cause: CacheMissCause::HistoryMutated {
                        index: min_len,
                        role: prev[min_len].label.clone(),
                        diff_offset: 0,
                        before_snippet: truncate_chars(&prev[min_len].canonical_text, 60),
                        after_snippet: "<truncated>".to_string(),
                    },
                    unchanged_prefix_chars,
                    invalidated_prefix_chars: invalidated,
                    estimated_wasted_tokens: est_tokens,
                    estimated_wasted_usd: compute_wasted_usd(model, est_tokens),
                };
            }
            return CacheDiffReport {
                cause: CacheMissCause::PrefixIntact,
                unchanged_prefix_chars,
                invalidated_prefix_chars: 0,
                estimated_wasted_tokens: 0,
                estimated_wasted_usd: 0.0,
            };
        }
    };

    let p_seg = &prev[mismatch_idx];
    let c_seg = &curr[mismatch_idx];

    let cause = if p_seg.kind == SegmentKind::Tool && c_seg.kind == SegmentKind::Tool {
        if p_seg.label != c_seg.label {
            let curr_tool_labels: HashSet<&str> = curr
                .iter()
                .filter(|s| s.kind == SegmentKind::Tool)
                .map(|s| s.label.as_str())
                .collect();
            if curr_tool_labels.contains(p_seg.label.as_str()) {
                CacheMissCause::ToolsReordered {
                    first_index: mismatch_idx,
                    expected_tool: strip_tool_prefix(&p_seg.label),
                    actual_tool: strip_tool_prefix(&c_seg.label),
                }
            } else if prev_tool_count != curr_tool_count {
                CacheMissCause::ToolCountChanged {
                    prev_count: prev_tool_count,
                    curr_count: curr_tool_count,
                }
            } else {
                let (diff_offset, before_snippet, after_snippet) =
                    find_char_diff(&p_seg.canonical_text, &c_seg.canonical_text);
                CacheMissCause::ToolSchemaMutated {
                    index: mismatch_idx,
                    tool_name: strip_tool_prefix(&p_seg.label),
                    diff_offset,
                    before_snippet,
                    after_snippet,
                }
            }
        } else {
            let (diff_offset, before_snippet, after_snippet) =
                find_char_diff(&p_seg.canonical_text, &c_seg.canonical_text);
            CacheMissCause::ToolSchemaMutated {
                index: mismatch_idx,
                tool_name: strip_tool_prefix(&p_seg.label),
                diff_offset,
                before_snippet,
                after_snippet,
            }
        }
    } else if (p_seg.kind == SegmentKind::Tool || c_seg.kind == SegmentKind::Tool)
        && prev_tool_count != curr_tool_count
    {
        CacheMissCause::ToolCountChanged {
            prev_count: prev_tool_count,
            curr_count: curr_tool_count,
        }
    } else if p_seg.kind == SegmentKind::System {
        let (diff_offset, before_snippet, after_snippet) =
            find_char_diff(&p_seg.canonical_text, &c_seg.canonical_text);
        CacheMissCause::SystemBlockChanged {
            index: mismatch_idx,
            diff_offset,
            before_snippet,
            after_snippet,
        }
    } else {
        let (diff_offset, before_snippet, after_snippet) =
            find_char_diff(&p_seg.canonical_text, &c_seg.canonical_text);
        CacheMissCause::HistoryMutated {
            index: mismatch_idx,
            role: p_seg.label.clone(),
            diff_offset,
            before_snippet,
            after_snippet,
        }
    };

    let _ = actual_cache_read_tokens;
    let invalidated_prefix_chars: usize = prev[mismatch_idx..].iter().map(|s| s.char_len).sum();
    let estimated_wasted_tokens = estimate_wasted_tokens(invalidated_prefix_chars);
    let estimated_wasted_usd = compute_wasted_usd(model, estimated_wasted_tokens);

    CacheDiffReport {
        cause,
        unchanged_prefix_chars,
        invalidated_prefix_chars,
        estimated_wasted_tokens,
        estimated_wasted_usd,
    }
}

fn estimate_wasted_tokens(invalidated_chars: usize) -> u64 {
    invalidated_chars.div_ceil(4) as u64
}

/// Scrubs common API keys and bearer tokens from text snippets before persistence.
pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    for prefix in [
        "sk-ant-", "sk-proj-", "sk-", "ghp_", "gho_", "AKIA", "Bearer ",
    ] {
        out = mask_prefixed_tokens(&out, prefix);
    }
    out
}

fn mask_prefixed_tokens(input: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after_prefix = &rest[pos + prefix.len()..];
        let token_len = after_prefix
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
            .unwrap_or(after_prefix.len());
        if token_len >= 8 {
            out.push_str(prefix);
            out.push_str("[REDACTED]");
            rest = &after_prefix[token_len..];
        } else {
            out.push_str(prefix);
            rest = after_prefix;
        }
    }
    out.push_str(rest);
    out
}

/// Strips raw prompt text and previews while retaining structural metadata and hashes.
pub fn redact_segments(segments: &[PrefixSegment]) -> Vec<PrefixSegment> {
    segments
        .iter()
        .map(|s| PrefixSegment {
            index: s.index,
            kind: s.kind,
            label: s.label.clone(),
            sha256: s.sha256.clone(),
            char_len: s.char_len,
            preview: String::new(),
            canonical_text: String::new(),
            is_tool_result: s.is_tool_result,
        })
        .collect()
}

fn compute_wasted_usd(model: &str, wasted_tokens: u64) -> f64 {
    let pricing = lookup_pricing(model);
    let spread = (pricing.input_per_mtok - pricing.cache_read_per_mtok).max(0.0);
    (wasted_tokens as f64 / 1_000_000.0) * spread
}

fn strip_tool_prefix(label: &str) -> String {
    label.strip_prefix("tool:").unwrap_or(label).to_string()
}

/// Finds the first differing character index and returns readable ~60-char context snippets.
pub fn find_char_diff(before: &str, after: &str) -> (usize, String, String) {
    let b_chars: Vec<char> = before.chars().collect();
    let a_chars: Vec<char> = after.chars().collect();
    let common = b_chars
        .iter()
        .zip(a_chars.iter())
        .take_while(|(x, y)| x == y)
        .count();

    let start = common.saturating_sub(15);
    let b_end = (start + 60).min(b_chars.len());
    let a_end = (start + 60).min(a_chars.len());

    let b_slice: String = b_chars[start..b_end].iter().collect();
    let a_slice: String = a_chars[start..a_end].iter().collect();

    let prefix_dots = if start > 0 { "..." } else { "" };
    let b_suffix = if b_end < b_chars.len() { "..." } else { "" };
    let a_suffix = if a_end < a_chars.len() { "..." } else { "" };

    (
        common,
        format!("{prefix_dots}{b_slice}{b_suffix}"),
        format!("{prefix_dots}{a_slice}{a_suffix}"),
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let head: String = text.chars().take(max_chars).collect();
        format!("{head}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonicalize_json_ignores_object_key_order() {
        let a = json!({"name": "search", "schema": {"b": 2, "a": 1}});
        let b = json!({"schema": {"a": 1, "b": 2}, "name": "search"});
        assert_eq!(canonicalize_json(&a), canonicalize_json(&b));
    }

    #[test]
    fn detects_system_timestamp_mutation() {
        let prev = vec![
            PrefixSegment::new(
                0,
                SegmentKind::Tool,
                "tool:read_file".into(),
                "read".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::System,
                "system[0]".into(),
                "You are Claude. Current time: 2026-12-12T01:00:00Z. Rules follow.".into(),
                false,
            ),
            PrefixSegment::new(
                2,
                SegmentKind::Message,
                "msg[0]:user".into(),
                "hi".into(),
                false,
            ),
        ];

        let curr = vec![
            PrefixSegment::new(
                0,
                SegmentKind::Tool,
                "tool:read_file".into(),
                "read".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::System,
                "system[0]".into(),
                "You are Claude. Current time: 2026-12-12T01:02:00Z. Rules follow.".into(),
                false,
            ),
            PrefixSegment::new(
                2,
                SegmentKind::Message,
                "msg[0]:user".into(),
                "hi".into(),
                false,
            ),
            PrefixSegment::new(
                3,
                SegmentKind::Message,
                "msg[1]:assistant".into(),
                "hello".into(),
                false,
            ),
        ];

        let report = analyze_prefix_diff(&prev, &curr, "claude-sonnet-4", 0);
        match report.cause {
            CacheMissCause::SystemBlockChanged {
                index,
                diff_offset,
                before_snippet,
                after_snippet,
            } => {
                assert_eq!(index, 1);
                assert!(diff_offset > 20);
                assert!(before_snippet.contains("01:00:00Z"));
                assert!(after_snippet.contains("01:02:00Z"));
            }
            other => panic!("unexpected cause: {other:?}"),
        }
        assert!(report.invalidated_prefix_chars > 50);
        assert!(report.estimated_wasted_usd > 0.0);
    }

    #[test]
    fn detects_mcp_tool_reordering() {
        let prev = vec![
            PrefixSegment::new(
                0,
                SegmentKind::Tool,
                "tool:mcp_a".into(),
                "schema_a".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::Tool,
                "tool:mcp_b".into(),
                "schema_b".into(),
                false,
            ),
            PrefixSegment::new(
                2,
                SegmentKind::System,
                "system[0]".into(),
                "sys".into(),
                false,
            ),
        ];
        let curr = vec![
            PrefixSegment::new(
                0,
                SegmentKind::Tool,
                "tool:mcp_b".into(),
                "schema_b".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::Tool,
                "tool:mcp_a".into(),
                "schema_a".into(),
                false,
            ),
            PrefixSegment::new(
                2,
                SegmentKind::System,
                "system[0]".into(),
                "sys".into(),
                false,
            ),
        ];

        let report = analyze_prefix_diff(&prev, &curr, "claude-opus-4", 0);
        assert_eq!(
            report.cause,
            CacheMissCause::ToolsReordered {
                first_index: 0,
                expected_tool: "mcp_a".into(),
                actual_tool: "mcp_b".into(),
            }
        );
    }

    #[test]
    fn intact_prefix_with_appended_turns_reports_no_miss() {
        let prev = vec![
            PrefixSegment::new(
                0,
                SegmentKind::System,
                "system[0]".into(),
                "sys".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::Message,
                "msg[0]:user".into(),
                "one".into(),
                false,
            ),
        ];
        let curr = vec![
            PrefixSegment::new(
                0,
                SegmentKind::System,
                "system[0]".into(),
                "sys".into(),
                false,
            ),
            PrefixSegment::new(
                1,
                SegmentKind::Message,
                "msg[0]:user".into(),
                "one".into(),
                false,
            ),
            PrefixSegment::new(
                2,
                SegmentKind::Message,
                "msg[1]:assistant".into(),
                "two".into(),
                false,
            ),
        ];

        let report = analyze_prefix_diff(&prev, &curr, "claude-sonnet-4", 5000);
        assert_eq!(report.cause, CacheMissCause::PrefixIntact);
        assert_eq!(report.estimated_wasted_tokens, 0);
        assert_eq!(report.estimated_wasted_usd, 0.0);
    }

    #[test]
    fn redact_secrets_scrubs_tokens_without_altering_normal_text() {
        let input = "Date: 2026-12-12T09:00:00Z path=/src/main.rs key=sk-ant-api03-secret12345 auth=\"Bearer eyJhbGciOiJIUzI1NiJ9.payload\"";
        let scrubbed = redact_secrets(input);
        assert!(scrubbed.contains("2026-12-12T09:00:00Z"));
        assert!(scrubbed.contains("path=/src/main.rs"));
        assert!(scrubbed.contains("sk-ant-[REDACTED]"));
        assert!(scrubbed.contains("Bearer [REDACTED]"));
        assert!(!scrubbed.contains("secret12345"));
    }

    #[test]
    fn redact_segments_clears_raw_text_and_preserves_hashes() {
        let seg = PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "confidential prompt".into(),
            false,
        );
        let redacted = redact_segments(std::slice::from_ref(&seg));
        assert_eq!(redacted[0].sha256, seg.sha256);
        assert_eq!(redacted[0].char_len, seg.char_len);
        assert!(redacted[0].canonical_text.is_empty());
        assert!(redacted[0].preview.is_empty());
    }
}
