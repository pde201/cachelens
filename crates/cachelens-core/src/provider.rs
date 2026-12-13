use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bloat::{analyze_bloat, BloatBreakdown};
use crate::cache_diff::{canonicalize_json, PrefixSegment, SegmentKind};
use crate::pricing::UsageMetrics;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Anthropic,
    OpenAi,
    Gemini,
    OpenRouter,
    Custom,
    Antigravity,
    Unknown,
}

impl Provider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::Gemini => "gemini",
            Provider::OpenRouter => "openrouter",
            Provider::Custom => "custom",
            Provider::Antigravity => "antigravity",
            Provider::Unknown => "unknown",
        }
    }
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Maps request URL path to upstream provider.
pub fn detect_provider(path: &str) -> Provider {
    if path == "/openrouter" || path.starts_with("/openrouter/") || path.starts_with("/api/v1/") {
        Provider::OpenRouter
    } else if path == "/custom" || path.starts_with("/custom/") {
        Provider::Custom
    } else if path.starts_with("/v1/messages") || path.starts_with("/v1/complete") {
        Provider::Anthropic
    } else if path.starts_with("/v1/chat/completions")
        || path.starts_with("/v1/responses")
        || path.starts_with("/chat/completions")
        || path.starts_with("/responses")
        || path.starts_with("/v1/embeddings")
    {
        Provider::OpenAi
    } else if path.starts_with("/v1beta/models/")
        || path.starts_with("/v1/models/")
        || path.starts_with("/v1alpha/models/")
        || path.contains(":generateContent")
        || path.contains(":streamGenerateContent")
    {
        Provider::Gemini
    } else {
        Provider::Unknown
    }
}

/// Resolves mounted proxy prefixes (`/openrouter/...`, `/custom/...`) into the target [`Provider`]
/// and rewritten upstream path+query string.
pub fn resolve_route(path_and_query: &str) -> (Provider, String) {
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    let with_query = |mut rewritten: String| {
        if let Some(q) = query {
            rewritten.push('?');
            rewritten.push_str(q);
        }
        rewritten
    };

    if path == "/openrouter" || path.starts_with("/openrouter/") {
        let stripped = path.strip_prefix("/openrouter").unwrap_or("");
        let normalized = if stripped.is_empty() {
            "/api/v1".to_string()
        } else if stripped == "/v1" || stripped.starts_with("/v1/") {
            format!("/api{stripped}")
        } else if stripped.starts_with('/') {
            stripped.to_string()
        } else {
            format!("/{stripped}")
        };
        return (Provider::OpenRouter, with_query(normalized));
    }

    if path.starts_with("/api/v1/") {
        return (Provider::OpenRouter, path_and_query.to_string());
    }

    if path == "/custom" || path.starts_with("/custom/") {
        let stripped = path.strip_prefix("/custom").unwrap_or("");
        let normalized = if stripped.is_empty() {
            "/".to_string()
        } else if stripped.starts_with('/') {
            stripped.to_string()
        } else {
            format!("/{stripped}")
        };
        return (Provider::Custom, with_query(normalized));
    }

    (detect_provider(path), path_and_query.to_string())
}

fn tool_sort_key(tool: &Value) -> String {
    tool.get("name")
        .and_then(Value::as_str)
        .or_else(|| {
            tool.get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
        })
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| canonicalize_json(tool))
}

fn gemini_decl_sort_key(decl: &Value) -> String {
    decl.get("name")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| canonicalize_json(decl))
}

