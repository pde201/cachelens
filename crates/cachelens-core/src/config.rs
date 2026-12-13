use std::path::PathBuf;

/// Runtime configuration for the local CacheLens HTTP/SSE proxy.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub bind_addr: String,
    pub anthropic_upstream: String,
    pub openai_upstream: String,
    pub gemini_upstream: String,
    pub db_path: PathBuf,
    pub max_session_usd: Option<f64>,
    pub max_session_turns: Option<u32>,
    pub session_id: Option<String>,
    pub redact_prompts: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:8787".to_string(),
            anthropic_upstream: "https://api.anthropic.com".to_string(),
            openai_upstream: "https://api.openai.com".to_string(),
            gemini_upstream: "https://generativelanguage.googleapis.com".to_string(),
            db_path: default_db_path(),
            max_session_usd: None,
            max_session_turns: None,
            session_id: None,
            redact_prompts: false,
        }
    }
}

/// Returns the default SQLite path (`~/.cachelens/cachelens.db`), falling back
/// to `./cachelens.db` if `$HOME` is unset.
pub fn default_db_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".cachelens").join("cachelens.db")
    } else {
        PathBuf::from("cachelens.db")
    }
}
