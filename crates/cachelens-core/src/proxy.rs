use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode};
use axum::Router;
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use crate::bloat::BloatBreakdown;
use crate::cache_diff::CacheDiffReport;
use crate::config::ProxyConfig;
use crate::pricing::{calculate_cost_usd, CostBreakdown, UsageMetrics};
use crate::provider::{
    parse_request_with_path, parse_response_usage, resolve_route, sort_tools_in_request,
    ParsedRequest, Provider, SseUsageTap,
};
use crate::store::Store;

/// Live event emitted after each proxied LLM turn (or budget block).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum TurnEvent {
    Completed {
        session_id: String,
        turn_index: u32,
        provider: String,
        model: String,
        usage: UsageMetrics,
        cost: CostBreakdown,
        bloat: BloatBreakdown,
        cache_diff: Option<CacheDiffReport>,
    },
    BudgetBlocked {
        session_id: String,
        reason: String,
        current_usd: f64,
        limit_usd: f64,
    },
}

/// Shared state for the Axum proxy server.
pub struct ProxyState {
    pub config: ProxyConfig,
    pub store: Store,
    pub client: reqwest::Client,
    pub default_session_id: String,
    pub event_tx: Option<broadcast::Sender<TurnEvent>>,
}

impl ProxyState {
    pub fn new(
        config: ProxyConfig,
        store: Store,
        event_tx: Option<broadcast::Sender<TurnEvent>>,
    ) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(300))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        let default_session_id = config
            .session_id
            .clone()
            .unwrap_or_else(|| format!("sess-{}", &Uuid::new_v4().to_string()[..8]));
        Ok(Arc::new(Self {
            config,
            store,
            client,
            default_session_id,
            event_tx,
        }))
    }
}

/// Builds the Axum router handling all LLM API paths via fallback forwarding.
pub fn build_router(state: Arc<ProxyState>) -> Router {
    Router::new().fallback(handle_proxy).with_state(state)
}

/// Starts the local HTTP/SSE proxy server on `config.bind_addr`.
pub async fn run_proxy(
    config: ProxyConfig,
    event_tx: Option<broadcast::Sender<TurnEvent>>,
) -> Result<()> {
    run_proxy_with_ready(config, event_tx, None).await
}

/// Starts the local HTTP/SSE proxy server and optionally signals its bound address once listening.
pub async fn run_proxy_with_ready(
    config: ProxyConfig,
    event_tx: Option<broadcast::Sender<TurnEvent>>,
    ready_tx: Option<oneshot::Sender<SocketAddr>>,
) -> Result<()> {
    let store = Store::open(&config.db_path)?;
    let bind_addr = config.bind_addr.clone();
    let state = ProxyState::new(config, store, event_tx)?;
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    if let Some(tx) = ready_tx {
        if let Ok(local_addr) = listener.local_addr() {
            let _ = tx.send(local_addr);
        }
    }
    axum::serve(listener, app).await?;
    Ok(())
}

