pub mod advisor;
pub mod antigravity;
pub mod bloat;
pub mod cache_diff;
pub mod config;
pub mod demo;
pub mod export;
pub mod pricing;
pub mod provider;
pub mod proxy;
pub mod stats;
pub mod store;

pub use advisor::{generate_recommendations, Recommendation};
pub use antigravity::{
    default_antigravity_brain_dir, import_antigravity_transcript, sync_antigravity_dir,
    AntigravityImportSummary,
};

pub use bloat::{analyze_bloat, BloatBreakdown, BloatOffender};
pub use cache_diff::{
    analyze_prefix_diff, canonicalize_json, redact_secrets, redact_segments, CacheDiffReport,
    CacheMissCause, PrefixSegment, SegmentKind,
};
pub use config::{default_db_path, user_home_dir, ProxyConfig};
pub use demo::seed_demo_session;
pub use export::{
    build_session_export, export_session_json, export_session_markdown, ExportTotals, SessionExport,
};
pub use pricing::{
    calculate_cost_usd, lookup_pricing, lookup_pricing_status, simulate_what_if, CostBreakdown,
    ModelPricing, UsageMetrics, WhatIfEstimate,
};
pub use provider::{
    detect_provider, parse_request, parse_response_usage, resolve_route, sort_tools_in_request,
    ParsedRequest, Provider, SseUsageTap,
};
pub use proxy::{build_router, run_proxy, run_proxy_with_ready, ProxyState, TurnEvent};
pub use stats::{GlobalStats, MissCauseStats, ModelStats, ProviderStats};
pub use store::{
    BudgetEventRecord, CacheMissRecord, SessionSummary, Store, StoreFingerprint, TurnRecord,
};
