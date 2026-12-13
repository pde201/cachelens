use std::path::PathBuf;

/// Runtime configuration for the local CacheLens HTTP/SSE proxy.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub bind_addr: String,
    pub anthropic_upstream: String,
    pub openai_upstream: String,
    pub gemini_upstream: String,
    pub openrouter_upstream: String,
    pub custom_upstream: Option<String>,
    pub db_path: PathBuf,
    pub max_session_usd: Option<f64>,
    pub max_session_turns: Option<u32>,
    pub session_id: Option<String>,
    pub redact_prompts: bool,
    pub sort_tools: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:8787".to_string(),
            anthropic_upstream: "https://api.anthropic.com".to_string(),
            openai_upstream: "https://api.openai.com".to_string(),
            gemini_upstream: "https://generativelanguage.googleapis.com".to_string(),
            openrouter_upstream: "https://openrouter.ai".to_string(),
            custom_upstream: None,
            db_path: default_db_path(),
            max_session_usd: None,
            max_session_turns: None,
            session_id: None,
            redact_prompts: false,
            sort_tools: false,
        }
    }
}

/// Returns the current user's home directory across Unix (`HOME`) and Windows
/// (`USERPROFILE`, or `HOMEDRIVE` + `HOMEPATH`) environments.
pub fn user_home_dir() -> Option<PathBuf> {
    resolve_home_dir(
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
        std::env::var("HOMEDRIVE").ok(),
        std::env::var("HOMEPATH").ok(),
    )
}

fn resolve_home_dir(
    home: Option<String>,
    userprofile: Option<String>,
    homedrive: Option<String>,
    homepath: Option<String>,
) -> Option<PathBuf> {
    let non_empty = |val: Option<String>| val.filter(|s| !s.trim().is_empty()).map(PathBuf::from);
    if let Some(dir) = non_empty(home).or_else(|| non_empty(userprofile)) {
        return Some(dir);
    }
    match (
        homedrive.filter(|s| !s.trim().is_empty()),
        homepath.filter(|s| !s.trim().is_empty()),
    ) {
        (Some(drive), Some(path)) => Some(PathBuf::from(format!("{drive}{path}"))),
        _ => None,
    }
}

/// Returns the default SQLite path (`~/.cachelens/cachelens.db`), falling back
/// to `./cachelens.db` if the user's home directory is unavailable.
pub fn default_db_path() -> PathBuf {
    if let Some(home) = user_home_dir() {
        home.join(".cachelens").join("cachelens.db")
    } else {
        PathBuf::from("cachelens.db")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_home_dir_supports_unix_and_windows_envs() {
        assert_eq!(
            resolve_home_dir(
                Some("/home/dev".into()),
                Some(r"C:\Users\dev".into()),
                None,
                None,
            ),
            Some(PathBuf::from("/home/dev"))
        );
        assert_eq!(
            resolve_home_dir(None, Some(r"C:\Users\dev".into()), None, None),
            Some(PathBuf::from(r"C:\Users\dev"))
        );
        assert_eq!(
            resolve_home_dir(
                Some("   ".into()),
                Some("".into()),
                Some("C:".into()),
                Some(r"\Users\dev".into()),
            ),
            Some(PathBuf::from(r"C:\Users\dev"))
        );
        assert_eq!(resolve_home_dir(None, None, Some("C:".into()), None), None);
        assert_eq!(resolve_home_dir(None, None, None, None), None);
    }
}