async fn handle_proxy(State(state): State<Arc<ProxyState>>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let uri = parts.uri;
    let path_and_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    let (provider, forwarded_path_and_query) = resolve_route(path_and_query);
    let forwarded_path = forwarded_path_and_query
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();

    let session_id = parts
        .headers
        .get("x-cachelens-session")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| state.default_session_id.clone());

    // 1. Pre-flight budget / turn kill-switch before touching upstream.
    if method == Method::POST && provider != Provider::Unknown {
        if let Ok((turns_so_far, usd_so_far)) = state.store.get_session_totals(&session_id) {
            if let Some(max_usd) = state.config.max_session_usd {
                if usd_so_far >= max_usd {
                    let reason = format!(
                        "Session budget kill-switch triggered (${usd_so_far:.4} >= limit ${max_usd:.4})"
                    );
                    let _ = state.store.ensure_session(&session_id, provider);
                    let _ =
                        state
                            .store
                            .record_budget_event(&session_id, &reason, usd_so_far, max_usd);
                    if let Some(tx) = &state.event_tx {
                        let _ = tx.send(TurnEvent::BudgetBlocked {
                            session_id: session_id.clone(),
                            reason: reason.clone(),
                            current_usd: usd_so_far,
                            limit_usd: max_usd,
                        });
                    }
                    return json_error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "cachelens_budget_exceeded",
                        &reason,
                    );
                }
            }
            if let Some(max_turns) = state.config.max_session_turns {
                if turns_so_far >= max_turns {
                    let reason = format!(
                        "Session turn kill-switch triggered ({turns_so_far} >= limit {max_turns} turns)"
                    );
                    let _ = state.store.ensure_session(&session_id, provider);
                    let _ = state.store.record_budget_event(
                        &session_id,
                        &reason,
                        usd_so_far,
                        state.config.max_session_usd.unwrap_or(0.0),
                    );
                    if let Some(tx) = &state.event_tx {
                        let _ = tx.send(TurnEvent::BudgetBlocked {
                            session_id: session_id.clone(),
                            reason: reason.clone(),
                            current_usd: usd_so_far,
                            limit_usd: state.config.max_session_usd.unwrap_or(0.0),
                        });
                    }
                    return json_error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "cachelens_turn_limit_exceeded",
                        &reason,
                    );
                }
            }
        }
    }

    // 2. Read request body (up to 32 MB), optionally stabilize tool ordering, and parse prefix segments.
    let mut body_bytes = match axum::body::to_bytes(body, 32 * 1024 * 1024).await {
        Ok(b) => b,
        Err(err) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "cachelens_bad_request",
                &format!("failed to read request body: {err}"),
            );
        }
    };

    if method == Method::POST && state.config.sort_tools {
        if let Some(stabilized) = sort_tools_in_request(&body_bytes) {
            body_bytes = Bytes::from(stabilized);
        }
    }

    let parsed_req: Option<ParsedRequest> = if method == Method::POST {
        parse_request_with_path(provider, &forwarded_path, &body_bytes)
    } else {
        None
    };

    // 3. Build upstream URL & forward request.
    let explicit_upstream = parts
        .headers
        .get("x-cachelens-upstream")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let upstream_base: &str = if let Some(override_url) = explicit_upstream {
        if !(override_url.starts_with("http://") || override_url.starts_with("https://")) {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "cachelens_invalid_upstream",
                "x-cachelens-upstream must start with http:// or https://",
            );
        }
        override_url.trim_end_matches('/')
    } else {
        match provider {
            Provider::Anthropic | Provider::Antigravity => {
                state.config.anthropic_upstream.trim_end_matches('/')
            }
            Provider::OpenAi => state.config.openai_upstream.trim_end_matches('/'),
            Provider::Gemini => state.config.gemini_upstream.trim_end_matches('/'),
            Provider::OpenRouter => state.config.openrouter_upstream.trim_end_matches('/'),
            Provider::Custom => match state.config.custom_upstream.as_deref() {
                Some(url) if !url.trim().is_empty() => url.trim_end_matches('/'),
                _ => {
                    return json_error_response(
                        StatusCode::BAD_REQUEST,
                        "cachelens_missing_custom_upstream",
                        "Custom route requires --custom-upstream <URL> or x-cachelens-upstream header",
                    );
                }
            },
            Provider::Unknown => {
                if parts.headers.contains_key("x-goog-api-key") {
                    state.config.gemini_upstream.trim_end_matches('/')
                } else if parts.headers.contains_key("authorization")
                    && !parts.headers.contains_key("x-api-key")
                    && !parts.headers.contains_key("anthropic-version")
                {
                    state.config.openai_upstream.trim_end_matches('/')
                } else {
                    state.config.anthropic_upstream.trim_end_matches('/')
                }
            }
        }
    };
    let target_url = format!("{upstream_base}{forwarded_path_and_query}");

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => {
            return json_error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "cachelens_invalid_method",
                "unsupported HTTP method",
            );
        }
    };

    let mut req_builder = state.client.request(reqwest_method, &target_url);
    for (name, val) in &parts.headers {
        let lower = name.as_str().to_ascii_lowercase();
        if is_hop_by_hop(&lower)
            || lower == "host"
            || lower == "accept-encoding"
            || lower.starts_with("x-cachelens-")
        {
            continue;
        }
        req_builder = req_builder.header(name.as_str(), val.as_bytes());
    }
    if !body_bytes.is_empty() {
        req_builder = req_builder.body(body_bytes.clone());
    }

    let upstream_resp = match req_builder.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                "cachelens_upstream_error",
                &format!("upstream request failed: {err}"),
            );
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut resp_builder = Response::builder().status(status);
    let mut is_sse = false;

    for (name, val) in upstream_resp.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if is_hop_by_hop(&lower) {
            continue;
        }
        if lower == "content-type" {
            if let Ok(ct) = val.to_str() {
                if ct.to_ascii_lowercase().contains("text/event-stream") {
                    is_sse = true;
                }
            }
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(val.as_bytes()),
        ) {
            resp_builder = resp_builder.header(hn, hv);
        }
    }

    if is_sse {
        let state_clone = Arc::clone(&state);
        let session_clone = session_id.clone();
        let path_clone = forwarded_path.clone();
        let mut upstream_stream = upstream_resp.bytes_stream();
        let mut tap = SseUsageTap::new(provider);
        let status_u16 = status.as_u16();

        let tapped_stream = async_stream_chunks(move |tx| async move {
            let mut stream_errored = false;
            while let Some(item) = upstream_stream.next().await {
                match item {
                    Ok(chunk) => {
                        tap.feed(&chunk);
                        if tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::warn!("upstream SSE stream error: {err}");
                        stream_errored = true;
                        let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                        break;
                    }
                }
            }
            tap.finish();
            if status.is_success() && !stream_errored {
                if let Some(parsed) = parsed_req {
                    let final_model = tap.model.unwrap_or_else(|| parsed.model.clone());
                    persist_turn_and_emit(
                        &state_clone,
                        &session_clone,
                        provider,
                        &final_model,
                        &path_clone,
                        status_u16,
                        tap.usage,
                        parsed,
                    );
                }
            }
        });

        resp_builder
            .body(Body::from_stream(tapped_stream))
            .unwrap_or_else(|_| Response::new(Body::empty()))
    } else {
        let resp_bytes = match upstream_resp.bytes().await {
            Ok(b) => b,
            Err(err) => {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    "cachelens_upstream_read_error",
                    &format!("failed to read upstream response: {err}"),
                );
            }
        };

        if status.is_success() {
            if let Some(parsed) = parsed_req {
                let (resp_model, usage) = parse_response_usage(provider, &resp_bytes)
                    .unwrap_or((None, UsageMetrics::default()));
                let final_model = resp_model.unwrap_or_else(|| parsed.model.clone());
                persist_turn_and_emit(
                    &state,
                    &session_id,
                    provider,
                    &final_model,
                    &forwarded_path,
                    status.as_u16(),
                    usage,
                    parsed,
                );
            }
        }

        resp_builder
            .body(Body::from(resp_bytes))
            .unwrap_or_else(|_| Response::new(Body::empty()))
    }
}

