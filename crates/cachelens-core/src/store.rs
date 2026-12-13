use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::bloat::BloatBreakdown;
use crate::cache_diff::{
    analyze_prefix_diff, redact_secrets, redact_segments, CacheDiffReport, CacheMissCause,
    PrefixSegment,
};
use crate::pricing::{CostBreakdown, UsageMetrics};
use crate::provider::Provider;
use crate::stats::{GlobalStats, MissCauseStats, ModelStats, ProviderStats};

/// Summary row for a recorded proxy session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub created_at: String,
    pub provider: String,
    pub total_turns: u32,
    pub total_cost_usd: f64,
    pub total_wasted_usd: f64,
}

/// Full turn record persisted in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRecord {
    pub id: String,
    pub session_id: String,
    pub turn_index: u32,
    pub created_at: String,
    pub provider: String,
    pub model: String,
    pub path: String,
    pub status_code: u16,
    pub usage: UsageMetrics,
    pub cost: CostBreakdown,
    pub bloat: BloatBreakdown,
}

/// Recorded prompt-cache miss event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheMissRecord {
    pub id: i64,
    pub session_id: String,
    pub turn_index: u32,
    pub created_at: String,
    pub cause_kind: String,
    pub summary: String,
    pub before_snippet: String,
    pub after_snippet: String,
    pub wasted_tokens: u64,
    pub wasted_usd: f64,
}

/// Recorded budget kill-switch block event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetEventRecord {
    pub id: i64,
    pub session_id: String,
    pub created_at: String,
    pub reason: String,
    pub current_usd: f64,
    pub limit_usd: f64,
}

/// Lightweight database change fingerprint to skip redundant UI reloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreFingerprint {
    pub data_version: i64,
    pub session_count: i64,
    pub max_turn_rowid: i64,
    pub max_miss_id: i64,
}