/// Deterministically sorts request `tools` (and Gemini `functionDeclarations`) by name so
/// nondeterministic MCP server tool enumeration does not invalidate downstream prompt caches.
///
/// If an Anthropic request places `cache_control` only on the last tool, that breakpoint is
/// kept on the new last tool after sorting. Returns `None` when no reordering is needed.
pub fn sort_tools_in_request(body: &[u8]) -> Option<Vec<u8>> {
    let mut json: Value = serde_json::from_slice(body).ok()?;
    let tools = json.get_mut("tools")?.as_array_mut()?;
    let mut changed = false;

    let mut has_gemini_decls = false;
    for entry in tools.iter_mut() {
        if let Some(decls) = entry
            .get_mut("functionDeclarations")
            .and_then(Value::as_array_mut)
        {
            has_gemini_decls = true;
            if decls.len() > 1 {
                let keys: Vec<String> = decls.iter().map(gemini_decl_sort_key).collect();
                if !keys.windows(2).all(|w| w[0] <= w[1]) {
                    decls.sort_by_key(gemini_decl_sort_key);
                    changed = true;
                }
            }
        }
    }

    if tools.len() > 1 && !has_gemini_decls {
        let last = tools.len() - 1;
        let only_last_cached = tools[..last]
            .iter()
            .all(|t| t.get("cache_control").is_none())
            && tools[last].get("cache_control").is_some();

        let keys: Vec<String> = if only_last_cached {
            tools
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if i == last {
                        let mut stripped = t.clone();
                        if let Some(obj) = stripped.as_object_mut() {
                            obj.remove("cache_control");
                        }
                        tool_sort_key(&stripped)
                    } else {
                        tool_sort_key(t)
                    }
                })
                .collect()
        } else {
            tools.iter().map(tool_sort_key).collect()
        };

        if !keys.windows(2).all(|w| w[0] <= w[1]) {
            let trailing_cache_control = if only_last_cached {
                tools[last]
                    .as_object_mut()
                    .and_then(|obj| obj.remove("cache_control"))
            } else {
                None
            };

            tools.sort_by_key(tool_sort_key);

            if let Some(cc) = trailing_cache_control {
                if let Some(obj) = tools[last].as_object_mut() {
                    obj.insert("cache_control".to_string(), cc);
                }
            }
            changed = true;
        }
    }

    changed.then(|| serde_json::to_vec(&json).ok()).flatten()
}

/// Extracts the Gemini model ID from paths like `/v1beta/models/gemini-2.5-pro:streamGenerateContent`.
pub fn extract_gemini_model(path: &str) -> Option<String> {
    let idx = path.find("/models/")?;
    let rest = &path[idx + "/models/".len()..];
    let segment = rest.split('/').next().unwrap_or(rest);
    let model = segment.split(':').next().unwrap_or(segment).trim();
    (!model.is_empty()).then(|| model.to_string())
}

/// Normalized representation of an outgoing LLM request.
#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub provider: Provider,
    pub model: String,
    pub stream: bool,
    pub segments: Vec<PrefixSegment>,
    pub bloat: BloatBreakdown,
}

/// Parses an Anthropic, OpenAI, or Gemini JSON request body into ordered cache
/// prefix segments and a token bloat breakdown.
pub fn parse_request(provider: Provider, body: &[u8]) -> Option<ParsedRequest> {
    parse_request_with_path(provider, "", body)
}

