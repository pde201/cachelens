# CacheLens Technical Architecture

## 1. Workspace & Crate Boundaries

```text
cachelens/
├── Cargo.toml                  # Workspace root (shared metadata + release profile)
└── crates/
    ├── cachelens-core/         # Reusable engine: proxy, parsers, diff, bloat, pricing, SQLite, demo
    ├── cachelens-cli/          # Thin CLI binary (`cachelens`) subscribing to core events
    └── cachelens-app/          # Pure Rust GPUI desktop binary (`cachelens-app`)
```

Keeping all protocol parsing, diffing, pricing, and SQLite persistence in `cachelens-core` ensures the CLI, the GPUI desktop app, and future CI runner share one exact engine with zero IPC or WebView overhead.

---

## 2. Streaming HTTP/SSE Proxy Pipeline (`proxy.rs`)

```text
Agent CLI / SDK
   │  POST /v1/messages (or /v1/chat/completions, /v1/responses)
   ▼
[1] Pre-Flight Budget Kill-Switch (SQLite session totals vs max_session_usd / max_turns)
   │  └── Exceeded? Record budget_event -> return HTTP 429 JSON immediately (0 upstream calls)
   ▼
[2] Request Parser (`provider.rs`)
   │  └── Extracts model, stream flag, canonical PrefixSegments, BloatBreakdown
   ▼
[3] Upstream Forwarder (`reqwest` rustls)
   │  └── Strips hop-by-hop headers + `accept-encoding` (ensures readable UTF-8 SSE/JSON)
   ▼
[4] Response Tap
   ├── SSE (`text/event-stream`): zero-buffering chunk stream to client + `SseUsageTap`
   └── JSON: forwards exact status/headers/body + parses final `UsageMetrics`
   ▼
[5] Async Post-Turn Pipeline
   ├── Pricing (`pricing.rs`) -> USD breakdown + cache hit ratio
   ├── Prefix Diff (`cache_diff.rs`) -> compares against previous turn's segments
   ├── SQLite Persistence (`store.rs`) -> `turns`, `cache_misses`, `sessions`
   └── Broadcast (`tokio::sync::broadcast::Sender<TurnEvent>`) -> CLI live tail / GPUI Desktop UI
```

### Desktop Threading & Shader Model (`crates/cachelens-app`)
- **Main Thread (GPUI Foreground Executor):** Runs `gpui_platform::application()` AppKit/Metal event loop at 120fps, rendering the session sidebar, KPI cards, proportional token bloat bar, cache-miss diff cards, and what-if table.
- **Background Thread (Tokio Runtime):** Runs `cachelens_core::run_proxy(...)` on an isolated OS thread, writing turns and cache misses to SQLite WAL and emitting `TurnEvent` broadcasts. A lightweight GPUI `cx.spawn` task refreshes view state cleanly without blocking the UI thread.
- **Runtime Shaders:** `gpui_ce_platform` uses `features = ["runtime_shaders"]` (`gpui-ce 0.3.0` for stable Rust compatibility) so `cachelens-app` compiles out of the box on macOS with CommandLineTools without requiring full Xcode (`xcrun metal`).

### Privacy & Header Hygiene
- Auth headers (`x-api-key`, `authorization`) are forwarded to upstream in memory and **never persisted** to SQLite.
- Hop-by-hop headers (`host`, `connection`, `keep-alive`, `transfer-encoding`, `content-length`, `proxy-authenticate`, `proxy-authorization`, `te`, `trailers`, `upgrade`) are stripped on both request and response forwarding so `hyper`/`axum` framing remains clean.
- `accept-encoding` is stripped on upstream requests so responses arrive uncompressed and `SseUsageTap` can parse SSE lines without gzip/brotli overhead.

---

## 3. Deterministic Prompt-Cache Miss Diff Engine (`cache_diff.rs`)

Prompt caches (Anthropic & OpenAI) require an **identical byte-for-byte prefix** across turns. CacheLens extracts ordered `PrefixSegment` items in the exact cache evaluation order:

1. **Tools** (`SegmentKind::Tool`) — tool name + canonical JSON schema.
2. **System / Instructions** (`SegmentKind::System`) — system prompt blocks or developer instructions.
3. **Messages / Input** (`SegmentKind::Message`) — prior conversation turns and tool outputs.

### Canonicalization & False-Positive Prevention
JSON object key order in tool schemas can vary across serializer invocations without semantic change, whereas array order (e.g., tool list order) **does** break provider prefix caches. `canonicalize_json` recursively sorts object keys while preserving array order, then hashes each segment with SHA-256.

### Classification Rules (`analyze_prefix_diff`)
When comparing `prev` (turn `N-1`) against `curr` (turn `N`) over `0..min(prev.len(), curr.len())`:
1. If all previous segments match by SHA-256 -> `PrefixIntact`.
2. At the first mismatching segment index `i`:
   - If `prev[i]` and `curr[i]` are both `Tool`:
     - If `prev[i].label != curr[i].label` and `prev[i].label` exists elsewhere in `curr`'s tool set (or both sets contain identical names in different order) -> `ToolsReordered`.
     - Otherwise -> `ToolSchemaMutated` with exact first character divergence offset and ~60-char before/after context.
   - If `prev.len() != curr.len()` within the tool block (e.g. a tool inserted/removed before system prompt) -> `ToolCountChanged` or `ToolsReordered` / `ToolSchemaMutated`.
   - If `prev[i]` is `System` -> `SystemBlockChanged` with exact divergence offset + snippet.
   - If `prev[i]` is `Message` -> `HistoryMutated` with exact divergence offset + snippet.

### Wasted Cost Calculation
- Invalidated chars = sum of `char_len` across `prev[i..]` (or prefix up to the mutated boundary).
- Estimated invalidated tokens = `invalidated_chars / 4`.
- `estimated_wasted_usd = (invalidated_tokens / 1_000_000) * (input_per_mtok - cache_read_per_mtok)`.

---

## 4. SQLite Schema (`store.rs`)

WAL mode (`PRAGMA journal_mode=WAL;`) allows concurrent reads from CLI/UI reports while the proxy writes asynchronously.

- `sessions(id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd)`
- `turns(id, session_id, turn_index, created_at, provider, model, path, status_code, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, total_cost_usd, cache_savings_usd, cache_hit_ratio, bloat_json, segments_json)`
- `cache_misses(id, session_id, turn_index, created_at, cause_kind, summary, before_snippet, after_snippet, wasted_tokens, wasted_usd)`
- `budget_events(id, session_id, created_at, reason, current_usd, limit_usd)`

---

## 5. Offline License Verification Plan (Milestone 2)

For the Pro Desktop & Team CI tiers, licenses use offline **Ed25519 signed tokens** (`payload_base64.sig_base64`):
- Payload contains `{ email, tier, issued_at, expires_at, key_id }`.
- Public verifying key is embedded in the Rust binary.
- Zero phone-home telemetry required; users behind corporate firewalls activate offline.