/// Bridges an async producer closure into a `futures_util::Stream` without pulling in `async-stream`.
fn async_stream_chunks<F, Fut>(
    producer: F,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    F: FnOnce(tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    tokio::spawn(producer(tx));
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[allow(clippy::too_many_arguments)]
fn persist_turn_and_emit(
    state: &ProxyState,
    session_id: &str,
    provider: Provider,
    model: &str,
    path: &str,
    status_code: u16,
    usage: UsageMetrics,
    parsed: ParsedRequest,
) {
    let cost = calculate_cost_usd(model, &usage);
    let turn_id = Uuid::new_v4().to_string();
    let (next_turn_idx, emitted_diff) = match state.store.record_turn_atomic(
        &turn_id,
        session_id,
        provider,
        model,
        path,
        status_code,
        &usage,
        &cost,
        &parsed.bloat,
        &parsed.segments,
        state.config.redact_prompts,
    ) {
        Ok(res) => res,
        Err(err) => {
            tracing::error!("failed to record turn: {err}");
            return;
        }
    };

    if let Some(tx) = &state.event_tx {
        let _ = tx.send(TurnEvent::Completed {
            session_id: session_id.to_string(),
            turn_index: next_turn_idx,
            provider: provider.as_str().to_string(),
            model: model.to_string(),
            usage,
            cost,
            bloat: parsed.bloat,
            cache_diff: emitted_diff,
        });
    }
}

fn is_hop_by_hop(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
    )
}

fn json_error_response(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    let payload = serde_json::json!({
        "error": {
            "type": code,
            "message": message
        }
    });
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}
