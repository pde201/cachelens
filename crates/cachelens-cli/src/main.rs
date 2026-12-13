use std::path::PathBuf;

use anyhow::{bail, Result};
use cachelens_core::{
    default_antigravity_brain_dir, default_db_path, export_session_json, export_session_markdown,
    generate_recommendations, import_antigravity_transcript, run_proxy, seed_demo_session,
    simulate_what_if, sync_antigravity_dir, ProxyConfig, Store, TurnEvent, UsageMetrics,
};
use clap::{Parser, Subcommand, ValueEnum};
use tokio::sync::broadcast;

#[derive(Parser, Debug)]
#[command(
    name = "cachelens",
    version,
    about = "Proxyman for LLMs — local-first token, cost, and prompt-cache debugger."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    #[value(name = "markdown", alias = "md")]
    Markdown,
    Json,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the local transparent HTTP/SSE proxy and live-tail turns.
    Proxy {
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        #[arg(long)]
        db: Option<PathBuf>,
        #[arg(long, default_value = "https://api.anthropic.com")]
        anthropic_upstream: String,
        #[arg(long, default_value = "https://api.openai.com")]
        openai_upstream: String,
        #[arg(long, default_value = "https://generativelanguage.googleapis.com")]
        gemini_upstream: String,
        #[arg(long, default_value = "https://openrouter.ai")]
        openrouter_upstream: String,
        #[arg(long)]
        custom_upstream: Option<String>,
        #[arg(long)]
        max_session_usd: Option<f64>,
        #[arg(long)]
        max_turns: Option<u32>,
        #[arg(long)]
        session: Option<String>,
        /// Strip raw prompt text and diff snippets before persisting to SQLite.
        #[arg(long, default_value_t = false)]
        redact_prompts: bool,
        /// Deterministically sort tool schemas before forwarding to prevent MCP cache busts.
        #[arg(long, default_value_t = false)]
        sort_tools: bool,
    },
    /// Run a self-contained 4-turn Claude Code + MCP simulation (no API key needed).
    Demo,
    /// List recorded sessions in the local SQLite store.
    Sessions {
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Print cost breakdown, cache hit ratio, and top token bloat offenders.
    Report {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Print detected prompt-cache miss diffs with exact before/after snippets.
    Diff {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Compare actual session spend against cheaper model tiers.
    Whatif {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Delete a specific session or purge all recorded sessions from SQLite.
    Delete {
        #[arg(long)]
        session: Option<String>,
        #[arg(long, default_value_t = false)]
        all: bool,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Export a session report as Markdown or JSON (stdout or --output file).
    Export {
        #[arg(long)]
        session: Option<String>,
        #[arg(long, value_enum, default_value_t = ExportFormat::Markdown)]
        format: ExportFormat,
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Import Antigravity local transcript.jsonl sessions into CacheLens SQLite.
    ImportAntigravity {
        /// Optional path to a specific transcript.jsonl or brain directory.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Maximum number of recent Antigravity sessions to scan when importing a brain directory.
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Strip raw prompt snippets before storing cache-drop records.
        #[arg(long, default_value_t = false)]
        redact_prompts: bool,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Aggregate token spend, cache savings, and top miss causes across all recorded sessions.
    Stats {
        /// Output machine-readable JSON instead of formatted tables.
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Maximum number of top models and sessions to display.
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "cachelens_core=warn,cachelens=info".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Proxy {
            bind,
            db,
            anthropic_upstream,
            openai_upstream,
            gemini_upstream,
            openrouter_upstream,
            custom_upstream,
            max_session_usd,
            max_turns,
            session,
            redact_prompts,
            sort_tools,
        } => {
            let db_path = db.unwrap_or_else(default_db_path);
            let config = ProxyConfig {
                bind_addr: bind.clone(),
                anthropic_upstream,
                openai_upstream,
                gemini_upstream,
                openrouter_upstream,
                custom_upstream,
                db_path: db_path.clone(),
                max_session_usd,
                max_session_turns: max_turns,
                session_id: session,
                redact_prompts,
                sort_tools,
            };

            print_proxy_banner(&config);

            let (tx, mut rx) = broadcast::channel::<TurnEvent>(128);
            tokio::spawn(async move {
                while let Ok(evt) = rx.recv().await {
                    print_live_event(&evt);
                }
            });

            tokio::select! {
                res = run_proxy(config, Some(tx)) => res?,
                _ = tokio::signal::ctrl_c() => {
                    println!("\nCacheLens proxy stopped cleanly.");
                }
            }
        }
        Commands::Demo => run_demo()?,
        Commands::Sessions { db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            print_sessions(&store)?;
        }
        Commands::Report { session, db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            let sid = resolve_session(&store, session)?;
            print_report(&store, &sid)?;
        }
        Commands::Diff { session, db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            let sid = resolve_session(&store, session)?;
            print_diffs(&store, &sid)?;
        }
        Commands::Whatif { session, db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            let sid = resolve_session(&store, session)?;
            print_whatif(&store, &sid)?;
        }
        Commands::Delete { session, all, db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            if all {
                store.clear_all_sessions()?;
                println!("Cleared all recorded sessions.");
            } else if let Some(sid) = session {
                store.delete_session(&sid)?;
                println!("Deleted session '{sid}'.");
            } else {
                bail!("Specify either --session <ID> or --all.");
            }
        }
        Commands::Export {
            session,
            format,
            output,
            db,
        } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            let sid = resolve_session(&store, session)?;
            let content = match format {
                ExportFormat::Markdown => export_session_markdown(&store, &sid)?,
                ExportFormat::Json => export_session_json(&store, &sid)?,
            };
            if let Some(path) = output {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                std::fs::write(&path, &content)?;
                println!("Exported session '{sid}' to {}", path.display());
            } else {
                print!("{content}");
                if !content.ends_with('\n') {
                    println!();
                }
            }
        }
        Commands::ImportAntigravity {
            path,
            limit,
            redact_prompts,
            db,
        } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            let target = match path {
                Some(p) => p,
                None => match default_antigravity_brain_dir() {
                    Some(dir) => dir,
                    None => bail!(
                        "Could not find Antigravity brain directory. Pass --path <transcript.jsonl|brain_dir>."
                    ),
                },
            };
            if target.is_file() {
                let (turns_added, misses_detected) =
                    import_antigravity_transcript(&store, &target, None, redact_prompts)?;
                println!(
                    "Imported {}: {} new turns, {} cache drops detected.",
                    target.display(),
                    turns_added,
                    misses_detected
                );
            } else {
                let summary = sync_antigravity_dir(&store, &target, limit, redact_prompts)?;
                println!(
                    "Synced {}: {} sessions scanned, {} sessions updated, {} turns added, {} cache drops detected.",
                    target.display(),
                    summary.sessions_scanned,
                    summary.sessions_imported,
                    summary.turns_added,
                    summary.misses_detected
                );
            }
        }
        Commands::Stats { json, top, db } => {
            let store = Store::open(&db.unwrap_or_else(default_db_path))?;
            print_stats(&store, top, json)?;
        }
    }

    Ok(())
}

fn resolve_session(store: &Store, explicit: Option<String>) -> Result<String> {
    if let Some(s) = explicit {
        return Ok(s);
    }
    match store.latest_session_id()? {
        Some(s) => Ok(s),
        None => bail!("No sessions recorded yet. Run `cachelens demo` or `cachelens proxy` first."),
    }
}

fn print_proxy_banner(config: &ProxyConfig) {
    println!("==================================================================");
    println!(
        "  CacheLens v{} — Local LLM Token & Prompt-Cache Debugger",
        env!("CARGO_PKG_VERSION")
    );
    println!("==================================================================");
    println!("  Listening : http://{}", config.bind_addr);
    println!("  SQLite DB : {}", config.db_path.display());
    if let Some(usd) = config.max_session_usd {
        println!("  Kill-Switch: ${usd:.2} max session spend");
    }
    if let Some(turns) = config.max_session_turns {
        println!("  Turn Cap   : {turns} max turns");
    }
    if config.sort_tools {
        println!("  CacheShield: --sort-tools enabled (deterministic tool ordering)");
    }
    println!();
    println!("  Point your coding agent or SDK here:");
    println!("    ANTHROPIC_BASE_URL=http://{} claude", config.bind_addr);
    println!("    OPENAI_BASE_URL=http://{}/v1 codex", config.bind_addr);
    println!("    GEMINI_API_BASE_URL=http://{} gemini", config.bind_addr);
    println!(
        "    OPENAI_BASE_URL=http://{}/openrouter/v1 ...  (-> {})",
        config.bind_addr, config.openrouter_upstream
    );
    if let Some(custom) = &config.custom_upstream {
        println!(
            "    OPENAI_BASE_URL=http://{}/custom/v1 ...      (-> {})",
            config.bind_addr, custom
        );
    }
    println!("==================================================================");
    println!("Waiting for turns (Ctrl+C to stop)...\n");
}

fn print_live_event(evt: &TurnEvent) {
    match evt {
        TurnEvent::Completed {
            session_id,
            turn_index,
            provider,
            model,
            usage,
            cost,
            bloat,
            cache_diff,
        } => {
            println!(
                "[turn #{turn_index} | {session_id}] {provider}/{model} | cost=${:.4} | hit={:.1}% (saved ${:.4}) | in={} read={} write={} out={}",
                cost.total_usd,
                cost.cache_hit_ratio * 100.0,
                cost.cache_savings_usd,
                usage.input_tokens,
                usage.cache_read_tokens,
                usage.cache_write_tokens,
                usage.output_tokens,
            );
            if let Some(top) = bloat.top_offenders.first() {
                println!(
                    "    top bloat: {} (~{} tok, {:.1}% of prompt)",
                    top.label, top.est_tokens, top.pct_of_prompt
                );
            }
            if let Some(diff) = cache_diff {
                let (before, after) = diff.cause.snippets();
                println!(
                    "  ! CACHE BUST: {} | wasted ~{} tok (${:.4})",
                    diff.cause.summary(),
                    diff.estimated_wasted_tokens,
                    diff.estimated_wasted_usd
                );
                if !before.is_empty() || !after.is_empty() {
                    println!("      before: {before}");
                    println!("      after : {after}");
                }
            }
        }
        TurnEvent::BudgetBlocked {
            session_id, reason, ..
        } => {
            println!("  [KILL-SWITCH | {session_id}] BLOCKED upstream call: {reason}");
        }
    }
}

fn print_sessions(store: &Store) -> Result<()> {
    let sessions = store.list_sessions()?;
    if sessions.is_empty() {
        println!("No sessions recorded yet.");
        return Ok(());
    }
    println!(
        "{:<18} {:<10} {:>6} {:>12} {:>14} CREATED",
        "SESSION ID", "PROVIDER", "TURNS", "SPEND (USD)", "WASTED (USD)"
    );
    println!("{}", "-".repeat(82));
    for s in sessions {
        println!(
            "{:<18} {:<10} {:>6} {:>11.4} {:>13.4} {}",
            s.id, s.provider, s.total_turns, s.total_cost_usd, s.total_wasted_usd, s.created_at
        );
    }
    Ok(())
}

fn print_report(store: &Store, session_id: &str) -> Result<()> {
    let turns = store.get_session_turns(session_id)?;
    if turns.is_empty() {
        bail!("Session '{session_id}' has no recorded turns.");
    }

    let mut total_usage = UsageMetrics::default();
    let mut total_cost = 0.0f64;
    let mut total_saved = 0.0f64;

    println!("==================================================================");
    println!("  Session Report: {session_id}");
    println!("==================================================================");
    println!(
        "{:<6} {:<24} {:>10} {:>10} {:>9} {:>9}",
        "TURN", "MODEL", "CACHE READ", "UNCACHED", "HIT %", "COST"
    );
    println!("{}", "-".repeat(74));

    for t in &turns {
        total_usage.accumulate(t.usage);
        total_cost += t.cost.total_usd;
        total_saved += t.cost.cache_savings_usd;
        println!(
            "#{:<5} {:<24} {:>10} {:>10} {:>8.1}% ${:>8.4}",
            t.turn_index,
            truncate(&t.model, 24),
            t.usage.cache_read_tokens,
            t.usage.input_tokens,
            t.cost.cache_hit_ratio * 100.0,
            t.cost.total_usd
        );
    }

    let overall_prompt = total_usage.total_prompt_tokens();
    let overall_hit = if overall_prompt > 0 {
        (total_usage.cache_read_tokens as f64 / overall_prompt as f64) * 100.0
    } else {
        0.0
    };

    let misses = store.get_session_misses(session_id)?;
    let total_wasted: f64 = misses.iter().map(|m| m.wasted_usd).sum();

    println!("{}", "-".repeat(74));
    println!(
        "Total Spend: ${total_cost:.4} | Cache Saved: ${total_saved:.4} | Wasted on Misses: ${total_wasted:.4} | Overall Hit: {overall_hit:.1}%"
    );

    if let Some(last) = turns.last() {
        let b = &last.bloat;
        println!(
            "\nLatest Turn Prompt Composition (~{} est tokens):",
            b.total_chars.div_ceil(4)
        );
        println!(
            "  Tools: ~{} tok | System: ~{} tok | History: ~{} tok | Tool Results: ~{} tok",
            b.tools_chars.div_ceil(4),
            b.system_chars.div_ceil(4),
            b.history_chars.div_ceil(4),
            b.tool_results_chars.div_ceil(4),
        );
        if !b.top_offenders.is_empty() {
            println!("\nTop Token Bloat Offenders (Latest Turn):");
            for (idx, off) in b.top_offenders.iter().enumerate() {
                println!(
                    "  {}. [{}] {} — ~{} tokens ({:.1}% of prompt)",
                    idx + 1,
                    off.kind,
                    off.label,
                    off.est_tokens,
                    off.pct_of_prompt
                );
            }
        }
    }

    let recs = generate_recommendations(&turns, &misses);
    if !recs.is_empty() {
        println!("\nActionable Fixes:");
        for (idx, rec) in recs.iter().enumerate() {
            if rec.estimated_savings_usd > 0.0 {
                println!(
                    "  {}. {} (save ~${:.4}) — {}",
                    idx + 1,
                    rec.title,
                    rec.estimated_savings_usd,
                    rec.detail
                );
            } else {
                println!("  {}. {} — {}", idx + 1, rec.title, rec.detail);
            }
        }
    }

    Ok(())
}

fn print_stats(store: &Store, top: usize, json: bool) -> Result<()> {
    let stats = store.global_stats(top)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&stats)?);
        return Ok(());
    }
    if stats.total_sessions == 0 {
        println!("No sessions recorded yet.");
        return Ok(());
    }

    println!("==================================================================");
    println!("  CacheLens Cross-Session Analytics");
    println!("==================================================================");
    println!(
        "Sessions: {} | Turns: {} | Total Spend: ${:.4} | Saved: ${:.4} | Wasted: ${:.4} | Read Hit: {:.1}%",
        stats.total_sessions,
        stats.total_turns,
        stats.total_cost_usd,
        stats.total_saved_usd,
        stats.total_wasted_usd,
        stats.overall_cache_read_ratio * 100.0
    );

    if !stats.by_provider.is_empty() {
        println!("\nBy Provider:");
        println!(
            "{:<14} {:>8} {:>8} {:>11} {:>11} {:>11} {:>8}",
            "PROVIDER", "SESSIONS", "TURNS", "SPEND", "SAVED", "WASTED", "HIT %"
        );
        println!("{}", "-".repeat(76));
        for p in &stats.by_provider {
            println!(
                "{:<14} {:>8} {:>8} ${:>10.4} ${:>10.4} ${:>10.4} {:>7.1}%",
                truncate(&p.provider, 14),
                p.sessions,
                p.turns,
                p.total_cost_usd,
                p.cache_saved_usd,
                p.wasted_usd,
                p.cache_read_ratio * 100.0
            );
        }
    }

    if !stats.by_model.is_empty() {
        println!("\nTop Models:");
        println!(
            "{:<30} {:>8} {:>12} {:>12} {:>8}",
            "MODEL", "TURNS", "SPEND", "SAVED", "HIT %"
        );
        println!("{}", "-".repeat(74));
        for m in stats.by_model.iter().take(top.max(1)) {
            println!(
                "{:<30} {:>8} ${:>11.4} ${:>11.4} {:>7.1}%",
                truncate(&m.model, 30),
                m.turns,
                m.total_cost_usd,
                m.cache_saved_usd,
                m.cache_read_ratio * 100.0
            );
        }
    }

    if !stats.by_miss_cause.is_empty() {
        println!("\nTop Cache-Miss Causes:");
        println!(
            "{:<26} {:>8} {:>14} {:>12}",
            "CAUSE", "COUNT", "WASTED TOK", "WASTED USD"
        );
        println!("{}", "-".repeat(64));
        for c in &stats.by_miss_cause {
            println!(
                "{:<26} {:>8} {:>14} ${:>11.4}",
                truncate(&c.cause_kind, 26),
                c.occurrences,
                c.wasted_tokens,
                c.wasted_usd
            );
        }
    }

    if !stats.top_sessions.is_empty() {
        println!("\nHighest-Spend Sessions:");
        println!(
            "{:<18} {:<12} {:>6} {:>12} {:>12}",
            "SESSION ID", "PROVIDER", "TURNS", "SPEND", "WASTED"
        );
        println!("{}", "-".repeat(64));
        for s in &stats.top_sessions {
            println!(
                "{:<18} {:<12} {:>6} ${:>11.4} ${:>11.4}",
                truncate(&s.id, 18),
                truncate(&s.provider, 12),
                s.total_turns,
                s.total_cost_usd,
                s.total_wasted_usd
            );
        }
    }
    Ok(())
}

fn print_diffs(store: &Store, session_id: &str) -> Result<()> {
    let misses = store.get_session_misses(session_id)?;
    println!("==================================================================");
    println!("  Prompt-Cache Miss Diffs: {session_id}");
    println!("==================================================================");
    if misses.is_empty() {
        println!("Zero prompt-cache invalidations detected.");
        return Ok(());
    }
    for m in misses {
        println!(
            "[Turn #{}] {} (wasted ~{} tok / ${:.4})",
            m.turn_index, m.summary, m.wasted_tokens, m.wasted_usd
        );
        if !m.before_snippet.is_empty() || !m.after_snippet.is_empty() {
            println!("  - before: {}", m.before_snippet);
            println!("  + after : {}", m.after_snippet);
        }
        println!();
    }
    Ok(())
}

fn print_whatif(store: &Store, session_id: &str) -> Result<()> {
    let turns = store.get_session_turns(session_id)?;
    if turns.is_empty() {
        bail!("Session '{session_id}' has no recorded turns.");
    }
    let mut totals = UsageMetrics::default();
    let mut actual_usd = 0.0f64;
    for t in &turns {
        totals.accumulate(t.usage);
        actual_usd += t.cost.total_usd;
    }

    let targets = [
        "claude-sonnet-4",
        "claude-haiku-4",
        "gpt-4.1",
        "gpt-4.1-mini",
        "gpt-4o-mini",
    ];
    let estimates = simulate_what_if(actual_usd, &totals, &targets);

    println!("==================================================================");
    println!("  What-If Model Tier Simulator: {session_id}");
    println!("==================================================================");
    println!("Actual Session Spend: ${actual_usd:.4}\n");
    println!(
        "{:<20} {:>14} {:>14} {:>12}",
        "TARGET MODEL", "EST. SPEND", "SAVINGS", "SAVINGS %"
    );
    println!("{}", "-".repeat(64));
    for e in estimates {
        println!(
            "{:<20} ${:>13.4} ${:>13.4} {:>11.1}%",
            e.target_model, e.estimated_usd, e.delta_usd, e.savings_pct
        );
    }
    Ok(())
}

fn run_demo() -> Result<()> {
    let store = Store::open_in_memory()?;
    let session_id = "demo-claude-mcp";
    seed_demo_session(&store, session_id)?;

    println!("Running CacheLens 4-Turn Claude Code + MCP Demo...\n");
    print_report(&store, session_id)?;
    println!();
    print_diffs(&store, session_id)?;
    print_whatif(&store, session_id)?;
    Ok(())
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}
