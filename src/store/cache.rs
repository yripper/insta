//! Metadata cache of 1:1 threads (who the peer is), and the challenge flag.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use super::Store;

const CHALLENGE_KEY: &str = "challenge_at";
/// When the inbox was last listed. Separate from row times: a chat fetched
/// on its own (by link) doesn't mean the inbox list is fresh.
const INBOX_AT_KEY: &str = "inbox_listed_at";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedThread {
    pub thread_id: String,
    pub peer_id: String,
    pub username: String,
    pub full_name: String,
    /// The id in instagram.com/direct/t/<id> links, when known.
    pub web_id: Option<String>,
    /// The user's chat with themselves. `peer_id`/`username` are then the user's own.
    pub is_self: bool,
    pub fetched_at: i64,
}

impl Store {
    /// Upserts: insta reads only the newest inbox pages, so threads not seen
    /// this time are kept, not dropped.
    pub fn put_threads(&self, threads: &[CachedThread]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for t in threads {
            tx.execute(
                "INSERT OR REPLACE INTO thread_cache (thread_id, peer_id, username, full_name, web_id, is_self, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![t.thread_id, t.peer_id, t.username, t.full_name, t.web_id, t.is_self, t.fetched_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Most recently seen first.
    pub fn cached_threads(&self) -> Result<Vec<CachedThread>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT thread_id, peer_id, username, full_name, web_id, is_self, fetched_at FROM thread_cache
             ORDER BY fetched_at DESC, thread_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CachedThread {
                thread_id: r.get(0)?,
                peer_id: r.get(1)?,
                username: r.get(2)?,
                full_name: r.get(3)?,
                web_id: r.get(4)?,
                is_self: r.get(5)?,
                fetched_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn threads_fetched_at(&self) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT MAX(fetched_at) FROM thread_cache", [], |r| r.get(0))?)
    }

    pub fn set_inbox_listed(&self, at: i64) -> Result<()> {
        self.conn()
            .execute("INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)", params![INBOX_AT_KEY, at.to_string()])?;
        Ok(())
    }

    pub fn inbox_listed_at(&self) -> Result<Option<i64>> {
        let raw: Option<String> =
            self.conn().query_row("SELECT value FROM kv WHERE key = ?1", [INBOX_AT_KEY], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|v| v.parse().ok()))
    }

    /// Up to `limit` cached threads in `category` other than `except` and the
    /// self-chat, most recently seen first.
    pub fn threads_in_category(&self, category: &str, except: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT c.thread_id FROM thread_cache c LEFT JOIN thread_state s ON s.thread_id = c.thread_id
             WHERE COALESCE(s.category, 'general') = ?1 AND c.thread_id != ?2 AND c.is_self = 0
             ORDER BY c.fetched_at DESC, c.thread_id LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![category, except, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Persisted so a daemon restart doesn't hit Instagram again after a challenge.
    pub fn set_challenge(&self, at: i64) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
            params![CHALLENGE_KEY, at.to_string()],
        )?;
        Ok(())
    }

    pub fn challenge_at(&self) -> Result<Option<i64>> {
        let raw: Option<String> =
            self.conn().query_row("SELECT value FROM kv WHERE key = ?1", [CHALLENGE_KEY], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|v| v.parse().ok()))
    }

    pub fn clear_challenge(&self) -> Result<()> {
        self.conn().execute("DELETE FROM kv WHERE key = ?1", [CHALLENGE_KEY])?;
        Ok(())
    }
}
