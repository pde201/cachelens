use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Response, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use cachelens_core::{build_router, ProxyConfig, ProxyState, Store};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::net::TcpListener;

struct MockUpstreamState {
    calls: AtomicUsize,
}

async fn mock_anthropic_messages(
    State(state): State<Arc<MockUpstreamState>>,
    Json(payload): Json<Value>,
) -> Response<Body> {
    let call_num = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
    let stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if stream {
        let chunks = vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-sonnet-4-20250514\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":10000,\"cache_creation_input_tokens\":0}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Streaming ok\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":200}}\n\n",
        ];
        let body_stream = futures_util::stream::iter(
            chunks
                .into_iter()
                .map(|s| Ok::<Bytes, Infallible>(Bytes::from(s))),
        );
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(body_stream))
            .unwrap()
    } else {
        let usage = if call_num == 1 {
            json!({
                "input_tokens": 1000,
                "output_tokens": 500,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 10000
            })
        } else {
            json!({
                "input_tokens": 5000,
                "output_tokens": 500,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            })
        };
        let resp_json = json!({
            "id": format!("msg_{call_num}"),
            "model": "claude-sonnet-4-20250514",
            "content": [{"type": "text", "text": "Non-streaming ok"}],
            "usage": usage
        });
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(resp_json.to_string()))
            .unwrap()
    }
}

