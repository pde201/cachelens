# CacheLens

**Proxyman for LLMs** — a local-first Rust HTTP/SSE proxy and prompt-cache debugger for coding agents (`claude`, `codex`, `gemini`, Cursor) and Antigravity sessions.

Zero cloud telemetry. Zero prompt uploads. Sub-millisecond proxy overhead.

## What It Catches Immediately
1. **Prompt-Cache Miss Diffs:** Pinpoints the exact line, header, timestamp, or reordered MCP tool that silently invalidated your Anthropic/OpenAI prompt cache — plus the exact dollars wasted.
2. **Per-Turn Token & MCP Bloat Breakdown:** Ranks the largest tool schemas, system blocks, and tool-output dumps eating your context window.
3. **Hard Dollar Kill-Switch & What-If Simulator:** Caps runaway agent loops (`--max-session-usd`, `--max-turns`) before the next API call fires, and simulates what your session would have cost on cheaper model tiers.

## Screenshots

### Turns & Prompt Bloat Inspector
![CacheLens Turns and Prompt Bloat Inspector](docs/screenshots/turns.png)

### Cache-Miss Diffs
![CacheLens Prompt-Cache Miss Diffs](docs/screenshots/diffs.png)

### What-If Cost Simulator
![CacheLens What-If Cost Simulator](docs/screenshots/whatif.png)

## Install

### macOS (Apple Silicon)
```bash
brew install --cask pde201/tap/cachelens
```
Or download the notarized `CacheLens-<version>-arm64.dmg` from [GitHub Releases](https://github.com/pde201/cachelens/releases).

### Linux & Omarchy on Mac (`x86_64` / `aarch64`, Wayland + X11)
One-line SHA-256 verified install into `~/.local`:
```bash
curl -fsSL https://raw.githubusercontent.com/pde201/cachelens/main/scripts/install.sh | bash
```
Or build & install natively via `pacman` on Arch Linux / Omarchy (`x86_64` or Apple Silicon `aarch64`):
```bash
curl -LO https://raw.githubusercontent.com/pde201/cachelens/main/packaging/arch/PKGBUILD && makepkg -si
```

### Windows (`x86_64`)
```powershell
scoop bucket add pde201 https://github.com/pde201/scoop-bucket
scoop install cachelens
```
Or download `cachelens-<version>-windows-x86_64.zip` from [GitHub Releases](https://github.com/pde201/cachelens/releases), extract, and run `cachelens-app.exe` or `cachelens.exe`.

## 30-Second Quickstart (From Source)

### 1. Launch the pure Rust GPUI Desktop App (auto-starts local proxy + seeds demo on first run)

**macOS (`aarch64` / `x86_64`):**
```bash
# Recommended on macOS (proper CacheLens app name & Dock icon):
./scripts/bundle-macos.sh && open dist/CacheLens.app

# Or build a release .app + .dmg (supports --universal, --sign <id>, --notarize):
./scripts/bundle-macos.sh --release --dmg

# Or run directly via cargo:
cargo run -p cachelens-app
```

**Linux (`x86_64` / `aarch64`, Wayland + X11):**
```bash
# Build portable tarball (.desktop + icons + binaries) or run directly:
./scripts/bundle-linux.sh --release
cargo run -p cachelens-app
```

**Omarchy on Mac (Arch Linux ARM64 + Hyprland Wayland, native Apple Silicon or VM):**
```bash
# Build & install native Arch package (desktop entry + Wayland app_id + CLI):
cd packaging/arch && makepkg -si
```
*Note: Native Apple Silicon installs use Mesa/AGX Vulkan hardware acceleration; VM setups ("Try Omarchy") fall back to VirtIO-GPU/Venus or Mesa `lavapipe` software Vulkan.*

**Windows (`x86_64` / `aarch64`):**
```powershell
# Build portable zip bundle or run directly:
.\scripts\bundle-windows.ps1 -Release
cargo run -p cachelens-app
```

Use **↑ / ↓** to select a turn and inspect its prompt composition. **Return** opens the
selected prefix change and **Escape** returns to Turns. **← / →** (or **⌘1 / ⌘2 / ⌘3** on
macOS, **Ctrl+1 / Ctrl+2 / Ctrl+3** on Linux/Windows) switches between Turns, Diffs and What-if.
**Tab / Shift+Tab** cycles keyboard targets. Use **Connection settings** in the sidebar to copy a
provider's base URL assignment, **Export report** to copy or save Markdown/JSON reports, or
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
# Actively prevent MCP tool-reordering cache busts + redact prompts on disk:
cargo run -p cachelens-cli -- proxy --sort-tools --redact-prompts
```

### 4. Point your coding agent or SDK at CacheLens
```bash
# macOS / Linux (POSIX shells)
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude
OPENAI_BASE_URL=http://127.0.0.1:8787/v1 codex
GEMINI_API_BASE_URL=http://127.0.0.1:8787 gemini
OPENAI_BASE_URL=http://127.0.0.1:8787/openrouter/v1 <agent>

# Custom OpenAI/Anthropic-compatible upstream (Ollama, vLLM, LiteLLM, etc.)
cachelens proxy --custom-upstream http://127.0.0.1:11434
OPENAI_BASE_URL=http://127.0.0.1:8787/custom/v1 <agent>
# Or override upstream per-request via HTTP header: x-cachelens-upstream: https://your-endpoint.example
```

```powershell
# Windows (PowerShell)
$env:ANTHROPIC_BASE_URL="http://127.0.0.1:8787"; claude
$env:OPENAI_BASE_URL="http://127.0.0.1:8787/v1"; codex
$env:GEMINI_API_BASE_URL="http://127.0.0.1:8787"; gemini
$env:OPENAI_BASE_URL="http://127.0.0.1:8787/openrouter/v1"
```

### 4b. Or import / watch local Antigravity sessions
```bash
cargo run -p cachelens-cli -- import-antigravity
# Or auto-watch Antigravity transcripts in the Desktop App:
cargo run -p cachelens-app -- --watch-antigravity
```

### 5. Inspect, summarize & export recorded sessions via CLI
```bash
cargo run -p cachelens-cli -- sessions
cargo run -p cachelens-cli -- stats [--json]
cargo run -p cachelens-cli -- report
cargo run -p cachelens-cli -- diff
cargo run -p cachelens-cli -- whatif
cargo run -p cachelens-cli -- export --format markdown --output session-report.md
cargo run -p cachelens-cli -- export --format json --output session-report.json
cargo run -p cachelens-cli -- delete --session <SESSION_ID>   # or --all
```

## Documentation
- [Product & Monetization Spec](docs/SPEC.md)
- [Technical Architecture](docs/ARCHITECTURE.md)

## License
Apache-2.0