/// Parses an LLM request body using both the URL path (needed for Gemini model
/// selection & streaming action) and JSON payload.
pub fn parse_request_with_path(
    provider: Provider,
    path: &str,
    body: &[u8],
) -> Option<ParsedRequest> {
    let json: Value = serde_json::from_slice(body).ok()?;
    let model = if provider == Provider::Gemini {
        extract_gemini_model(path)
            .or_else(|| {
                json.get("model")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| "gemini-unknown".to_string())
    } else {
        json.get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string()
    };
    let stream = (provider == Provider::Gemini && path.contains(":streamGenerateContent"))
        || json
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    let mut segments = Vec::new();
    match provider {
        Provider::Anthropic => parse_anthropic_segments(&json, &mut segments),
        Provider::OpenAi | Provider::OpenRouter => parse_openai_segments(&json, &mut segments),
        Provider::Gemini => parse_gemini_segments(&json, &mut segments),
        Provider::Antigravity => {}
        Provider::Custom => {
            if path.starts_with("/v1/messages")
                || (json.get("system").is_some()
                    && json.get("max_tokens").is_some()
                    && json.get("messages").is_some())
            {
                parse_anthropic_segments(&json, &mut segments);
            } else {
                parse_openai_segments(&json, &mut segments);
            }
        }
        Provider::Unknown => {
            if json.get("contents").is_some()
                || json.get("systemInstruction").is_some()
                || json.get("system_instruction").is_some()
            {
                parse_gemini_segments(&json, &mut segments);
            } else if json.get("system").is_some() || json.get("max_tokens").is_some() {
                parse_anthropic_segments(&json, &mut segments);
            } else {
                parse_openai_segments(&json, &mut segments);
            }
        }
    }

    let bloat = analyze_bloat(&segments);
    Some(ParsedRequest {
        provider,
        model,
        stream,
        segments,
        bloat,
    })
}

fn parse_anthropic_segments(json: &Value, out: &mut Vec<PrefixSegment>) {
    // 1. Tools sit at the very top of Anthropic's cache prefix hierarchy.
    if let Some(tools) = json.get("tools").and_then(|v| v.as_array()) {
        for (i, tool) in tools.iter().enumerate() {
            let name = tool
                .get("name")
                .and_then(|v| v.as_str())
                .map(|n| format!("tool:{n}"))
                .unwrap_or_else(|| format!("tool[{i}]"));
            let text = canonicalize_json(tool);
            let idx = out.len();
            out.push(PrefixSegment::new(
                idx,
                SegmentKind::Tool,
                name,
                text,
                false,
            ));
        }
    }

    // 2. System prompt (string or array of content blocks).
    if let Some(sys) = json.get("system") {
        match sys {
            Value::String(s) if !s.is_empty() => {
                let idx = out.len();
                out.push(PrefixSegment::new(
                    idx,
                    SegmentKind::System,
                    "system[0]".to_string(),
                    s.clone(),
                    false,
                ));
            }
            Value::Array(blocks) => {
                for (i, block) in blocks.iter().enumerate() {
                    let text = block
                        .get("text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| canonicalize_json(block));
                    let idx = out.len();
                    out.push(PrefixSegment::new(
                        idx,
                        SegmentKind::System,
                        format!("system[{i}]"),
                        text,
                        false,
                    ));
                }
            }
            _ => {}
        }
    }

    // 3. Messages history.
    if let Some(msgs) = json.get("messages").and_then(|v| v.as_array()) {
        for (i, msg) in msgs.iter().enumerate() {
            let role = msg
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let has_tool_result = msg
                .get("content")
                .and_then(|c| c.as_array())
                .map(|arr| {
                    arr.iter()
                        .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
                })
                .unwrap_or(false);
            let label = if has_tool_result {
                format!("msg[{i}]:{role}(tool_result)")
            } else {
                format!("msg[{i}]:{role}")
            };
            let text = canonicalize_json(msg);
            let idx = out.len();
            out.push(PrefixSegment::new(
                idx,
                SegmentKind::Message,
                label,
                text,
                has_tool_result,
            ));
        }
    }
}

fn parse_openai_segments(json: &Value, out: &mut Vec<PrefixSegment>) {
    // 1. Tools (Chat Completions or Responses API).
    if let Some(tools) = json.get("tools").and_then(|v| v.as_array()) {
        for (i, tool) in tools.iter().enumerate() {
            let fn_name = tool
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .or_else(|| tool.get("name").and_then(|n| n.as_str()));
            let label = fn_name
                .map(|n| format!("tool:{n}"))
                .unwrap_or_else(|| format!("tool[{i}]"));
            let text = canonicalize_json(tool);
            let idx = out.len();
            out.push(PrefixSegment::new(
                idx,
                SegmentKind::Tool,
                label,
                text,
                false,
            ));
        }
    }

    // 2. Responses API `instructions`.
    if let Some(instructions) = json.get("instructions").and_then(|v| v.as_str()) {
        if !instructions.is_empty() {
            let idx = out.len();
            out.push(PrefixSegment::new(
                idx,
                SegmentKind::System,
                "instructions".to_string(),
                instructions.to_string(),
                false,
            ));
        }
    }

    // 3. Chat Completions `messages` or Responses API `input`.
    if let Some(msgs) = json.get("messages").and_then(|v| v.as_array()) {
        for (i, msg) in msgs.iter().enumerate() {
            let role = msg
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let is_sys = matches!(role, "system" | "developer");
            let is_tool_res = role == "tool";
            let kind = if is_sys {
                SegmentKind::System
            } else {
                SegmentKind::Message
            };
            let label = if is_sys {
                format!("system[{i}]:{role}")
            } else if is_tool_res {
                format!("msg[{i}]:tool_result")
            } else {
                format!("msg[{i}]:{role}")
            };
            let text = canonicalize_json(msg);
            let idx = out.len();
            out.push(PrefixSegment::new(idx, kind, label, text, is_tool_res));
        }
    } else if let Some(input) = json.get("input") {
        match input {
            Value::String(s) => {
                let idx = out.len();
                out.push(PrefixSegment::new(
                    idx,
                    SegmentKind::Message,
                    "input[0]:user".to_string(),
                    s.clone(),
                    false,
                ));
            }
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    let is_sys = matches!(role, "system" | "developer");
                    let is_tool_res = item_type == "function_call_output" || role == "tool";
                    let kind = if is_sys {
                        SegmentKind::System
                    } else {
                        SegmentKind::Message
                    };
                    let label = if !role.is_empty() {
                        format!("input[{i}]:{role}")
                    } else if !item_type.is_empty() {
                        format!("input[{i}]:{item_type}")
                    } else {
                        format!("input[{i}]")
                    };
                    let text = canonicalize_json(item);
                    let idx = out.len();
                    out.push(PrefixSegment::new(idx, kind, label, text, is_tool_res));
                }
            }
            _ => {}
        }
    }
}

