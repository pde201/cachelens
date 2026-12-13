# CacheLens Product & Monetization Specification (v0.1 -> v1.0)

## 1. Positioning
**One-liner:** *Proxyman for LLMs* — a local-first Rust HTTP/SSE proxy and desktop debugger that catches silent prompt-cache misses, exposes MCP/tool token bloat, and enforces hard dollar kill-switches on coding agents without a single prompt leaving your machine.

### Why Now & Why Local-First
- **Zero OS red tape:** Works immediately with `ANTHROPIC_BASE_URL=http://127.0.0.1:8787` and `OPENAI_BASE_URL=http://127.0.0.1:8787/v1` across Claude Code, Codex CLI, Cursor, OpenAI/Anthropic SDKs, and Vercel AI SDK.
- **Enterprise-safe by default:** Cloud observability tools (LangSmith, Helicone, Braintrust) fail corporate security reviews when source code or secrets appear in prompts. CacheLens runs 100% locally in Rust + SQLite with zero cloud telemetry.
- **Instant credit-card ROI:** A developer burning $150–$500/mo on Anthropic or OpenAI recovers the cost of a $49/yr Pro license in the first session where CacheLens catches a broken prompt cache or a 40K-token MCP dump.

---

## 2. The 3 Core "Aha!" Features

1. **Prompt-Cache Miss Diff (The Viral Wedge)**
   - Turn-over-turn prefix hashing across Anthropic (`tools -> system -> messages`) and OpenAI (`tools -> instructions/messages`) prompt structures.
   - Detects the exact root cause when prompt caching breaks:
     - `ToolsReordered`: MCP servers or tool arrays registered in non-deterministic order.
     - `ToolSchemaMutated`: tool description or parameter schema drift mid-session.
     - `ToolCountChanged`: tools dynamically added/removed mid-run.
     - `SystemBlockChanged`: dynamic timestamps (`Current time: ...`), git status, or volatile metadata injected into the cached prefix.
     - `HistoryMutated`: earlier message rewritten/compacted unexpectedly.
   - Displays the exact character offset, readable before/after snippet, and **exact wasted dollars**.

2. **Per-Turn Token & MCP Bloat Breakdown**
   - Splits every request into `system`, `tools`, `history`, and `tool_results`.
   - Ranks the **Top 5 Bloat Offenders** per turn (e.g., an oversized MCP server schema or a recursive `grep` tool result consuming 60% of context).

3. **Hard Dollar Kill-Switch + What-If Model Simulator**
   - **Pre-flight circuit breaker:** `--max-session-usd` and `--max-turns` stop runaway agent loops *before* dispatching the upstream API call (HTTP `429` JSON error + persisted `budget_events` audit entry).
   - **What-If Cost Simulator:** Re-prices the recorded session's exact token profile across cheaper model tiers (`claude-haiku-4`, `claude-sonnet-4`, `gpt-4.1-mini`, `gpt-4o-mini`) to quantify tiered-routing savings.

---

## 3. Tiered Monetization Boundary

| Tier | Price | Target Buyer | Included Features |
|------|-------|--------------|-------------------|
| **Free / OSS CLI** | $0 (Apache-2.0) | Individual devs, Show HN / X distribution | `cachelens proxy` live tail, `cachelens demo`, `cachelens report`, `cachelens diff`, `cachelens whatif`, local SQLite trace store, budget kill-switch. |
| **Pro Desktop** | **$49/yr** (or **$69 early-bird lifetime**) via LemonSqueezy / Paddle | Staff/Senior engineers, heavy Claude Code / Codex users, indie founders | Native **pure Rust GPUI desktop app** (`gpui-ce 0.3` — zero Electron, zero WebView, zero Node), side-by-side Prompt-Cache Miss visual diff, proportional token bloat bar, historical cost/cache-hit analytics across projects, one-click redacted session export. Offline Ed25519 signed license key (zero SaaS infra). |
| **Team / CI Gate** | **$199/mo** per team (offline signed license) | Engineering orgs & platform teams | CI budget/cache-hit regression gate (`fail PR if cache_hit_ratio < 80%` or `session_usd > cap`), shared team pricing/redaction policies, JSON/JUnit CI reports. |

---

## 4. Delivery Roadmap

### Milestone 1 (v0.1 — Current Workspace)
- `cachelens-core`: transparent streaming HTTP/SSE proxy, Anthropic & OpenAI request/usage parsers, deterministic prefix-diff engine, token bloat analyzer, pricing + what-if simulator, SQLite WAL store, budget kill-switch.
- `cachelens-cli`: `proxy`, `demo`, `sessions`, `report`, `diff`, `whatif`.
- `cachelens-app`: native GPU-accelerated GPUI desktop shell linking `cachelens-core` in-process (zero WebView/IPC).
- Full unit + E2E proxy integration tests with mock streaming/non-streaming upstreams.

### Milestone 2 (v0.2 — Monetizable Desktop Pro)
- Polish `crates/cachelens-app` (`gpui-ce 0.3.0` + `gpui_ce_platform` with `runtime_shaders`) with visual side-by-side diff viewer, proportional per-turn token bloat bar, and redacted session export.
- Packaging via `cargo-bundle` (`.app` + `.dmg`) with Apple `notarytool` notarization.
- Offline Ed25519 license validator wired to LemonSqueezy/Paddle webhook fulfillment.

### Milestone 3 (v0.3 — Team CI Gate)
- `cachelens ci-gate` reading `.cachelens.toml` thresholds (min cache hit ratio, max USD per test trajectory, max MCP schema tokens).
- GitHub Action wrapper + paired launch with `mcplock` (*Security + Cost Control for Coding Agents*).

---

## 5. Distribution & Launch Checklist
- **Positioning pair:** `mcplock` (Security firewall for MCP) + `cachelens` (Cost & prompt-cache debugger for LLMs).
- **Content tie-in:** Pairs directly with Month 2 Medium essay (*"How We Took an AI Verification Pipeline From $10 to $0.01 Per Check"*), Show HN demo (`cachelens demo` + 15s GIF of catching a timestamp cache-bust), and X `@pde_ships`.
- **Early-access funnel:** Free CLI on GitHub + Homebrew tap -> Pro waitlist / $69 early-bird lifetime link inside CLI startup banner and README.
