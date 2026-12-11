//! Transcripts and captions of posts and reels, keyed by post code, so a post
//! is sent to OpenAI once. Public post content, never DM text; kept until
//! deleted. Other people's words: never log any of it.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTranscriptItem {
    /// 1-based place of the video in the post (carousel order).
    pub index: u32,
    pub duration_ms: Option<u64>,
    pub transcript: String,
}

/// A post whose videos were all transcribed (or that has none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPost {
    pub code: String,
    pub author_username: String,
    pub author_name: String,
    /// Unix seconds.
    pub taken_at: i64,
    pub caption: Option<String>,
    /// False for a post with no video: kept so asking again costs nothing.
    pub has_audio: bool,
    /// Unix seconds.
    pub transcribed_at: i64,
    /// Video items only, by index.
    pub items: Vec<StoredTranscriptItem>,
}

const POST_COLS: &str = "code, author_username, author_name, taken_at, caption, has_audio, transcribed_at";

/// Both the caption, the author's username and any transcript can match.
/// `?1` is a LIKE pattern or NULL for no filter.
const SEARCH: &str = "FROM transcribed_posts p
     WHERE ?1 IS NULL
        OR p.caption LIKE ?1 ESCAPE '\\'
        OR p.author_username LIKE ?1 ESCAPE '\\'
        OR EXISTS (SELECT 1 FROM transcript_items i WHERE i.code = p.code AND i.transcript LIKE ?1 ESCAPE '\\')
     ORDER BY p.transcribed_at DESC, p.rowid DESC LIMIT ?2";

impl Store {
    /// The post and all its items in one transaction, replacing any earlier
    /// copy: a stored post is always complete.
    pub fn save_transcribed_post(&self, p: &StoredPost) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM transcript_items WHERE code = ?1", [&p.code])?;
        tx.execute(
            &format!("INSERT OR REPLACE INTO transcribed_posts ({POST_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![p.code, p.author_username, p.author_name, p.taken_at, p.caption, p.has_audio, p.transcribed_at],
        )?;
        for i in &p.items {
            tx.execute(
                "INSERT INTO transcript_items (code, item_index, duration_ms, transcript) VALUES (?1, ?2, ?3, ?4)",
                params![p.code, i.index, i.duration_ms.map(|d| i64::try_from(d).unwrap_or(i64::MAX)), i.transcript],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn transcribed_post(&self, code: &str) -> Result<Option<StoredPost>> {
        let conn = self.conn();
        let post = conn
            .query_row(&format!("SELECT {POST_COLS} FROM transcribed_posts WHERE code = ?1"), [code], post_row)
            .optional()?;
        post.map(|p| with_items(&conn, p)).transpose()
    }

    /// Up to `limit` posts, newest `transcribed_at` first. With `query`, only
    /// posts whose transcript, caption or author username contains it.
    /// SQLite's LIKE folds case for ASCII letters only.
    pub fn search_transcribed_posts(&self, query: Option<&str>, limit: usize) -> Result<Vec<StoredPost>> {
        let pattern = query.map(like_pattern);
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {POST_COLS} {SEARCH}"))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let posts = stmt.query_map(params![pattern, limit], post_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        posts.into_iter().map(|p| with_items(&conn, p)).collect()
    }
}

fn post_row(r: &Row<'_>) -> rusqlite::Result<StoredPost> {
    Ok(StoredPost {
        code: r.get(0)?,
        author_username: r.get(1)?,
        author_name: r.get(2)?,
        taken_at: r.get(3)?,
        caption: r.get(4)?,
        has_audio: r.get(5)?,
        transcribed_at: r.get(6)?,
        items: vec![],
    })
}

fn with_items(conn: &Connection, mut p: StoredPost) -> Result<StoredPost> {
    let mut stmt = conn.prepare(
        "SELECT item_index, duration_ms, transcript FROM transcript_items WHERE code = ?1 ORDER BY item_index",
    )?;
    let rows = stmt.query_map([&p.code], |r| {
        let duration_ms: Option<i64> = r.get(1)?;
        Ok(StoredTranscriptItem {
            index: r.get(0)?,
            duration_ms: duration_ms.and_then(|d| u64::try_from(d).ok()),
            transcript: r.get(2)?,
        })
    })?;
    p.items = rows.collect::<rusqlite::Result<_>>()?;
    Ok(p)
}

/// A LIKE pattern matching `q` anywhere, with `%`, `_` and the escape
/// character itself taken literally.
fn like_pattern(q: &str) -> String {
    let mut out = String::with_capacity(q.len() + 2);
    out.push('%');
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}