fn parse_gemini_segments(json: &Value, out: &mut Vec<PrefixSegment>) {
    // 1. Tools (`functionDeclarations` inside `tools` array).
    if let Some(tools) = json.get("tools").and_then(|v| v.as_array()) {
        for (i, tool) in tools.iter().enumerate() {
            if let Some(decls) = tool
                .get("functionDeclarations")
                .or_else(|| tool.get("function_declarations"))
                .and_then(|v| v.as_array())
            {
                for (j, decl) in decls.iter().enumerate() {
                    let name = decl
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| format!("tool:{n}"))
                        .unwrap_or_else(|| format!("tool[{i}.{j}]"));
                    let text = canonicalize_json(decl);
                    let idx = out.len();
                    out.push(PrefixSegment::new(
                        idx,
                        SegmentKind::Tool,
                        name,
                        text,
                        false,
                    ));
                }
            } else {
                let text = canonicalize_json(tool);
                let idx = out.len();
                out.push(PrefixSegment::new(
                    idx,
                    SegmentKind::Tool,
                    format!("tool[{i}]"),
                    text,
                    false,
                ));
            }
        }
    }

    // 2. System instruction (`systemInstruction` or `system_instruction`).
    if let Some(sys) = json
        .get("systemInstruction")
        .or_else(|| json.get("system_instruction"))
    {
        match sys {
            Value::String(s) if !s.is_empty() => {
                let idx = out.len();
                out.push(PrefixSegment::new(
                    idx,
                    SegmentKind::System,
                    "system[0]".to_string(),
                    s.clone(),
                    false,
                ));
            }
            Value::Object(obj) => {
                if let Some(parts) = obj.get("parts").and_then(|v| v.as_array()) {
                    for (i, part) in parts.iter().enumerate() {
                        let text = part
                            .get("text")
                            .and_then(|v| v.as_str())
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| canonicalize_json(part));
                        let idx = out.len();
                        out.push(PrefixSegment::new(
                            idx,
                            SegmentKind::System,
                            format!("system[{i}]"),
                            text,
                            false,
                        ));
                    }
                } else {
                    let idx = out.len();
                    out.push(PrefixSegment::new(
                        idx,
                        SegmentKind::System,
                        "system[0]".to_string(),
                        canonicalize_json(sys),
                        false,
                    ));
                }
            }
            _ => {}
        }
    }

    // 3. Conversation `contents`.
    if let Some(contents) = json.get("contents").and_then(|v| v.as_array()) {
        for (i, item) in contents.iter().enumerate() {
            let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let has_fn_response = item
                .get("parts")
                .and_then(|v| v.as_array())
                .map(|parts| {
                    parts.iter().any(|p| {
                        p.get("functionResponse").is_some() || p.get("function_response").is_some()
                    })
                })
                .unwrap_or(false);
            let label = if has_fn_response {
                format!("msg[{i}]:{role}(tool_result)")
            } else {
                format!("msg[{i}]:{role}")
            };
            let text = canonicalize_json(item);
            let idx = out.len();
            out.push(PrefixSegment::new(
                idx,
                SegmentKind::Message,
                label,
                text,
                has_fn_response,
            ));
        }
    }
}

