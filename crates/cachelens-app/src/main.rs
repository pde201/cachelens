use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cachelens_core::{
    default_antigravity_brain_dir, default_db_path, export_session_json, export_session_markdown,
    generate_recommendations, run_proxy_with_ready, seed_demo_session, simulate_what_if,
    sync_antigravity_dir, user_home_dir, CacheMissRecord, ProxyConfig, Recommendation,
    SessionSummary, Store, StoreFingerprint, TurnEvent, TurnRecord, UsageMetrics, WhatIfEstimate,
};
use clap::{Parser, ValueEnum};
use gpui::{
    px, size, App, AppContext, Bounds, ClipboardItem, Context, FocusHandle, QuitMode, ScrollHandle,
    ScrollStrategy, TitlebarOptions, UniformListScrollHandle, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

mod ui;

#[derive(Parser, Debug)]
#[command(
    name = "cachelens-app",
    version,
    about = "Pure Rust GPUI desktop debugger for CacheLens."
)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:8787")]
    bind: String,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    max_session_usd: Option<f64>,
    #[arg(long, default_value_t = false)]
    no_proxy: bool,
    /// Strip raw prompt text and diff snippets before persisting to SQLite.
    #[arg(long, default_value_t = false)]
    redact_prompts: bool,
    /// Deterministically sort tool schemas before forwarding to prevent MCP cache busts.
    #[arg(long, default_value_t = false)]
    sort_tools: bool,
    /// Periodically import new turns from local Antigravity transcripts.
    #[arg(long, default_value_t = false)]
    watch_antigravity: bool,
    /// Custom OpenRouter upstream base URL.
    #[arg(long, default_value = "https://openrouter.ai")]
    openrouter_upstream: String,
    /// Custom OpenAI-compatible or Anthropic-compatible upstream base URL (for `/custom/...` routes).
    #[arg(long)]
    custom_upstream: Option<String>,
    /// Initial tab to display on startup.
    #[arg(long, value_enum, default_value_t = ActiveTab::Overview)]
    tab: ActiveTab,
}

