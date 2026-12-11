use anyhow::Result;
use rusqlite::Connection;

/// Each entry upgrades `user_version` N to N+1. Append only; never edit a shipped one.
/// Times: `*_ts` columns are Instagram item times in microseconds; `fetched_at`,
/// `updated_at`, `snooze_until`, `taken_at` and `transcribed_at` are unix seconds.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE thread_state (
        thread_id TEXT PRIMARY KEY,
        watch TEXT,
        category TEXT NOT NULL DEFAULT 'general'
    );
    CREATE TABLE labels (
        thread_id TEXT PRIMARY KEY,
        label TEXT NOT NULL,
        snooze_until INTEGER,
        note TEXT,
        set_at_ts INTEGER NOT NULL
    );
    CREATE TABLE thread_cache (
        thread_id TEXT PRIMARY KEY,
        peer_id TEXT NOT NULL,
        username TEXT NOT NULL,
        full_name TEXT NOT NULL,
        fetched_at INTEGER NOT NULL
    );
    CREATE TABLE tone_profiles (
        category TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE chat_notes (
        thread_id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE own_activity (
        item_id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        ts INTEGER NOT NULL
    );
    CREATE INDEX own_activity_thread_ts ON own_activity (thread_id, ts);
    CREATE TABLE sent_items (
        item_id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        ts INTEGER NOT NULL
    );
    CREATE TABLE kv (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
    // The id in instagram.com/direct/t/<id> links (Instagram's thread_key).
    "ALTER TABLE thread_cache ADD COLUMN web_id TEXT;",
    // The user's chat with themselves: cached so it can be read, but kept out
    // of voice samples and counts.
    "ALTER TABLE thread_cache ADD COLUMN is_self INTEGER NOT NULL DEFAULT 0;",
    // Transcripts and captions of public posts/reels (never DM text), so a
    // post is paid for once. A post row exists only once all its videos were
    // transcribed; photo-only posts have a row and no items.
    "CREATE TABLE transcribed_posts (
        code TEXT PRIMARY KEY,
        author_username TEXT NOT NULL,
        author_name TEXT NOT NULL,
        taken_at INTEGER NOT NULL,
        caption TEXT,
        has_audio INTEGER NOT NULL,
        transcribed_at INTEGER NOT NULL
    );
    CREATE INDEX transcribed_posts_at ON transcribed_posts (transcribed_at);
    CREATE TABLE transcript_items (
        code TEXT NOT NULL,
        item_index INTEGER NOT NULL,
        duration_ms INTEGER,
        transcript TEXT NOT NULL,
        PRIMARY KEY (code, item_index)
    );",
];

pub fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        conn.execute_batch(&format!("BEGIN; {sql} PRAGMA user_version = {}; COMMIT;", i + 1))?;
    }
    Ok(())
}