/// Parses token usage from a non-streaming JSON response body.
pub fn parse_response_usage(
    provider: Provider,
    body: &[u8],
) -> Option<(Option<String>, UsageMetrics)> {
    let raw: Value = serde_json::from_slice(body).ok()?;
    let json = if let Some(arr) = raw.as_array() {
        arr.iter()
            .rev()
            .find(|item| item.get("usageMetadata").is_some() || item.get("usage").is_some())
            .or_else(|| arr.last())?
    } else {
        &raw
    };

    let model = json
        .get("model")
        .or_else(|| json.get("modelVersion"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            json.get("response")
                .and_then(|r| r.get("model"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });

    if provider == Provider::Gemini
        || (provider == Provider::Unknown && json.get("usageMetadata").is_some())
    {
        let usage_val = json.get("usageMetadata")?;
        return Some((model, parse_gemini_usage_obj(usage_val)));
    }

    let usage_val = json
        .get("usage")
        .or_else(|| json.get("response").and_then(|r| r.get("usage")))?;

    let metrics = match provider {
        Provider::Anthropic => parse_anthropic_usage_obj(usage_val),
        Provider::OpenAi | Provider::OpenRouter => parse_openai_usage_obj(usage_val),
        Provider::Gemini | Provider::Antigravity => parse_gemini_usage_obj(usage_val),
        Provider::Custom | Provider::Unknown => {
            if usage_val.get("cache_read_input_tokens").is_some()
                || usage_val.get("cache_creation_input_tokens").is_some()
            {
                parse_anthropic_usage_obj(usage_val)
            } else {
                parse_openai_usage_obj(usage_val)
            }
        }
    };

    Some((model, metrics))
}

fn parse_gemini_usage_obj(u: &Value) -> UsageMetrics {
    let raw_prompt = u
        .get("promptTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cached = u
        .get("cachedContentTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let candidates = u
        .get("candidatesTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let thoughts = u
        .get("thoughtsTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    UsageMetrics {
        input_tokens: raw_prompt.saturating_sub(cached),
        output_tokens: candidates.saturating_add(thoughts),
        cache_read_tokens: cached,
        cache_write_tokens: 0,
    }
}

fn parse_anthropic_usage_obj(u: &Value) -> UsageMetrics {
    UsageMetrics {
        input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        cache_read_tokens: u
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cache_write_tokens: u
            .get("cache_creation_input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    }
}

fn parse_openai_usage_obj(u: &Value) -> UsageMetrics {
    let raw_prompt = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let details = u
        .get("prompt_tokens_details")
        .or_else(|| u.get("input_tokens_details"));
    let cached = details
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_write = details
        .and_then(|d| d.get("cache_write_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    // OpenAI/OpenRouter prompt_tokens includes cached/cache_write tokens; split them cleanly.
    let uncached_input = raw_prompt.saturating_sub(cached.saturating_add(cache_write));
    UsageMetrics {
        input_tokens: uncached_input,
        output_tokens,
        cache_read_tokens: cached,
        cache_write_tokens: cache_write,
    }
}

/// Incremental SSE chunk parser that extracts model & final usage without buffering the whole response.
#[derive(Debug, Clone)]
pub struct SseUsageTap {
    provider: Provider,
    byte_buf: Vec<u8>,
    pub model: Option<String>,
    pub usage: UsageMetrics,
}

impl SseUsageTap {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            byte_buf: Vec::new(),
            model: None,
            usage: UsageMetrics::default(),
        }
    }

    /// Feeds raw streamed bytes from upstream into the incremental SSE parser.
    /// Buffers raw bytes until `\n` so multi-byte UTF-8 sequences split across
    /// TCP chunks are decoded intact.
    pub fn feed(&mut self, chunk: &[u8]) {
        self.byte_buf.extend_from_slice(chunk);

        while let Some(pos) = self.byte_buf.iter().position(|&b| b == b'\n') {
            let mut raw_line: Vec<u8> = self.byte_buf.drain(..=pos).collect();
            raw_line.pop(); // remove trailing '\n'
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
            let line = String::from_utf8_lossy(&raw_line);
            self.process_line(&line);
        }
    }

    /// Flushes any trailing incomplete line at stream EOF.
    pub fn finish(&mut self) {
        if !self.byte_buf.is_empty() {
            let mut raw_line = std::mem::take(&mut self.byte_buf);
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
            let line = String::from_utf8_lossy(&raw_line);
            if !line.trim().is_empty() {
                self.process_line(&line);
            }
        }
    }

    fn process_line(&mut self, line: &str) {
        let Some(payload) = line.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(json) = serde_json::from_str::<Value>(payload) else {
            return;
        };

        match self.provider {
            Provider::Anthropic => self.process_anthropic_event(&json),
            Provider::OpenAi | Provider::OpenRouter => self.process_openai_event(&json),
            Provider::Gemini => self.process_gemini_event(&json),
            Provider::Antigravity => {}
            Provider::Custom | Provider::Unknown => {
                if json.get("usageMetadata").is_some() || json.get("modelVersion").is_some() {
                    self.process_gemini_event(&json);
                } else if json.get("type").and_then(|v| v.as_str()) == Some("message_start")
                    || json.get("type").and_then(|v| v.as_str()) == Some("message_delta")
                {
                    self.process_anthropic_event(&json);
                } else {
                    self.process_openai_event(&json);
                }
            }
        }
    }

    fn process_anthropic_event(&mut self, json: &Value) {
        let event_type = json.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match event_type {
            "message_start" => {
                if let Some(msg) = json.get("message") {
                    if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                        self.model = Some(m.to_string());
                    }
                    if let Some(u) = msg.get("usage") {
                        let parsed = parse_anthropic_usage_obj(u);
                        self.usage.input_tokens = parsed.input_tokens;
                        self.usage.cache_read_tokens = parsed.cache_read_tokens;
                        self.usage.cache_write_tokens = parsed.cache_write_tokens;
                        if parsed.output_tokens > 0 {
                            self.usage.output_tokens = parsed.output_tokens;
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(u) = json.get("usage") {
                    if let Some(out) = u.get("output_tokens").and_then(|v| v.as_u64()) {
                        self.usage.output_tokens = out;
                    }
                    if let Some(inp) = u.get("input_tokens").and_then(|v| v.as_u64()) {
                        self.usage.input_tokens = inp;
                    }
                    if let Some(cr) = u.get("cache_read_input_tokens").and_then(|v| v.as_u64()) {
                        self.usage.cache_read_tokens = cr;
                    }
                    if let Some(cw) = u
                        .get("cache_creation_input_tokens")
                        .and_then(|v| v.as_u64())
                    {
                        self.usage.cache_write_tokens = cw;
                    }
                }
            }
            _ => {}
        }
    }

    fn process_openai_event(&mut self, json: &Value) {
        if let Some(m) = json.get("model").and_then(|v| v.as_str()) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = json.get("usage") {
            if !u.is_null() {
                self.usage = parse_openai_usage_obj(u);
            }
        }
        if let Some(resp) = json.get("response") {
            if let Some(m) = resp.get("model").and_then(|v| v.as_str()) {
                self.model = Some(m.to_string());
            }
            if let Some(u) = resp.get("usage") {
                if !u.is_null() {
                    self.usage = parse_openai_usage_obj(u);
                }
            }
        }
    }

    fn process_gemini_event(&mut self, json: &Value) {
        if let Some(m) = json.get("modelVersion").and_then(|v| v.as_str()) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = json.get("usageMetadata") {
            if !u.is_null() {
                self.usage = parse_gemini_usage_obj(u);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_anthropic_request_order_tools_system_messages() {
        let body = br#"{
            "model": "claude-sonnet-4-20250514",
            "stream": true,
            "system": "You are helpful.",
            "tools": [{"name": "read_file", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "user", "content": [{"type": "tool_result", "content": "big file"}]}
            ]
        }"#;
        let parsed = parse_request(Provider::Anthropic, body).unwrap();
        assert_eq!(parsed.model, "claude-sonnet-4-20250514");
        assert!(parsed.stream);
        assert_eq!(parsed.segments.len(), 4);
        assert_eq!(parsed.segments[0].kind, SegmentKind::Tool);
        assert_eq!(parsed.segments[1].kind, SegmentKind::System);
        assert_eq!(parsed.segments[2].kind, SegmentKind::Message);
        assert!(!parsed.segments[2].is_tool_result);
        assert!(parsed.segments[3].is_tool_result);
    }

    #[test]
    fn sse_tap_parses_chunked_anthropic_stream() {
        let mut tap = SseUsageTap::new(Provider::Anthropic);
        tap.feed(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4\",");
        tap.feed(b"\"usage\":{\"input_tokens\":120,\"cache_read_input_tokens\":15000,\"cache_creation_input_tokens\":0}}}\n\n");
        tap.feed(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":450}}\n\n");
        tap.finish();

        assert_eq!(tap.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(tap.usage.input_tokens, 120);
        assert_eq!(tap.usage.cache_read_tokens, 15_000);
        assert_eq!(tap.usage.output_tokens, 450);
    }

    #[test]
    fn openai_usage_splits_cached_from_total_prompt_tokens() {
        let body = br#"{
            "model": "gpt-4.1",
            "usage": {
                "prompt_tokens": 10000,
                "completion_tokens": 500,
                "prompt_tokens_details": {"cached_tokens": 8000}
            }
        }"#;
        let (model, usage) = parse_response_usage(Provider::OpenAi, body).unwrap();
        assert_eq!(model.as_deref(), Some("gpt-4.1"));
        assert_eq!(usage.input_tokens, 2000);
        assert_eq!(usage.cache_read_tokens, 8000);
        assert_eq!(usage.output_tokens, 500);
    }

    #[test]
    fn sse_tap_handles_multibyte_utf8_split_across_chunks() {
        let mut tap = SseUsageTap::new(Provider::Anthropic);
        // 4-byte emoji '🚀' split mid-sequence across two chunks.
        let full = b"data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"\xF0\x9F\x9A\x80\"}}\n\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4\",\"usage\":{\"input_tokens\":50,\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":0}}}\n\n";
        let split = full.iter().position(|&b| b == 0x9A).unwrap();
        tap.feed(&full[..split]);
        tap.feed(&full[split..]);
        tap.finish();

        assert_eq!(tap.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(tap.usage.input_tokens, 50);
        assert_eq!(tap.usage.cache_read_tokens, 1000);
    }

    #[test]
    fn parses_gemini_request_tools_system_and_contents() {
        let path = "/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse";
        assert_eq!(detect_provider(path), Provider::Gemini);
        assert_eq!(
            extract_gemini_model(path).as_deref(),
            Some("gemini-2.5-pro")
        );

        let body = br#"{
            "tools": [{"functionDeclarations": [{"name": "search_repo", "parameters": {"type": "object"}}]}],
            "systemInstruction": {"parts": [{"text": "You are a helpful coding assistant."}]},
            "contents": [
                {"role": "user", "parts": [{"text": "hi"}]},
                {"role": "user", "parts": [{"functionResponse": {"name": "search_repo", "response": {"ok": true}}}]}
            ]
        }"#;
        let parsed = parse_request_with_path(Provider::Gemini, path, body).unwrap();
        assert_eq!(parsed.model, "gemini-2.5-pro");
        assert!(parsed.stream);
        assert_eq!(parsed.segments.len(), 4);
        assert_eq!(parsed.segments[0].kind, SegmentKind::Tool);
        assert_eq!(parsed.segments[0].label, "tool:search_repo");
        assert_eq!(parsed.segments[1].kind, SegmentKind::System);
        assert_eq!(parsed.segments[2].kind, SegmentKind::Message);
        assert!(!parsed.segments[2].is_tool_result);
        assert!(parsed.segments[3].is_tool_result);
    }

    #[test]
    fn gemini_usage_splits_cached_tokens_and_includes_thoughts() {
        let body = br#"{
            "modelVersion": "gemini-2.5-pro",
            "usageMetadata": {
                "promptTokenCount": 20000,
                "cachedContentTokenCount": 16000,
                "candidatesTokenCount": 400,
                "thoughtsTokenCount": 300
            }
        }"#;
        let (model, usage) = parse_response_usage(Provider::Gemini, body).unwrap();
        assert_eq!(model.as_deref(), Some("gemini-2.5-pro"));
        assert_eq!(usage.input_tokens, 4000);
        assert_eq!(usage.cache_read_tokens, 16000);
        assert_eq!(usage.output_tokens, 700);
    }

    #[test]
    fn sse_tap_parses_chunked_gemini_stream() {
        let mut tap = SseUsageTap::new(Provider::Gemini);
        tap.feed(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}]}\n\n");
        tap.feed(b"data: {\"modelVersion\":\"gemini-2.5-flash\",\"usageMetadata\":{\"promptTokenCount\":10000,\"cachedContentTokenCount\":8500,\"candidatesTokenCount\":120,\"thoughtsTokenCount\":30}}\n\n");
        tap.finish();

        assert_eq!(tap.model.as_deref(), Some("gemini-2.5-flash"));
        assert_eq!(tap.usage.input_tokens, 1500);
        assert_eq!(tap.usage.cache_read_tokens, 8500);
        assert_eq!(tap.usage.output_tokens, 150);
    }

    #[test]
    fn resolve_route_maps_openrouter_and_custom_prefixes() {
        assert_eq!(
            resolve_route("/openrouter/v1/chat/completions?foo=1"),
            (
                Provider::OpenRouter,
                "/api/v1/chat/completions?foo=1".to_string()
            )
        );
        assert_eq!(
            resolve_route("/api/v1/chat/completions"),
            (Provider::OpenRouter, "/api/v1/chat/completions".to_string())
        );
        assert_eq!(
            resolve_route("/custom/v1/chat/completions?bar=2"),
            (Provider::Custom, "/v1/chat/completions?bar=2".to_string())
        );
        assert_eq!(
            resolve_route("/custom"),
            (Provider::Custom, "/".to_string())
        );
        assert_eq!(
            resolve_route("/v1/messages"),
            (Provider::Anthropic, "/v1/messages".to_string())
        );
    }

    #[test]
    fn openrouter_usage_extracts_cached_and_cache_write_tokens() {
        let body = br#"{
            "model": "anthropic/claude-sonnet-4:nitro",
            "usage": {
                "prompt_tokens": 12000,
                "completion_tokens": 300,
                "prompt_tokens_details": {
                    "cached_tokens": 6000,
                    "cache_write_tokens": 4000
                }
            }
        }"#;
        let (model, usage) = parse_response_usage(Provider::OpenRouter, body).unwrap();
        assert_eq!(model.as_deref(), Some("anthropic/claude-sonnet-4:nitro"));
        assert_eq!(usage.input_tokens, 2000);
        assert_eq!(usage.cache_read_tokens, 6000);
        assert_eq!(usage.cache_write_tokens, 4000);
        assert_eq!(usage.output_tokens, 300);
    }

    #[test]
    fn sort_tools_stabilizes_anthropic_tools_and_preserves_trailing_cache_control() {
        let req = serde_json::json!({
            "model": "claude-sonnet-4",
            "tools": [
                {"name": "mcp_postgres_query", "description": "b"},
                {"name": "mcp_github_search", "description": "a", "cache_control": {"type": "ephemeral"}}
            ],
            "messages": [{"role": "user", "content": "hi"}]
        });
        let sorted_bytes =
            sort_tools_in_request(&serde_json::to_vec(&req).unwrap()).expect("should reorder");
        let parsed: Value = serde_json::from_slice(&sorted_bytes).unwrap();
        let tools = parsed["tools"].as_array().unwrap();
        assert_eq!(tools[0]["name"], "mcp_github_search");
        assert!(tools[0].get("cache_control").is_none());
        assert_eq!(tools[1]["name"], "mcp_postgres_query");
        assert_eq!(tools[1]["cache_control"]["type"], "ephemeral");

        // Running again on already-sorted tools returns None.
        assert!(sort_tools_in_request(&sorted_bytes).is_none());
    }

    #[test]
    fn sort_tools_supports_openai_and_gemini_declarations() {
        let openai_req = serde_json::json!({
            "model": "gpt-4.1",
            "tools": [
                {"type": "function", "function": {"name": "z_tool"}},
                {"type": "function", "function": {"name": "a_tool"}}
            ]
        });
        let openai_sorted =
            sort_tools_in_request(&serde_json::to_vec(&openai_req).unwrap()).unwrap();
        let openai_val: Value = serde_json::from_slice(&openai_sorted).unwrap();
        assert_eq!(openai_val["tools"][0]["function"]["name"], "a_tool");
        assert_eq!(openai_val["tools"][1]["function"]["name"], "z_tool");

        let gemini_req = serde_json::json!({
            "tools": [{
                "functionDeclarations": [
                    {"name": "write_file"},
                    {"name": "read_file"}
                ]
            }]
        });
        let gemini_sorted =
            sort_tools_in_request(&serde_json::to_vec(&gemini_req).unwrap()).unwrap();
        let gemini_val: Value = serde_json::from_slice(&gemini_sorted).unwrap();
        assert_eq!(
            gemini_val["tools"][0]["functionDeclarations"][0]["name"],
            "read_file"
        );
        assert_eq!(
            gemini_val["tools"][0]["functionDeclarations"][1]["name"],
            "write_file"
        );
    }
}