#[derive(Debug, Clone)]
enum ProxyStatus {
    Starting,
    Listening(String),
    ExternalOnly(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ActiveTab {
    #[value(name = "turns")]
    Overview,
    #[value(name = "diffs")]
    Diffs,
    #[value(name = "whatif")]
    WhatIf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    SessionsToggle,
    TabTurns,
    TabDiffs,
    TabWhatIf,
    ConnectionSettings,
    SyncAntigravity,
    LoadDemo,
    ExportReport,
    DeleteSession,
}

struct SnapshotData {
    fingerprint: StoreFingerprint,
    sessions: Vec<SessionSummary>,
    selected_session_id: Option<String>,
    turns: Vec<TurnRecord>,
    misses: Vec<CacheMissRecord>,
    what_if: Vec<WhatIfEstimate>,
    recommendations: Vec<Recommendation>,
}

fn compute_what_if(turns: &[TurnRecord]) -> Vec<WhatIfEstimate> {
    let mut totals = UsageMetrics::default();
    let mut actual_usd = 0.0;
    for t in turns {
        totals.accumulate(t.usage);
        actual_usd += t.cost.total_usd;
    }
    let mut estimates = simulate_what_if(
        actual_usd,
        &totals,
        &[
            "claude-sonnet-4",
            "claude-haiku-4",
            "gpt-4.1",
            "gpt-4.1-mini",
            "gpt-4o-mini",
        ],
    );
    estimates.sort_by(|a, b| a.estimated_usd.total_cmp(&b.estimated_usd));
    estimates
}

fn load_snapshot(
    store: &Store,
    preferred_session_id: Option<&str>,
) -> anyhow::Result<SnapshotData> {
    let fingerprint = store.fingerprint()?;
    let sessions = store.list_sessions()?;
    let selected_session_id = preferred_session_id
        .filter(|sid| sessions.iter().any(|s| s.id == *sid))
        .map(ToOwned::to_owned)
        .or_else(|| sessions.first().map(|s| s.id.clone()));

    let (turns, misses, what_if, recommendations) = if let Some(ref sid) = selected_session_id {
        let turns = store.get_session_turns(sid)?;
        let misses = store.get_session_misses(sid)?;
        let what_if = compute_what_if(&turns);
        let recommendations = generate_recommendations(&turns, &misses);
        (turns, misses, what_if, recommendations)
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };

    Ok(SnapshotData {
        fingerprint,
        sessions,
        selected_session_id,
        turns,
        misses,
        what_if,
        recommendations,
    })
}

struct CacheLensApp {
    store: Store,
    bind_addr: String,
    custom_upstream: Option<String>,
    redact_prompts: bool,
    proxy_status: Arc<Mutex<ProxyStatus>>,
    proxy_generation: Arc<AtomicU64>,
    last_proxy_gen: u64,
    last_fingerprint: Option<StoreFingerprint>,
    refresh_in_flight: bool,
    sessions: Vec<SessionSummary>,
    selected_session_id: Option<String>,
    turns: Vec<TurnRecord>,
    selected_turn_index: Option<u32>,
    misses: Vec<CacheMissRecord>,
    what_if: Vec<WhatIfEstimate>,
    recommendations: Vec<Recommendation>,
    active_tab: ActiveTab,
    status_notice: Option<String>,
    focus: FocusHandle,
    turn_scroll: UniformListScrollHandle,
    diff_scroll: ScrollHandle,
    show_connection: bool,
    show_export: bool,
    show_sessions: bool,
    confirm_delete: bool,
    keyboard_focus: Option<FocusTarget>,
}

impl CacheLensApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        store: Store,
        bind_addr: String,
        custom_upstream: Option<String>,
        redact_prompts: bool,
        watch_antigravity: bool,
        initial_tab: ActiveTab,
        proxy_status: Arc<Mutex<ProxyStatus>>,
        proxy_generation: Arc<AtomicU64>,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_gen = proxy_generation.load(Ordering::Relaxed);
        let mut app = Self {
            store,
            bind_addr,
            custom_upstream,
            redact_prompts,
            proxy_status,
            proxy_generation,
            last_proxy_gen: initial_gen,
            last_fingerprint: None,
            refresh_in_flight: false,
            sessions: Vec::new(),
            selected_session_id: None,
            turns: Vec::new(),
            selected_turn_index: None,
            misses: Vec::new(),
            what_if: Vec::new(),
            recommendations: Vec::new(),
            active_tab: initial_tab,
            status_notice: None,
            focus: cx.focus_handle(),
            turn_scroll: UniformListScrollHandle::new(),
            diff_scroll: ScrollHandle::new(),
            show_connection: false,
            show_export: false,
            show_sessions: false,
            confirm_delete: false,
            keyboard_focus: None,
        };
        app.refresh_data_sync();

        // Check proxy status/event generation every 250ms, SQLite fingerprint every 750ms,
        // and optional Antigravity transcript sync every 2.25s off the UI thread.
        cx.spawn(async move |this, cx| {
            let mut ticks: u8 = 0;
            let mut agy_ticks: u8 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                ticks = (ticks + 1) % 3;
                agy_ticks = (agy_ticks + 1) % 9;
                let check_db = ticks == 0;
                let sync_agy = watch_antigravity && agy_ticks == 0;

                let state_probe = this.update(cx, |app, _cx| {
                    if app.refresh_in_flight {
                        return None;
                    }
                    let cur_gen = app.proxy_generation.load(Ordering::Relaxed);
                    let gen_changed = cur_gen != app.last_proxy_gen;
                    if !check_db && !gen_changed && !sync_agy {
                        return None;
                    }
                    app.refresh_in_flight = true;
                    Some((
                        app.store.clone(),
                        app.selected_session_id.clone(),
                        app.last_fingerprint.clone(),
                        cur_gen,
                        gen_changed,
                        sync_agy,
                        app.redact_prompts,
                    ))
                });

                let Ok(Some((
                    store,
                    selected_id,
                    prev_fp,
                    cur_gen,
                    gen_changed,
                    sync_agy,
                    redact,
                ))) = state_probe
                else {
                    if state_probe.is_err() {
                        break;
                    }
                    continue;
                };

                let bg_result = cx
                    .background_executor()
                    .spawn(async move {
                        if sync_agy {
                            if let Some(dir) = default_antigravity_brain_dir() {
                                let _ = sync_antigravity_dir(&store, &dir, 10, redact);
                            }
                        }
                        let fp = store.fingerprint()?;
                        if prev_fp.as_ref() == Some(&fp) {
                            return Ok::<Option<SnapshotData>, anyhow::Error>(None);
                        }
                        load_snapshot(&store, selected_id.as_deref()).map(Some)
                    })
                    .await;

                let res = this.update(cx, |app, cx| {
                    app.refresh_in_flight = false;
                    app.last_proxy_gen = cur_gen;
                    match bg_result {
                        Ok(Some(snapshot)) => {
                            app.apply_snapshot(snapshot);
                            cx.notify();
                        }
                        Ok(None) => {
                            if gen_changed {
                                cx.notify();
                            }
                        }
                        Err(err) => {
                            app.status_notice = Some(format!("SQLite refresh failed: {err}"));
                            cx.notify();
                        }
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        app
    }

    fn apply_snapshot(&mut self, snapshot: SnapshotData) {
        let session_changed = self.selected_session_id != snapshot.selected_session_id;
        self.last_fingerprint = Some(snapshot.fingerprint);
        self.sessions = snapshot.sessions;
        self.selected_session_id = snapshot.selected_session_id;
        self.turns = snapshot.turns;
        self.misses = snapshot.misses;
        self.what_if = snapshot.what_if;
        self.recommendations = snapshot.recommendations;

        if session_changed
            || !self
                .turns
                .iter()
                .any(|t| Some(t.turn_index) == self.selected_turn_index)
        {
            self.selected_turn_index = self.turns.last().map(|t| t.turn_index);
            if let Some(index) = self.turns.len().checked_sub(1) {
                self.turn_scroll
                    .scroll_to_item(index, ScrollStrategy::Bottom);
            }
            self.diff_scroll.scroll_to_top_of_item(0);
        }
    }

    fn refresh_data_sync(&mut self) {
        match load_snapshot(&self.store, self.selected_session_id.as_deref()) {
            Ok(snapshot) => self.apply_snapshot(snapshot),
            Err(err) => {
                self.status_notice = Some(format!("SQLite read failed: {err}"));
            }
        }
    }

    fn select_session(&mut self, sid: String, cx: &mut Context<Self>) {
        self.show_sessions = false;
        self.show_export = false;
        self.confirm_delete = false;
        self.keyboard_focus = None;
        self.status_notice = None;
        self.selected_session_id = Some(sid);
        self.selected_turn_index = None;
        self.refresh_data_sync();
        cx.notify();
    }

    fn select_turn(&mut self, turn_index: u32, cx: &mut Context<Self>) {
        self.selected_turn_index = Some(turn_index);
        self.keyboard_focus = None;
        cx.notify();
    }

    fn load_demo_session(&mut self, cx: &mut Context<Self>) {
        let id = format!("demo-{}", &Uuid::new_v4().to_string()[..6]);
        match seed_demo_session(&self.store, &id) {
            Ok(()) => {
                self.selected_session_id = Some(id);
                self.selected_turn_index = None;
                self.show_sessions = false;
                self.show_export = false;
                self.confirm_delete = false;
                self.status_notice = None;
                self.active_tab = ActiveTab::Overview;
                self.last_fingerprint = None;
                self.refresh_data_sync();
            }
            Err(err) => {
                self.status_notice = Some(format!("Demo seed failed: {err}"));
            }
        }
        cx.notify();
    }

    fn sync_antigravity(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = false;
        let Some(dir) = default_antigravity_brain_dir() else {
            self.status_notice = Some("No Antigravity brain directory found".into());
            cx.notify();
            return;
        };
        match sync_antigravity_dir(&self.store, &dir, 10, self.redact_prompts) {
            Ok(summary) => {
                self.last_fingerprint = None;
                self.refresh_data_sync();
                self.status_notice = Some(if summary.turns_added > 0 {
                    format!(
                        "Synced {} turns ({} sessions)",
                        summary.turns_added, summary.sessions_imported
                    )
                } else {
                    "Antigravity up to date".into()
                });
            }
            Err(err) => {
                self.status_notice = Some(format!("Antigravity sync failed: {err}"));
            }
        }
        cx.notify();
    }

    fn delete_selected_session(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.selected_session_id.clone() else {
            return;
        };
        match self.store.delete_session(&sid) {
            Ok(()) => {
                self.selected_session_id = None;
                self.selected_turn_index = None;
                self.show_export = false;
                self.confirm_delete = false;
                self.last_fingerprint = None;
                self.status_notice = Some(format!("Deleted {sid}"));
                self.refresh_data_sync();
            }
            Err(err) => {
                self.confirm_delete = false;
                self.status_notice = Some(format!("Delete failed: {err}"));
            }
        }
        cx.notify();
    }

    fn copy_export_report(&mut self, json: bool, cx: &mut Context<Self>) {
        let Some(sid) = self.selected_session_id.clone() else {
            return;
        };
        let rendered = if json {
            export_session_json(&self.store, &sid)
        } else {
            export_session_markdown(&self.store, &sid)
        };
        match rendered {
            Ok(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.show_export = false;
                self.status_notice = Some(if json {
                    "JSON report copied".into()
                } else {
                    "Markdown report copied".into()
                });
            }
            Err(err) => {
                self.status_notice = Some(format!("Export failed: {err}"));
            }
        }
        cx.notify();
    }

    fn save_export_report(&mut self, json: bool, cx: &mut Context<Self>) {
        let Some(sid) = self.selected_session_id.clone() else {
            return;
        };
        let rendered = if json {
            export_session_json(&self.store, &sid)
        } else {
            export_session_markdown(&self.store, &sid)
        };
        let text = match rendered {
            Ok(t) => t,
            Err(err) => {
                self.status_notice = Some(format!("Export failed: {err}"));
                cx.notify();
                return;
            }
        };

        let safe_id: String = sid
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let ext = if json { "json" } else { "md" };
        let filename = format!("{safe_id}.{ext}");
        let export_dir = user_home_dir()
            .map(|h| h.join(".cachelens").join("exports"))
            .unwrap_or_else(|| PathBuf::from("cachelens-exports"));

        if let Err(err) = std::fs::create_dir_all(&export_dir) {
            self.status_notice = Some(format!("Export failed: {err}"));
            cx.notify();
            return;
        }
        let target_path = export_dir.join(&filename);
        match std::fs::write(&target_path, text) {
            Ok(()) => {
                self.show_export = false;
                self.status_notice = Some(format!("Saved {filename}"));
            }
            Err(err) => {
                self.status_notice = Some(format!("Export failed: {err}"));
            }
        }
        cx.notify();
    }

    fn current_turn(&self) -> Option<&TurnRecord> {
        let idx = self.selected_turn_index?;
        self.turns
            .iter()
            .find(|t| t.turn_index == idx)
            .or_else(|| self.turns.last())
    }

    fn session_totals(&self) -> (f64, Option<f64>, f64, f64) {
        let mut total_usd = 0.0;
        let mut saved_usd = 0.0;
        let mut usage = UsageMetrics::default();
        for t in &self.turns {
            total_usd += t.cost.total_usd;
            saved_usd += t.cost.cache_savings_usd;
            usage.accumulate(t.usage);
        }
        // An empty floating-point sum can format as "-0.0000".
        let wasted_usd = self.misses.iter().fold(0.0, |sum, m| sum + m.wasted_usd);
        let prompt_tokens = usage.total_prompt_tokens();
        let hit_pct = (prompt_tokens > 0)
            .then(|| usage.cache_read_tokens as f64 / prompt_tokens as f64 * 100.0);
        (total_usd, hit_pct, saved_usd, wasted_usd)
    }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let db_path = args.db.unwrap_or_else(default_db_path);
    let store = Store::open(&db_path)?;

    if store.list_sessions()?.is_empty() {
        seed_demo_session(&store, "demo-claude-mcp")?;
    }

    let proxy_status = Arc::new(Mutex::new(if args.no_proxy {
        ProxyStatus::ExternalOnly("Viewer mode (--no-proxy)".to_string())
    } else {
        ProxyStatus::Starting
    }));

    let proxy_generation = Arc::new(AtomicU64::new(0));

    if !args.no_proxy {
        let status_ref = Arc::clone(&proxy_status);
        let gen_ref = Arc::clone(&proxy_generation);
        let bind_addr = args.bind.clone();
        let config = ProxyConfig {
            bind_addr: bind_addr.clone(),
            openrouter_upstream: args.openrouter_upstream.clone(),
            custom_upstream: args.custom_upstream.clone(),
            db_path: db_path.clone(),
            max_session_usd: args.max_session_usd,
            redact_prompts: args.redact_prompts,
            sort_tools: args.sort_tools,
            ..ProxyConfig::default()
        };

        std::thread::Builder::new()
            .name("cachelens-proxy".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Runtime::new() {
                    Ok(rt) => rt,
                    Err(err) => {
                        if let Ok(mut guard) = status_ref.lock() {
                            *guard = ProxyStatus::ExternalOnly(format!("Tokio error: {err}"));
                        }
                        gen_ref.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                };
                rt.block_on(async move {
                    let (ready_tx, ready_rx) = oneshot::channel::<std::net::SocketAddr>();
                    let (tx, mut rx) = broadcast::channel::<TurnEvent>(128);

                    let status_for_ready = Arc::clone(&status_ref);
                    let gen_for_ready = Arc::clone(&gen_ref);
                    tokio::spawn(async move {
                        if let Ok(addr) = ready_rx.await {
                            if let Ok(mut guard) = status_for_ready.lock() {
                                *guard = ProxyStatus::Listening(addr.to_string());
                            }
                            gen_for_ready.fetch_add(1, Ordering::Relaxed);
                        }
                        while rx.recv().await.is_ok() {
                            gen_for_ready.fetch_add(1, Ordering::Relaxed);
                        }
                    });

                    if let Err(err) = run_proxy_with_ready(config, Some(tx), Some(ready_tx)).await {
                        if let Ok(mut guard) = status_ref.lock() {
                            *guard = ProxyStatus::ExternalOnly(format!("Tailing DB ({err})"));
                        }
                        gen_ref.fetch_add(1, Ordering::Relaxed);
                    }
                });
            })?;
    }

    let bind_for_ui = args.bind;
    let custom_upstream_for_ui = args.custom_upstream;
    let redact_prompts = args.redact_prompts;
    let watch_antigravity = args.watch_antigravity;
    let initial_tab = args.tab;
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let store = store.clone();
            let proxy_status = Arc::clone(&proxy_status);
            let proxy_generation = Arc::clone(&proxy_generation);
            let bind_for_ui = bind_for_ui.clone();
            let custom_upstream_for_ui = custom_upstream_for_ui.clone();

            // Defer window creation by one tick so `gpui_ce_macos::did_finish_launching`
            // drops its `MacPlatformState` mutex guard before `open_window` re-acquires it.
            cx.spawn(async move |cx| {
                cx.update(|cx| {
                    let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            window_min_size: Some(size(px(680.0), px(500.0))),
                            app_owns_titlebar_drag: cfg!(target_os = "macos"),
                            app_id: Some("dev.cachelens.app".to_string()),
                            titlebar: window_titlebar_options(),
                            ..Default::default()
                        },
                        move |window, cx| {
                            cx.new(|cx| {
                                let app = CacheLensApp::new(
                                    store,
                                    bind_for_ui,
                                    custom_upstream_for_ui,
                                    redact_prompts,
                                    watch_antigravity,
                                    initial_tab,
                                    proxy_status,
                                    proxy_generation,
                                    cx,
                                );
                                window.focus(&app.focus, cx);
                                app
                            })
                        },
                    )
                    .expect("failed to open CacheLens window");
                    cx.activate(true);
                });
            })
            .detach();
        });

    Ok(())
}

fn window_titlebar_options() -> Option<TitlebarOptions> {
    #[cfg(target_os = "macos")]
    {
        Some(TitlebarOptions {
            title: Some("CacheLens".into()),
            appears_transparent: true,
            traffic_light_position: Some(gpui::point(px(14.0), px(16.0))),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(TitlebarOptions {
            title: Some("CacheLens".into()),
            appears_transparent: false,
            traffic_light_position: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_tab_flag_defaults_to_turns_and_parses_all_tabs() {
        let default_args = Args::try_parse_from(["cachelens-app"]).unwrap();
        assert_eq!(default_args.tab, ActiveTab::Overview);

        let diffs_args = Args::try_parse_from(["cachelens-app", "--tab", "diffs"]).unwrap();
        assert_eq!(diffs_args.tab, ActiveTab::Diffs);

        let whatif_args = Args::try_parse_from(["cachelens-app", "--tab", "whatif"]).unwrap();
        assert_eq!(whatif_args.tab, ActiveTab::WhatIf);
    }
}
