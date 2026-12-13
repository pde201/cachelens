# CacheLens

**Proxyman for LLMs** — a local-first Rust HTTP/SSE proxy and prompt-cache debugger for coding agents (`claude`, `codex`, `gemini`, Cursor) and Antigravity sessions.

Zero cloud telemetry. Zero prompt uploads. Sub-millisecond proxy overhead.

## What It Catches Immediately
1. **Prompt-Cache Miss Diffs:** Pinpoints the exact line, header, timestamp, or reordered MCP tool that silently invalidated your Anthropic/OpenAI prompt cache — plus the exact dollars wasted.
2. **Per-Turn Token & MCP Bloat Breakdown:** Ranks the largest tool schemas, system blocks, and tool-output dumps eating your context window.
3. **Hard Dollar Kill-Switch & What-If Simulator:** Caps runaway agent loops (`--max-session-usd`, `--max-turns`) before the next API call fires, and simulates what your session would have cost on cheaper model tiers.

## 30-Second Quickstart

### 1. Launch the pure Rust GPUI Desktop App (auto-starts local proxy + seeds demo on first run)
```bash
# Recommended on macOS (proper CacheLens app name & Dock icon):
./scripts/bundle-macos.sh && open dist/CacheLens.app

# Or build a release .app + .dmg (supports --universal, --sign <id>, --notarize):
./scripts/bundle-macos.sh --release --dmg

# Or run directly via cargo:
cargo run -p cachelens-app
```

Use **↑ / ↓** to select a turn and inspect its prompt composition. **Return** opens the
selected prefix change and **Escape** returns to Turns. **← / →** (or **⌘1 / ⌘2 / ⌘3**)
switches between Turns, Diffs and What-if. **Tab / Shift+Tab** cycles keyboard targets.
Use **Connection settings** in the sidebar to copy a provider's base URL assignment, or
**Delete session** to remove local trace data.

The **Read %** column shows the share of prompt tokens served from cache. **Prefix**
shows changes detected between requests. In the demo, turn 3 reads 4,500 cached tokens
even though its system timestamp changed. Prompt composition and miss costs are estimates.

### 2. Or run the built-in 4-turn CLI demo (no API keys needed)
```bash
cargo run -p cachelens-cli -- demo
```

### 3. Or run the headless CLI proxy
```bash
cargo run -p cachelens-cli -- proxy --bind 127.0.0.1:8787 --max-session-usd 5.00
# Redact raw prompt text/snippets on disk:
cargo run -p cachelens-cli -- proxy --redact-prompts
```

### 4. Point your coding agent or SDK at CacheLens
```bash
# Anthropic / Claude Code
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude

# OpenAI / Codex CLI
OPENAI_BASE_URL=http://127.0.0.1:8787/v1 codex

# Google Gemini CLI / SDK
GEMINI_API_BASE_URL=http://127.0.0.1:8787 gemini
```

### 4b. Or import / watch local Antigravity sessions
```bash
cargo run -p cachelens-cli -- import-antigravity
# Or auto-watch Antigravity transcripts in the Desktop App:
cargo run -p cachelens-app -- --watch-antigravity
```

### 5. Inspect recorded sessions via CLI
```bash
cargo run -p cachelens-cli -- sessions
cargo run -p cachelens-cli -- report
cargo run -p cachelens-cli -- diff
cargo run -p cachelens-cli -- whatif
cargo run -p cachelens-cli -- delete --session <SESSION_ID>   # or --all
```

## Documentation
- [Product & Monetization Spec](docs/SPEC.md)
- [Technical Architecture](docs/ARCHITECTURE.md)

## License
Apache-2.0
