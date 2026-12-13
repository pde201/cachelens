# Changelog

## v0.2.0 — 2026-12-13

Cross-platform desktop release supporting **macOS**, **Linux (`x86_64` & `aarch64` / Omarchy)**, and **Windows (`x86_64` & `aarch64`)**.

### Highlights
- **Cross-Platform Pure Rust GPUI Desktop App:** Target-scoped `gpui_ce_platform` backends for macOS (`runtime_shaders`), Linux (`wayland` + `x11` + `dev.cachelens.app` `app_id`), and Windows.
- **Native OS Polish:** Per-OS monospace font defaults (`Menlo`, `JetBrains Mono`, `Consolas`), `88px` vs `16px` header chrome inset, `Cmd` (macOS) vs `Ctrl` (Linux/Windows) keyboard shortcuts, PowerShell (`$env:KEY="http://..."`) vs POSIX clipboard snippets, and cross-platform home directory resolution (`HOME` / `USERPROFILE` / `HOMEDRIVE`+`HOMEPATH`).
- **Startup Tab Flag:** Added `--tab <turns|diffs|whatif>` to `cachelens-app` alongside README desktop screenshots.
- **Distribution & Packaging:** Added multi-platform `.github/workflows/release.yml`, Linux `.tar.gz` bundle + `.desktop` entry + PNG icons (`scripts/bundle-linux.sh`), Arch/Omarchy `PKGBUILD` + `.SRCINFO`, Windows portable `.zip` (`scripts/bundle-windows.ps1`), and Homebrew Cask tap (`pde201/homebrew-tap`).

## v0.1.0 — 2026-12-13

Initial release of **CacheLens** (*Proxyman for LLMs*).

### Highlights
- **Local-First HTTP/SSE Proxy (`cachelens-core`):** Supports Anthropic (`/v1/messages`), OpenAI (`/v1/chat/completions`, `/v1/responses`), and Google Gemini (`/v1beta/models/*:generateContent`, `:streamGenerateContent`) with zero cloud telemetry, UTF-8 safe chunked SSE parsing, stream error propagation, upstream header hygiene (`x-cachelens-*` stripped; auth headers never persisted), and atomic SQLite WAL turn sequencing.
- **Deterministic Prompt-Cache Miss Diff Engine:** Classifies prefix invalidations across `ToolsReordered`, `ToolSchemaMutated`, `ToolCountChanged`, `SystemBlockChanged`, and `HistoryMutated`, showing exact divergence offsets, highlighted before/after snippets, and estimated wasted tokens/USD.
- **Antigravity Local Transcript Importer & Watcher:** Imports and live-tails local Antigravity `transcript.jsonl` sessions idempotently (`cachelens import-antigravity`, desktop `Sync Antigravity` / `--watch-antigravity`), flagging `model_switched` and `cache_dropped` events alongside prompt composition bloat.
- **Token Bloat, Kill-Switch & What-If Simulator:** Per-turn category breakdown + top-5 offenders, pre-flight `--max-session-usd` / `--max-turns` circuit breaker (HTTP `429`), boundary-aware model pricing catalog with optional `~/.cachelens/pricing.json` overrides, and cross-model What-If cost simulation.
- **Privacy Controls:** `--redact-prompts` mode, automatic secret scrubbing (`redact_secrets`) on persisted miss snippets, O(1) older-segment pruning, `0600` SQLite file permissions on Unix, `cachelens delete --session|--all`, and 2-click session deletion in the desktop app.
- **Pure Rust GPUI 0.3 macOS Desktop App (`CacheLens.app`):** Responsive split layout (`1280×820` down to `680×500`), virtualized `uniform_list` turn table, off-thread SQLite fingerprint-gated refreshes, keyboard navigation (`↑/↓`, `←/→`, `Tab/Shift+Tab` with 2 px focus rings, `⌘1/⌘2/⌘3`, `Return`, `Escape`), optical-sized `AppIcon.icns`, and release bundling script supporting universal binaries, Hardened Runtime signing, Apple notarization, and `.dmg` packaging.