#[tokio::test]
async fn proxy_streams_sse_catches_cache_bust_and_enforces_budget_kill_switch() {
    // 1. Start mock Anthropic upstream.
    let mock_state = Arc::new(MockUpstreamState {
        calls: AtomicUsize::new(0),
    });
    let mock_app = Router::new()
        .route("/v1/messages", post(mock_anthropic_messages))
        .with_state(Arc::clone(&mock_state));
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, mock_app).await.unwrap();
    });

    // 2. Start CacheLens proxy with $0.07 budget cap.
    let db_file = NamedTempFile::new().unwrap();
    let session_id = "e2e-session".to_string();
    let config = ProxyConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        anthropic_upstream: format!("http://{upstream_addr}"),
        openai_upstream: format!("http://{upstream_addr}"),
        db_path: db_file.path().to_path_buf(),
        max_session_usd: Some(0.07),
        max_session_turns: None,
        session_id: Some(session_id.clone()),
        ..ProxyConfig::default()
    };
    let store = Store::open(&config.db_path).unwrap();
    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);

    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();
    let endpoint = format!("http://{proxy_addr}/v1/messages");

    let base_tools = json!([{
        "name": "read_file",
        "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}
    }]);

    // Turn 1: non-streaming cold write ($0.048)
    let r1 = client
        .post(&endpoint)
        .header("x-api-key", "sk-ant-secret-do-not-store")
        .json(&json!({
            "model": "claude-sonnet-4-20250514",
            "stream": false,
            "tools": base_tools,
            "system": "You are an engineer. Date: 2026-12-12T01:00:00Z.",
            "messages": [{"role": "user", "content": "Hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let body1: Value = r1.json().await.unwrap();
    assert_eq!(body1["id"], "msg_1");

    // Turn 2: SSE streaming with intact prefix ($0.0063 -> cumulative $0.0543)
    let r2 = client
        .post(&endpoint)
        .json(&json!({
            "model": "claude-sonnet-4-20250514",
            "stream": true,
            "tools": base_tools,
            "system": "You are an engineer. Date: 2026-12-12T01:00:00Z.",
            "messages": [
                {"role": "user", "content": "Hello"},
                {"role": "assistant", "content": "Hi"},
                {"role": "user", "content": "Next"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let sse_text = r2.text().await.unwrap();
    assert!(sse_text.contains("Streaming ok"));

    // Allow spawned SSE stream persistence task to flush cleanly.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Turn 3: system prompt timestamp mutates -> triggers SystemBlockChanged cache miss ($0.0225 -> cumulative $0.0768)
    let r3 = client
        .post(&endpoint)
        .json(&json!({
            "model": "claude-sonnet-4-20250514",
            "stream": false,
            "tools": base_tools,
            "system": "You are an engineer. Date: 2026-12-12T01:05:00Z.",
            "messages": [
                {"role": "user", "content": "Hello"},
                {"role": "assistant", "content": "Hi"},
                {"role": "user", "content": "Next"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);

    // Turn 4: exceeds $0.07 budget -> blocked with HTTP 429 before reaching upstream!
    let r4 = client
        .post(&endpoint)
        .json(&json!({
            "model": "claude-sonnet-4-20250514",
            "stream": false,
            "tools": base_tools,
            "system": "You are an engineer. Date: 2026-12-12T01:05:00Z.",
            "messages": [{"role": "user", "content": "Should be blocked"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::TOO_MANY_REQUESTS);
    let err_json: Value = r4.json().await.unwrap();
    assert_eq!(err_json["error"]["type"], "cachelens_budget_exceeded");

    // Verify upstream only saw 3 calls (Turn 4 never touched upstream).
    assert_eq!(mock_state.calls.load(Ordering::SeqCst), 3);

    // Verify SQLite recorded 3 turns, 1 SystemBlockChanged miss, and 1 budget event.
    let turns = store.get_session_turns(&session_id).unwrap();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[1].usage.cache_read_tokens, 10_000);
    assert_eq!(turns[1].usage.output_tokens, 200);

    let misses = store.get_session_misses(&session_id).unwrap();
    assert_eq!(misses.len(), 1);
    assert_eq!(misses[0].cause_kind, "system_block_changed");
    assert!(misses[0].before_snippet.contains("01:00:00Z"));
    assert!(misses[0].after_snippet.contains("01:05:00Z"));

    let budget_events = store.get_budget_events(&session_id).unwrap();
    assert_eq!(budget_events.len(), 1);
    assert!(budget_events[0].current_usd >= 0.07);
}

#[tokio::test]
async fn proxy_strips_internal_headers_and_skips_persisting_non_2xx_errors() {
    async fn mock_error_and_header_check(
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> Response<Body> {
        assert!(
            headers.get("x-cachelens-session").is_none(),
            "internal x-cachelens-* header leaked upstream"
        );
        if payload.get("fail").and_then(|v| v.as_bool()) == Some(true) {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":{"message":"bad request"}}"#))
                .unwrap();
        }
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "id": "msg_ok",
                    "model": "claude-sonnet-4-20250514",
                    "usage": {"input_tokens": 100, "output_tokens": 20}
                })
                .to_string(),
            ))
            .unwrap()
    }

    let mock_app = Router::new().route("/v1/messages", post(mock_error_and_header_check));
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, mock_app).await.unwrap();
    });

    let db_file = NamedTempFile::new().unwrap();
    let config = ProxyConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        anthropic_upstream: format!("http://{upstream_addr}"),
        openai_upstream: format!("http://{upstream_addr}"),
        db_path: db_file.path().to_path_buf(),
        ..ProxyConfig::default()
    };
    let store = Store::open(&config.db_path).unwrap();
    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();
    let endpoint = format!("http://{proxy_addr}/v1/messages");

    let err_resp = client
        .post(&endpoint)
        .header("x-cachelens-session", "sess-err")
        .json(&json!({"model": "claude-sonnet-4-20250514", "fail": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(err_resp.status(), StatusCode::BAD_REQUEST);
    assert!(store.get_session_turns("sess-err").unwrap().is_empty());

    let ok_resp = client
        .post(&endpoint)
        .header("x-cachelens-session", "sess-err")
        .json(&json!({"model": "claude-sonnet-4-20250514", "fail": false, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let turns = store.get_session_turns("sess-err").unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].turn_index, 1);
}

#[tokio::test]
async fn proxy_sequences_concurrent_session_requests_atomically() {
    async fn mock_fast_ok() -> Response<Body> {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "id": "msg_conc",
                    "model": "claude-sonnet-4-20250514",
                    "usage": {"input_tokens": 50, "output_tokens": 10}
                })
                .to_string(),
            ))
            .unwrap()
    }

    let mock_app = Router::new().route("/v1/messages", post(mock_fast_ok));
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, mock_app).await.unwrap();
    });

    let db_file = NamedTempFile::new().unwrap();
    let config = ProxyConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        anthropic_upstream: format!("http://{upstream_addr}"),
        openai_upstream: format!("http://{upstream_addr}"),
        db_path: db_file.path().to_path_buf(),
        ..ProxyConfig::default()
    };
    let store = Store::open(&config.db_path).unwrap();
    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();
    let endpoint = format!("http://{proxy_addr}/v1/messages");

    let mut tasks = Vec::new();
    for i in 0..4 {
        let c = client.clone();
        let url = endpoint.clone();
        tasks.push(tokio::spawn(async move {
            let resp = c
                .post(&url)
                .header("x-cachelens-session", "sess-concurrent")
                .json(&json!({
                    "model": "claude-sonnet-4-20250514",
                    "messages": [{"role": "user", "content": format!("msg {i}")}]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }

    let turns = store.get_session_turns("sess-concurrent").unwrap();
    let indices: Vec<u32> = turns.iter().map(|t| t.turn_index).collect();
    assert_eq!(indices, vec![1, 2, 3, 4]);
}

#[tokio::test]
async fn proxy_handles_gemini_stream_and_catches_prefix_bust() {
    async fn mock_gemini_stream(
        State(state): State<Arc<MockUpstreamState>>,
        Json(_payload): Json<Value>,
    ) -> Response<Body> {
        let call_num = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let chunks = if call_num == 1 {
            vec![
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"First\"}]}}]}\n\n",
                "data: {\"modelVersion\":\"gemini-2.5-pro\",\"usageMetadata\":{\"promptTokenCount\":12000,\"cachedContentTokenCount\":9000,\"candidatesTokenCount\":150,\"thoughtsTokenCount\":50}}\n\n",
            ]
        } else {
            vec![
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Second\"}]}}]}\n\n",
                "data: {\"modelVersion\":\"gemini-2.5-pro\",\"usageMetadata\":{\"promptTokenCount\":12500,\"cachedContentTokenCount\":0,\"candidatesTokenCount\":120,\"thoughtsTokenCount\":30}}\n\n",
            ]
        };
        let body_stream = futures_util::stream::iter(
            chunks
                .into_iter()
                .map(|s| Ok::<Bytes, Infallible>(Bytes::from(s))),
        );
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(body_stream))
            .unwrap()
    }

    let mock_state = Arc::new(MockUpstreamState {
        calls: AtomicUsize::new(0),
    });
    let mock_app = Router::new()
        .route(
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
            post(mock_gemini_stream),
        )
        .with_state(Arc::clone(&mock_state));
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, mock_app).await.unwrap();
    });

    let db_file = NamedTempFile::new().unwrap();
    let config = ProxyConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        gemini_upstream: format!("http://{upstream_addr}"),
        db_path: db_file.path().to_path_buf(),
        ..ProxyConfig::default()
    };
    let store = Store::open(&config.db_path).unwrap();
    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();
    let endpoint =
        format!("http://{proxy_addr}/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse");

    let r1 = client
        .post(&endpoint)
        .header("x-cachelens-session", "sess-gemini")
        .json(&json!({
            "tools": [{"functionDeclarations": [{"name": "read_file", "parameters": {"type": "object"}}]}],
            "systemInstruction": {"parts": [{"text": "Time: 09:00:00Z"}]},
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let _ = r1.text().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let r2 = client
        .post(&endpoint)
        .header("x-cachelens-session", "sess-gemini")
        .json(&json!({
            "tools": [{"functionDeclarations": [{"name": "read_file", "parameters": {"type": "object"}}]}],
            "systemInstruction": {"parts": [{"text": "Time: 09:05:00Z"}]},
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let _ = r2.text().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let turns = store.get_session_turns("sess-gemini").unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].provider, "gemini");
    assert_eq!(turns[0].usage.cache_read_tokens, 9000);
    assert_eq!(turns[0].usage.input_tokens, 3000);
    assert_eq!(turns[0].usage.output_tokens, 200);

    let misses = store.get_session_misses("sess-gemini").unwrap();
    assert_eq!(misses.len(), 1);
    assert_eq!(misses[0].cause_kind, "system_block_changed");
}

async fn mock_openrouter_handler(headers: HeaderMap, Json(_): Json<Value>) -> Response<Body> {
    assert!(headers.get("x-cachelens-upstream").is_none());
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "model": "anthropic/claude-sonnet-4:nitro",
                "usage": {
                    "prompt_tokens": 10000,
                    "completion_tokens": 250,
                    "prompt_tokens_details": {
                        "cached_tokens": 7000,
                        "cache_write_tokens": 2000
                    }
                }
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_custom_handler(headers: HeaderMap, Json(_): Json<Value>) -> Response<Body> {
    assert!(headers.get("x-cachelens-upstream").is_none());
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "model": "deepseek/deepseek-chat",
                "usage": {
                    "prompt_tokens": 4000,
                    "completion_tokens": 120,
                    "prompt_tokens_details": {"cached_tokens": 3000}
                }
            })
            .to_string(),
        ))
        .unwrap()
}

#[tokio::test]
async fn proxy_routes_openrouter_custom_and_header_override_upstreams() {
    let or_app = Router::new().route("/api/v1/chat/completions", post(mock_openrouter_handler));
    let or_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let or_addr = or_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(or_listener, or_app).await.unwrap();
    });

    let custom_app = Router::new().route("/v1/chat/completions", post(mock_custom_handler));
    let custom_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let custom_addr = custom_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(custom_listener, custom_app).await.unwrap();
    });

    let temp_db = NamedTempFile::new().unwrap();
    let store = Store::open(temp_db.path()).unwrap();
    let config = ProxyConfig {
        openrouter_upstream: format!("http://{or_addr}"),
        custom_upstream: None,
        db_path: temp_db.path().to_path_buf(),
        ..ProxyConfig::default()
    };

    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();

    // 1. OpenRouter route rewrites `/openrouter/v1/...` -> `/api/v1/...` and catches cache bust on turn 2.
    let or_url = format!("http://{proxy_addr}/openrouter/v1/chat/completions");
    let r1 = client
        .post(&or_url)
        .header("x-cachelens-session", "sess-or")
        .json(&json!({
            "model": "anthropic/claude-sonnet-4:nitro",
            "messages": [{"role": "system", "content": "Time: 10:00Z"}, {"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    let r2 = client
        .post(&or_url)
        .header("x-cachelens-session", "sess-or")
        .json(&json!({
            "model": "anthropic/claude-sonnet-4:nitro",
            "messages": [{"role": "system", "content": "Time: 10:05Z"}, {"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);

    let or_turns = store.get_session_turns("sess-or").unwrap();
    assert_eq!(or_turns.len(), 2);
    assert_eq!(or_turns[0].provider, "openrouter");
    assert_eq!(or_turns[0].usage.cache_read_tokens, 7000);
    assert_eq!(or_turns[0].usage.cache_write_tokens, 2000);
    assert_eq!(or_turns[0].usage.input_tokens, 1000);
    assert_eq!(store.get_session_misses("sess-or").unwrap().len(), 1);

    // 2. `/custom/...` without `--custom-upstream` or `x-cachelens-upstream` returns 400.
    let custom_url = format!("http://{proxy_addr}/custom/v1/chat/completions");
    let missing = client
        .post(&custom_url)
        .json(&json!({"model": "deepseek/deepseek-chat", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

    // 3. Per-request `x-cachelens-upstream` routes `/custom/v1/...` cleanly and is stripped upstream.
    let override_res = client
        .post(&custom_url)
        .header("x-cachelens-session", "sess-custom")
        .header("x-cachelens-upstream", format!("http://{custom_addr}"))
        .json(&json!({"model": "deepseek/deepseek-chat", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(override_res.status(), StatusCode::OK);
    let custom_turns = store.get_session_turns("sess-custom").unwrap();
    assert_eq!(custom_turns.len(), 1);
    assert_eq!(custom_turns[0].provider, "custom");
    assert_eq!(custom_turns[0].usage.cache_read_tokens, 3000);
}

async fn mock_capture_tools_anthropic(
    State(captured): State<Arc<std::sync::Mutex<Vec<Vec<String>>>>>,
    Json(payload): Json<Value>,
) -> Response<Body> {
    let names: Vec<String> = payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        payload["tools"].as_array().unwrap().last().unwrap()["cache_control"]["type"],
        "ephemeral"
    );
    captured.lock().unwrap().push(names);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "model": "claude-sonnet-4",
                "usage": {
                    "input_tokens": 100,
                    "output_tokens": 50,
                    "cache_read_input_tokens": 9000,
                    "cache_creation_input_tokens": 0
                }
            })
            .to_string(),
        ))
        .unwrap()
}

#[tokio::test]
async fn proxy_sort_tools_prevents_mcp_reordering_cache_bust() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
    let upstream_app = Router::new()
        .route("/v1/messages", post(mock_capture_tools_anthropic))
        .with_state(Arc::clone(&seen));
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, upstream_app).await.unwrap();
    });

    let temp_db = NamedTempFile::new().unwrap();
    let store = Store::open(temp_db.path()).unwrap();
    let config = ProxyConfig {
        anthropic_upstream: format!("http://{upstream_addr}"),
        db_path: temp_db.path().to_path_buf(),
        sort_tools: true,
        ..ProxyConfig::default()
    };
    let proxy_state = ProxyState::new(config, store.clone(), None).unwrap();
    let proxy_app = build_router(proxy_state);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(proxy_listener, proxy_app).await.unwrap();
    });

    let client = reqwest::Client::new();
    let url = format!("http://{proxy_addr}/v1/messages");

    // Turn 1 sends [tool_b, tool_a]; Turn 2 flips them to [tool_a, tool_b].
    let r1 = client
        .post(&url)
        .header("x-cachelens-session", "sess-shield")
        .json(&json!({
            "model": "claude-sonnet-4",
            "tools": [
                {"name": "tool_b", "input_schema": {"type": "object"}},
                {"name": "tool_a", "input_schema": {"type": "object"}, "cache_control": {"type": "ephemeral"}}
            ],
            "system": "Static system",
            "messages": [{"role": "user", "content": "one"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    let r2 = client
        .post(&url)
        .header("x-cachelens-session", "sess-shield")
        .json(&json!({
            "model": "claude-sonnet-4",
            "tools": [
                {"name": "tool_a", "input_schema": {"type": "object"}},
                {"name": "tool_b", "input_schema": {"type": "object"}, "cache_control": {"type": "ephemeral"}}
            ],
            "system": "Static system",
            "messages": [
                {"role": "user", "content": "one"},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "two"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);

    let recorded_orders = seen.lock().unwrap().clone();
    assert_eq!(
        recorded_orders,
        vec![
            vec!["tool_a".to_string(), "tool_b".to_string()],
            vec!["tool_a".to_string(), "tool_b".to_string()],
        ]
    );
    assert!(
        store.get_session_misses("sess-shield").unwrap().is_empty(),
        "sort_tools should prevent MCP reordering cache bust"
    );
}