/// Thread-safe SQLite trace store with WAL concurrency enabled.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("sqlite mutex poisoned"))
    }

    /// Opens or creates a SQLite database at `path` and runs schema migrations.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                #[cfg(unix)]
                let created_dir = !parent.exists();
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create directory {}", parent.display()))?;
                #[cfg(unix)]
                if created_dir && parent.file_name().and_then(|n| n.to_str()) == Some(".cachelens")
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db at {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Opens an isolated in-memory SQLite database (used for `demo` and tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                created_at TEXT NOT NULL,
                provider TEXT NOT NULL,
                total_turns INTEGER NOT NULL DEFAULT 0,
                total_cost_usd REAL NOT NULL DEFAULT 0.0,
                total_wasted_usd REAL NOT NULL DEFAULT 0.0
            );

            CREATE TABLE IF NOT EXISTS turns (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                turn_index INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                path TEXT NOT NULL,
                status_code INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_write_tokens INTEGER NOT NULL,
                total_cost_usd REAL NOT NULL,
                cache_savings_usd REAL NOT NULL,
                cache_hit_ratio REAL NOT NULL,
                bloat_json TEXT NOT NULL,
                segments_json TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_turns_session_idx
                ON turns (session_id, turn_index);

            CREATE UNIQUE INDEX IF NOT EXISTS idx_turns_session_turn_unique
                ON turns (session_id, turn_index);

            CREATE TABLE IF NOT EXISTS cache_misses (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                turn_index INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                cause_kind TEXT NOT NULL,
                summary TEXT NOT NULL,
                before_snippet TEXT NOT NULL,
                after_snippet TEXT NOT NULL,
                wasted_tokens INTEGER NOT NULL,
                wasted_usd REAL NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_misses_session_idx
                ON cache_misses (session_id, turn_index);

            CREATE TABLE IF NOT EXISTS budget_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                reason TEXT NOT NULL,
                current_usd REAL NOT NULL,
                limit_usd REAL NOT NULL
            );
            ",
        )?;
        Ok(())
    }

    pub fn ensure_session(&self, session_id: &str, provider: Provider) -> Result<()> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR IGNORE INTO sessions (id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd)
             VALUES (?1, ?2, ?3, 0, 0.0, 0.0)",
            params![session_id, now, provider.as_str()],
        )?;
        Ok(())
    }

    pub fn get_session_totals(&self, session_id: &str) -> Result<(u32, f64)> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT total_turns, total_cost_usd FROM sessions WHERE id = ?1",
                params![session_id],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, f64>(1)?)),
            )
            .optional()?;
        Ok(row.unwrap_or((0, 0.0)))
    }

    pub fn get_last_turn_segments(
        &self,
        session_id: &str,
    ) -> Result<Option<(u32, Vec<PrefixSegment>)>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT turn_index, segments_json FROM turns
                 WHERE session_id = ?1
                 ORDER BY turn_index DESC LIMIT 1",
                params![session_id],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;

        match row {
            Some((turn_idx, json_str)) => {
                let segs: Vec<PrefixSegment> = serde_json::from_str(&json_str)?;
                Ok(Some((turn_idx, segs)))
            }
            None => Ok(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_turn(
        &self,
        turn_id: &str,
        session_id: &str,
        turn_index: u32,
        provider: Provider,
        model: &str,
        path: &str,
        status_code: u16,
        usage: &UsageMetrics,
        cost: &CostBreakdown,
        bloat: &BloatBreakdown,
        segments: &[PrefixSegment],
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().to_rfc3339();
        let bloat_json = serde_json::to_string(bloat)?;
        let segments_json = serde_json::to_string(segments)?;

        tx.execute(
            "INSERT OR IGNORE INTO sessions (id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd)
             VALUES (?1, ?2, ?3, 0, 0.0, 0.0)",
            params![session_id, now, provider.as_str()],
        )?;

        tx.execute(
            "INSERT INTO turns (
                id, session_id, turn_index, created_at, provider, model, path, status_code,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                total_cost_usd, cache_savings_usd, cache_hit_ratio, bloat_json, segments_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                turn_id,
                session_id,
                turn_index,
                now,
                provider.as_str(),
                model,
                path,
                status_code as i64,
                usage.input_tokens as i64,
                usage.output_tokens as i64,
                usage.cache_read_tokens as i64,
                usage.cache_write_tokens as i64,
                cost.total_usd,
                cost.cache_savings_usd,
                cost.cache_hit_ratio,
                bloat_json,
                segments_json,
            ],
        )?;

        // Prune older turns' raw prompt segments once the newest turn owns the comparison baseline.
        tx.execute(
            "UPDATE turns
             SET segments_json = '[]'
             WHERE session_id = ?1 AND turn_index < ?2 AND segments_json != '[]'",
            params![session_id, turn_index],
        )?;

        tx.execute(
            "UPDATE sessions
             SET total_turns = total_turns + 1,
                 total_cost_usd = total_cost_usd + ?2
             WHERE id = ?1",
            params![session_id, cost.total_usd],
        )?;

        tx.commit()?;
        Ok(())
    }

    pub fn record_cache_miss(
        &self,
        session_id: &str,
        turn_index: u32,
        diff: &CacheDiffReport,
    ) -> Result<()> {
        if matches!(diff.cause, CacheMissCause::PrefixIntact) {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().to_rfc3339();
        let (raw_before, raw_after) = diff.cause.snippets();
        let before = redact_secrets(&raw_before);
        let after = redact_secrets(&raw_after);

        tx.execute(
            "INSERT INTO cache_misses (
                session_id, turn_index, created_at, cause_kind, summary,
                before_snippet, after_snippet, wasted_tokens, wasted_usd
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                session_id,
                turn_index,
                now,
                diff.cause.kind_name(),
                diff.cause.summary(),
                before,
                after,
                diff.estimated_wasted_tokens as i64,
                diff.estimated_wasted_usd,
            ],
        )?;

        tx.execute(
            "UPDATE sessions
             SET total_wasted_usd = total_wasted_usd + ?2
             WHERE id = ?1",
            params![session_id, diff.estimated_wasted_usd],
        )?;

        tx.commit()?;
        Ok(())
    }

    /// Atomically assigns `turn_index`, computes the prefix diff against the prior turn,
    /// persists the turn + optional cache miss, and prunes older turn segment payloads.
    #[allow(clippy::too_many_arguments)]
    pub fn record_turn_atomic(
        &self,
        turn_id: &str,
        session_id: &str,
        provider: Provider,
        model: &str,
        path: &str,
        status_code: u16,
        usage: &UsageMetrics,
        cost: &CostBreakdown,
        bloat: &BloatBreakdown,
        segments: &[PrefixSegment],
        redact_prompts: bool,
    ) -> Result<(u32, Option<CacheDiffReport>)> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().to_rfc3339();

        let prev = tx
            .query_row(
                "SELECT turn_index, segments_json FROM turns
                 WHERE session_id = ?1
                 ORDER BY turn_index DESC LIMIT 1",
                params![session_id],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;

        let (next_turn_idx, cache_diff) = match prev {
            Some((prev_idx, json_str)) => {
                let prev_segs: Vec<PrefixSegment> = serde_json::from_str(&json_str)?;
                let diff =
                    analyze_prefix_diff(&prev_segs, segments, model, usage.cache_read_tokens);
                (prev_idx + 1, Some(diff))
            }
            None => (1, None),
        };

        let stored_segments: Cow<'_, [PrefixSegment]> = if redact_prompts {
            Cow::Owned(redact_segments(segments))
        } else {
            Cow::Borrowed(segments)
        };
        let bloat_json = serde_json::to_string(bloat)?;
        let segments_json = serde_json::to_string(&*stored_segments)?;

        tx.execute(
            "INSERT OR IGNORE INTO sessions (id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd)
             VALUES (?1, ?2, ?3, 0, 0.0, 0.0)",
            params![session_id, now, provider.as_str()],
        )?;

        tx.execute(
            "INSERT INTO turns (
                id, session_id, turn_index, created_at, provider, model, path, status_code,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                total_cost_usd, cache_savings_usd, cache_hit_ratio, bloat_json, segments_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                turn_id,
                session_id,
                next_turn_idx,
                now,
                provider.as_str(),
                model,
                path,
                status_code as i64,
                usage.input_tokens as i64,
                usage.output_tokens as i64,
                usage.cache_read_tokens as i64,
                usage.cache_write_tokens as i64,
                cost.total_usd,
                cost.cache_savings_usd,
                cost.cache_hit_ratio,
                bloat_json,
                segments_json,
            ],
        )?;

        tx.execute(
            "UPDATE turns
             SET segments_json = '[]'
             WHERE session_id = ?1 AND turn_index < ?2 AND segments_json != '[]'",
            params![session_id, next_turn_idx],
        )?;

        tx.execute(
            "UPDATE sessions
             SET total_turns = total_turns + 1,
                 total_cost_usd = total_cost_usd + ?2
             WHERE id = ?1",
            params![session_id, cost.total_usd],
        )?;

        let emitted_diff = if let Some(diff) = cache_diff {
            if !matches!(diff.cause, CacheMissCause::PrefixIntact) {
                let (raw_before, raw_after) = diff.cause.snippets();
                let (before, after) = if redact_prompts {
                    (
                        if raw_before.is_empty() {
                            String::new()
                        } else {
                            "[redacted]".to_string()
                        },
                        if raw_after.is_empty() {
                            String::new()
                        } else {
                            "[redacted]".to_string()
                        },
                    )
                } else {
                    (redact_secrets(&raw_before), redact_secrets(&raw_after))
                };

                tx.execute(
                    "INSERT INTO cache_misses (
                        session_id, turn_index, created_at, cause_kind, summary,
                        before_snippet, after_snippet, wasted_tokens, wasted_usd
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        session_id,
                        next_turn_idx,
                        now,
                        diff.cause.kind_name(),
                        diff.cause.summary(),
                        before,
                        after,
                        diff.estimated_wasted_tokens as i64,
                        diff.estimated_wasted_usd,
                    ],
                )?;

                tx.execute(
                    "UPDATE sessions
                     SET total_wasted_usd = total_wasted_usd + ?2
                     WHERE id = ?1",
                    params![session_id, diff.estimated_wasted_usd],
                )?;

                Some(diff)
            } else {
                None
            }
        } else {
            None
        };

        tx.commit()?;
        Ok((next_turn_idx, emitted_diff))
    }

    pub fn existing_turn_ids(&self, session_id: &str) -> Result<HashSet<String>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare("SELECT id FROM turns WHERE session_id = ?1")?;
        let rows = stmt.query_map(params![session_id], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_imported_turn(
        &self,
        turn_id: &str,
        session_id: &str,
        session_created_at: &str,
        turn_index: u32,
        turn_created_at: &str,
        provider: Provider,
        model: &str,
        path: &str,
        usage: &UsageMetrics,
        cost: &CostBreakdown,
        bloat: &BloatBreakdown,
    ) -> Result<bool> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let bloat_json = serde_json::to_string(bloat)?;

        tx.execute(
            "INSERT OR IGNORE INTO sessions (id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd)
             VALUES (?1, ?2, ?3, 0, 0.0, 0.0)",
            params![session_id, session_created_at, provider.as_str()],
        )?;

        let inserted = tx.execute(
            "INSERT OR IGNORE INTO turns (
                id, session_id, turn_index, created_at, provider, model, path, status_code,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                total_cost_usd, cache_savings_usd, cache_hit_ratio, bloat_json, segments_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 200, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, '[]')",
            params![
                turn_id,
                session_id,
                turn_index,
                turn_created_at,
                provider.as_str(),
                model,
                path,
                usage.input_tokens as i64,
                usage.output_tokens as i64,
                usage.cache_read_tokens as i64,
                usage.cache_write_tokens as i64,
                cost.total_usd,
                cost.cache_savings_usd,
                cost.cache_hit_ratio,
                bloat_json,
            ],
        )?;

        if inserted > 0 {
            tx.execute(
                "UPDATE sessions
                 SET total_turns = total_turns + 1,
                     total_cost_usd = total_cost_usd + ?2
                 WHERE id = ?1",
                params![session_id, cost.total_usd],
            )?;
        }

        tx.commit()?;
        Ok(inserted > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_raw_cache_miss(
        &self,
        session_id: &str,
        turn_index: u32,
        created_at: &str,
        cause_kind: &str,
        summary: &str,
        before_snippet: &str,
        after_snippet: &str,
        wasted_tokens: u64,
        wasted_usd: f64,
        redact_prompts: bool,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let already_exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM cache_misses WHERE session_id = ?1 AND turn_index = ?2 LIMIT 1",
                params![session_id, turn_index],
                |r| r.get(0),
            )
            .optional()?;
        if already_exists.is_some() {
            return Ok(());
        }

        let (before, after) = if redact_prompts {
            (
                if before_snippet.is_empty() {
                    String::new()
                } else {
                    "[redacted]".to_string()
                },
                if after_snippet.is_empty() {
                    String::new()
                } else {
                    "[redacted]".to_string()
                },
            )
        } else {
            (
                redact_secrets(before_snippet),
                redact_secrets(after_snippet),
            )
        };

        tx.execute(
            "INSERT INTO cache_misses (
                session_id, turn_index, created_at, cause_kind, summary,
                before_snippet, after_snippet, wasted_tokens, wasted_usd
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                session_id,
                turn_index,
                created_at,
                cause_kind,
                summary,
                before,
                after,
                wasted_tokens as i64,
                wasted_usd,
            ],
        )?;

        tx.execute(
            "UPDATE sessions
             SET total_wasted_usd = total_wasted_usd + ?2
             WHERE id = ?1",
            params![session_id, wasted_usd],
        )?;

        tx.commit()?;
        Ok(())
    }

    pub fn fingerprint(&self) -> Result<StoreFingerprint> {
        let conn = self.lock_conn()?;
        let data_version: i64 = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let session_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
        let max_turn_rowid: i64 =
            conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM turns", [], |r| {
                r.get(0)
            })?;
        let max_miss_id: i64 =
            conn.query_row("SELECT COALESCE(MAX(id), 0) FROM cache_misses", [], |r| {
                r.get(0)
            })?;
        Ok(StoreFingerprint {
            data_version,
            session_count,
            max_turn_rowid,
            max_miss_id,
        })
    }

    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM turns WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM cache_misses WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM budget_events WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear_all_sessions(&self) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM turns", [])?;
        tx.execute("DELETE FROM cache_misses", [])?;
        tx.execute("DELETE FROM budget_events", [])?;
        tx.execute("DELETE FROM sessions", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_budget_event(
        &self,
        session_id: &str,
        reason: &str,
        current_usd: f64,
        limit_usd: f64,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO budget_events (session_id, created_at, reason, current_usd, limit_usd)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session_id, now, reason, current_usd, limit_usd],
        )?;
        Ok(())
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd
             FROM sessions
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SessionSummary {
                id: r.get(0)?,
                created_at: r.get(1)?,
                provider: r.get(2)?,
                total_turns: r.get(3)?,
                total_cost_usd: r.get(4)?,
                total_wasted_usd: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn latest_session_id(&self) -> Result<Option<String>> {
        let conn = self.lock_conn()?;
        let id = conn
            .query_row(
                "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(id)
    }

    pub fn get_session_turns(&self, session_id: &str) -> Result<Vec<TurnRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, turn_index, created_at, provider, model, path, status_code,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    total_cost_usd, cache_savings_usd, cache_hit_ratio, bloat_json
             FROM turns
             WHERE session_id = ?1
             ORDER BY turn_index ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            let bloat_json: String = r.get(15)?;
            let bloat: BloatBreakdown = serde_json::from_str(&bloat_json).unwrap_or_default();
            let usage = UsageMetrics {
                input_tokens: r.get::<_, i64>(8)? as u64,
                output_tokens: r.get::<_, i64>(9)? as u64,
                cache_read_tokens: r.get::<_, i64>(10)? as u64,
                cache_write_tokens: r.get::<_, i64>(11)? as u64,
            };
            let cost = CostBreakdown {
                total_usd: r.get(12)?,
                cache_savings_usd: r.get(13)?,
                cache_hit_ratio: r.get(14)?,
                ..Default::default()
            };
            Ok(TurnRecord {
                id: r.get(0)?,
                session_id: r.get(1)?,
                turn_index: r.get(2)?,
                created_at: r.get(3)?,
                provider: r.get(4)?,
                model: r.get(5)?,
                path: r.get(6)?,
                status_code: r.get::<_, i64>(7)? as u16,
                usage,
                cost,
                bloat,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_session_misses(&self, session_id: &str) -> Result<Vec<CacheMissRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, turn_index, created_at, cause_kind, summary,
                    before_snippet, after_snippet, wasted_tokens, wasted_usd
             FROM cache_misses
             WHERE session_id = ?1
             ORDER BY turn_index ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(CacheMissRecord {
                id: r.get(0)?,
                session_id: r.get(1)?,
                turn_index: r.get(2)?,
                created_at: r.get(3)?,
                cause_kind: r.get(4)?,
                summary: r.get(5)?,
                before_snippet: r.get(6)?,
                after_snippet: r.get(7)?,
                wasted_tokens: r.get::<_, i64>(8)? as u64,
                wasted_usd: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_budget_events(&self, session_id: &str) -> Result<Vec<BudgetEventRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, created_at, reason, current_usd, limit_usd
             FROM budget_events
             WHERE session_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(BudgetEventRecord {
                id: r.get(0)?,
                session_id: r.get(1)?,
                created_at: r.get(2)?,
                reason: r.get(3)?,
                current_usd: r.get(4)?,
                limit_usd: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Aggregates spend, cache savings, and miss causes across all recorded sessions.
    pub fn global_stats(&self, top_limit: usize) -> Result<GlobalStats> {
        let conn = self.lock_conn()?;

        let (total_sessions_i64, total_wasted_usd): (i64, f64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(total_wasted_usd), 0.0) FROM sessions",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        let (total_turns_i64, total_cost_usd, total_saved_usd, total_read_i64, total_prompt_i64): (
            i64,
            f64,
            f64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(total_cost_usd), 0.0),
                    COALESCE(SUM(cache_savings_usd), 0.0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(input_tokens + cache_read_tokens + cache_write_tokens), 0)
             FROM turns",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;

        let overall_cache_read_ratio = if total_prompt_i64 > 0 {
            total_read_i64 as f64 / total_prompt_i64 as f64
        } else {
            0.0
        };

        // Aggregate session counts & miss waste per provider first, then overlay turn stats.
        let mut prov_map: std::collections::BTreeMap<String, ProviderStats> =
            std::collections::BTreeMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT provider, COUNT(*), COALESCE(SUM(total_wasted_usd), 0.0)
                 FROM sessions
                 GROUP BY provider",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as usize,
                    r.get::<_, f64>(2)?,
                ))
            })?;
            for row in rows {
                let (provider, sessions, wasted_usd) = row?;
                prov_map.insert(
                    provider.clone(),
                    ProviderStats {
                        provider,
                        sessions,
                        wasted_usd,
                        ..Default::default()
                    },
                );
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT provider,
                        COUNT(*),
                        COALESCE(SUM(total_cost_usd), 0.0),
                        COALESCE(SUM(cache_savings_usd), 0.0),
                        COALESCE(SUM(cache_read_tokens), 0),
                        COALESCE(SUM(input_tokens + cache_read_tokens + cache_write_tokens), 0)
                 FROM turns
                 GROUP BY provider",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, f64>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (provider, turns, total_cost_usd, cache_saved_usd, read_tok, prompt_tok) = row?;
                let ratio = if prompt_tok > 0 {
                    read_tok as f64 / prompt_tok as f64
                } else {
                    0.0
                };
                let entry = prov_map
                    .entry(provider.clone())
                    .or_insert_with(|| ProviderStats {
                        provider,
                        ..Default::default()
                    });
                entry.turns = turns;
                entry.total_cost_usd = total_cost_usd;
                entry.cache_saved_usd = cache_saved_usd;
                entry.cache_read_ratio = ratio;
            }
        }
        let mut by_provider: Vec<ProviderStats> = prov_map.into_values().collect();
        by_provider.sort_by(|a, b| b.total_cost_usd.total_cmp(&a.total_cost_usd));

        let mut by_model = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT model,
                        COUNT(*),
                        COALESCE(SUM(total_cost_usd), 0.0),
                        COALESCE(SUM(cache_savings_usd), 0.0),
                        COALESCE(SUM(cache_read_tokens), 0),
                        COALESCE(SUM(input_tokens + cache_read_tokens + cache_write_tokens), 0)
                 FROM turns
                 GROUP BY model
                 ORDER BY SUM(total_cost_usd) DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                let read_tok: i64 = r.get(4)?;
                let prompt_tok: i64 = r.get(5)?;
                Ok(ModelStats {
                    model: r.get(0)?,
                    turns: r.get::<_, i64>(1)? as u64,
                    total_cost_usd: r.get(2)?,
                    cache_saved_usd: r.get(3)?,
                    cache_read_ratio: if prompt_tok > 0 {
                        read_tok as f64 / prompt_tok as f64
                    } else {
                        0.0
                    },
                })
            })?;
            for row in rows {
                by_model.push(row?);
            }
        }

        let mut by_miss_cause = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT cause_kind,
                        COUNT(*),
                        COALESCE(SUM(wasted_tokens), 0),
                        COALESCE(SUM(wasted_usd), 0.0)
                 FROM cache_misses
                 GROUP BY cause_kind
                 ORDER BY SUM(wasted_usd) DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(MissCauseStats {
                    cause_kind: r.get(0)?,
                    occurrences: r.get::<_, i64>(1)? as u64,
                    wasted_tokens: r.get::<_, i64>(2)? as u64,
                    wasted_usd: r.get(3)?,
                })
            })?;
            for row in rows {
                by_miss_cause.push(row?);
            }
        }

        let mut top_sessions = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, created_at, provider, total_turns, total_cost_usd, total_wasted_usd
                 FROM sessions
                 ORDER BY total_cost_usd DESC, created_at DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![top_limit.max(1) as i64], |r| {
                Ok(SessionSummary {
                    id: r.get(0)?,
                    created_at: r.get(1)?,
                    provider: r.get(2)?,
                    total_turns: r.get(3)?,
                    total_cost_usd: r.get(4)?,
                    total_wasted_usd: r.get(5)?,
                })
            })?;
            for row in rows {
                top_sessions.push(row?);
            }
        }

        Ok(GlobalStats {
            total_sessions: total_sessions_i64 as usize,
            total_turns: total_turns_i64 as u64,
            total_cost_usd,
            total_saved_usd,
            total_wasted_usd,
            overall_cache_read_ratio,
            by_provider,
            by_model,
            by_miss_cause,
            top_sessions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache_diff::SegmentKind;

    #[test]
    fn round_trips_turns_and_cache_misses() {
        let store = Store::open_in_memory().unwrap();
        let segs = vec![PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "hello".into(),
            false,
        )];
        let usage = UsageMetrics {
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 900,
            cache_write_tokens: 0,
        };
        let cost = CostBreakdown {
            total_usd: 0.012,
            cache_savings_usd: 0.005,
            cache_hit_ratio: 0.9,
            ..Default::default()
        };
        let bloat = BloatBreakdown::default();

        store
            .record_turn(
                "t1",
                "sess-1",
                1,
                Provider::Anthropic,
                "claude-sonnet-4",
                "/v1/messages",
                200,
                &usage,
                &cost,
                &bloat,
                &segs,
            )
            .unwrap();

        let (turns, usd) = store.get_session_totals("sess-1").unwrap();
        assert_eq!(turns, 1);
        assert!((usd - 0.012).abs() < 1e-6);

        let (last_idx, loaded_segs) = store.get_last_turn_segments("sess-1").unwrap().unwrap();
        assert_eq!(last_idx, 1);
        assert_eq!(loaded_segs[0].sha256, segs[0].sha256);
    }

    #[test]
    fn atomic_turn_recording_prunes_older_segments_and_sequences_turns() {
        let store = Store::open_in_memory().unwrap();
        let seg1 = vec![PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "hello 2026-12-12T01:00:00Z".into(),
            false,
        )];
        let seg2 = vec![PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "hello 2026-12-12T01:05:00Z".into(),
            false,
        )];
        let usage = UsageMetrics::default();
        let cost = CostBreakdown {
            total_usd: 0.01,
            ..Default::default()
        };
        let bloat = BloatBreakdown::default();

        let (t1, diff1) = store
            .record_turn_atomic(
                "id-1",
                "sess-atomic",
                Provider::Anthropic,
                "claude-sonnet-4",
                "/v1/messages",
                200,
                &usage,
                &cost,
                &bloat,
                &seg1,
                false,
            )
            .unwrap();
        assert_eq!(t1, 1);
        assert!(diff1.is_none());

        let (t2, diff2) = store
            .record_turn_atomic(
                "id-2",
                "sess-atomic",
                Provider::Anthropic,
                "claude-sonnet-4",
                "/v1/messages",
                200,
                &usage,
                &cost,
                &bloat,
                &seg2,
                false,
            )
            .unwrap();
        assert_eq!(t2, 2);
        assert!(diff2.is_some());

        let conn = store.lock_conn().unwrap();
        let old_segs: String = conn
            .query_row(
                "SELECT segments_json FROM turns WHERE session_id = 'sess-atomic' AND turn_index = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_segs, "[]");
    }

    #[test]
    fn delete_session_removes_all_related_rows() {
        let store = Store::open_in_memory().unwrap();
        let seg = vec![PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "hello".into(),
            false,
        )];
        store
            .record_turn_atomic(
                "id-1",
                "sess-del",
                Provider::Anthropic,
                "claude-sonnet-4",
                "/v1/messages",
                200,
                &UsageMetrics::default(),
                &CostBreakdown::default(),
                &BloatBreakdown::default(),
                &seg,
                true,
            )
            .unwrap();
        store
            .record_budget_event("sess-del", "cap", 1.0, 1.0)
            .unwrap();
        store.delete_session("sess-del").unwrap();

        assert!(store.list_sessions().unwrap().is_empty());
        assert!(store.get_session_turns("sess-del").unwrap().is_empty());
        assert!(store.get_session_misses("sess-del").unwrap().is_empty());
        assert!(store.get_budget_events("sess-del").unwrap().is_empty());
    }

    #[test]
    fn fingerprint_changes_on_write() {
        let store = Store::open_in_memory().unwrap();
        let fp0 = store.fingerprint().unwrap();
        store.ensure_session("sess-fp", Provider::OpenAi).unwrap();
        let fp1 = store.fingerprint().unwrap();
        assert_ne!(fp0, fp1);
    }

    #[test]
    fn global_stats_rolls_up_empty_and_multi_provider_sessions() {
        let store = Store::open_in_memory().unwrap();
        let empty = store.global_stats(5).unwrap();
        assert_eq!(empty.total_sessions, 0);
        assert_eq!(empty.total_turns, 0);
        assert_eq!(empty.total_cost_usd, 0.0);

        crate::demo::seed_demo_session(&store, "s-anthropic").unwrap();
        let seg = vec![PrefixSegment::new(
            0,
            SegmentKind::System,
            "system[0]".into(),
            "hello".into(),
            false,
        )];
        store
            .record_turn_atomic(
                "t-openai-1",
                "s-openai",
                Provider::OpenAi,
                "gpt-4.1",
                "/v1/chat/completions",
                200,
                &UsageMetrics {
                    input_tokens: 1000,
                    output_tokens: 200,
                    cache_read_tokens: 9000,
                    cache_write_tokens: 0,
                },
                &CostBreakdown {
                    total_usd: 0.25,
                    cache_savings_usd: 0.15,
                    cache_hit_ratio: 0.9,
                    ..Default::default()
                },
                &BloatBreakdown::default(),
                &seg,
                false,
            )
            .unwrap();

        let stats = store.global_stats(5).unwrap();
        assert_eq!(stats.total_sessions, 2);
        assert_eq!(stats.total_turns, 5);
        assert!((stats.total_cost_usd - 4.2415).abs() < 1e-4);
        assert_eq!(stats.by_provider.len(), 2);
        assert_eq!(stats.by_provider[0].provider, "anthropic");
        assert_eq!(stats.by_model[0].model, "claude-opus-4-20250514");
        assert_eq!(stats.by_miss_cause.len(), 2);
        assert_eq!(stats.top_sessions[0].id, "s-anthropic");
    }
}
