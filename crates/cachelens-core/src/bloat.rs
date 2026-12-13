use serde::{Deserialize, Serialize};

use crate::cache_diff::{PrefixSegment, SegmentKind};

/// High-level breakdown of where prompt characters/tokens sit inside a request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BloatBreakdown {
    pub system_chars: usize,
    pub tools_chars: usize,
    pub history_chars: usize,
    pub tool_results_chars: usize,
    pub total_chars: usize,
    pub top_offenders: Vec<BloatOffender>,
}

/// Individual prompt segment contributing significant token volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BloatOffender {
    pub kind: SegmentKind,
    pub label: String,
    pub est_tokens: usize,
    pub pct_of_prompt: f64,
}

/// Computes prompt category sizes and ranks the top 5 token bloat offenders.
pub fn analyze_bloat(segments: &[PrefixSegment]) -> BloatBreakdown {
    let mut system_chars = 0usize;
    let mut tools_chars = 0usize;
    let mut history_chars = 0usize;
    let mut tool_results_chars = 0usize;

    for seg in segments {
        match seg.kind {
            SegmentKind::System => system_chars += seg.char_len,
            SegmentKind::Tool => tools_chars += seg.char_len,
            SegmentKind::Message => {
                if seg.is_tool_result {
                    tool_results_chars += seg.char_len;
                } else {
                    history_chars += seg.char_len;
                }
            }
        }
    }

    let total_chars = system_chars + tools_chars + history_chars + tool_results_chars;

    let mut ranked: Vec<&PrefixSegment> = segments.iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.char_len));

    let top_offenders = ranked
        .into_iter()
        .take(5)
        .filter(|s| s.char_len > 0)
        .map(|s| BloatOffender {
            kind: s.kind,
            label: s.label.clone(),
            est_tokens: s.char_len.div_ceil(4),
            pct_of_prompt: if total_chars > 0 {
                (s.char_len as f64 / total_chars as f64) * 100.0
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

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(
        index: usize,
        kind: SegmentKind,
        label: &str,
        len: usize,
        is_tool_result: bool,
    ) -> PrefixSegment {
        let text = "x".repeat(len);
        PrefixSegment::new(index, kind, label.to_string(), text, is_tool_result)
    }

    #[test]
    fn ranks_top_offenders_and_buckets_tool_results() {
        let segments = vec![
            seg(
                0,
                SegmentKind::Tool,
                "tool:mcp_github_search",
                12_000,
                false,
            ),
            seg(1, SegmentKind::System, "system[0]", 4_000, false),
            seg(2, SegmentKind::Message, "msg[0]:user", 400, false),
            seg(3, SegmentKind::Message, "msg[1]:tool_result", 32_000, true),
        ];

        let bloat = analyze_bloat(&segments);
        assert_eq!(bloat.tools_chars, 12_000);
        assert_eq!(bloat.system_chars, 4_000);
        assert_eq!(bloat.history_chars, 400);
        assert_eq!(bloat.tool_results_chars, 32_000);
        assert_eq!(bloat.total_chars, 48_400);
        assert_eq!(bloat.top_offenders[0].label, "msg[1]:tool_result");
        assert_eq!(bloat.top_offenders[0].est_tokens, 8_000);
        assert_eq!(bloat.top_offenders[1].label, "tool:mcp_github_search");
    }
}
