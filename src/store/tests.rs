use super::*;

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000;

fn cached(id: &str, user: &str, at: i64) -> CachedThread {
    CachedThread {
        thread_id: id.into(),
        peer_id: format!("P{id}"),
        username: user.into(),
        full_name: format!("{user} name"),
        web_id: None,
        is_self: false,
        fetched_at: at,
    }
}

#[test]
fn migrations_are_idempotent_and_db_is_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.db");
    Store::open(&path).unwrap().set_watch("TH001", WatchLevel::Muted).unwrap();
    let s = Store::open(&path).unwrap();
    assert_eq!(s.thread_state("TH001").unwrap().watch, Some(WatchLevel::Muted));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn thread_state_defaults_and_keeps_watch_and_category_apart() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.thread_state("TH001").unwrap(), ThreadState { watch: None, category: "general".into() });
    s.set_category("TH001", "friends").unwrap();
    s.set_watch("TH001", WatchLevel::Normal).unwrap();
    assert_eq!(
        s.thread_state("TH001").unwrap(),
        ThreadState { watch: Some(WatchLevel::Normal), category: "friends".into() }
    );
    s.set_watch("TH002", WatchLevel::Muted).unwrap();
    assert_eq!(s.thread_state("TH002").unwrap().category, "general");
}

#[test]
fn labels_roundtrip_and_clear() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.label("TH001").unwrap(), None);
    let l = Label { label: LabelKind::Snoozed, snooze_until: Some(NOW), note: Some("later".into()), set_at_ts: 42 };
    s.set_label("TH001", &l).unwrap();
    assert_eq!(s.label("TH001").unwrap(), Some(l));
    let done = Label { label: LabelKind::Done, snooze_until: None, note: None, set_at_ts: 50 };
    s.set_label("TH001", &done).unwrap();
    assert_eq!(s.label("TH001").unwrap(), Some(done));
    assert!(s.clear_label("TH001").unwrap());
    assert!(!s.clear_label("TH001").unwrap());
    assert_eq!(s.label("TH001").unwrap(), None);
}

#[test]
fn thread_cache_upserts_and_lists_newest_first() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.threads_fetched_at().unwrap(), None);
    s.put_threads(&[cached("TH001", "ana", 10), cached("TH002", "bo", 20)]).unwrap();
    s.put_threads(&[cached("TH001", "ana_new", 30)]).unwrap();
    let all = s.cached_threads().unwrap();
    assert_eq!(all.iter().map(|t| t.thread_id.as_str()).collect::<Vec<_>>(), ["TH001", "TH002"]);
    assert_eq!(all[0].username, "ana_new");
    assert_eq!(s.threads_fetched_at().unwrap(), Some(30));
}

#[test]
fn threads_in_category_excludes_self_and_counts_default_general() {
    let s = Store::open_in_memory().unwrap();
    s.put_threads(&[cached("TH001", "a", 10), cached("TH002", "b", 20), cached("TH003", "c", 30)]).unwrap();
    s.set_category("TH003", "work").unwrap();
    assert_eq!(s.threads_in_category("general", "TH001", 3).unwrap(), ["TH002"]);
    assert_eq!(s.threads_in_category("work", "TH001", 3).unwrap(), ["TH003"]);
    assert!(s.threads_in_category("work", "TH003", 3).unwrap().is_empty());
}

#[test]
fn challenge_flag_roundtrips() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.challenge_at().unwrap(), None);
    s.set_challenge(NOW).unwrap();
    assert_eq!(s.challenge_at().unwrap(), Some(NOW));
    s.clear_challenge().unwrap();
    assert_eq!(s.challenge_at().unwrap(), None);
}

#[test]
fn profiles_and_notes_upsert() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.profile("general").unwrap(), None);
    s.save_profile("general", "casual", 1).unwrap();
    s.save_profile("general", "very casual", 2).unwrap();
    assert_eq!(s.profile("general").unwrap(), Some(VoiceEntry { body: "very casual".into(), updated_at: 2 }));
    assert_eq!(s.profile_dates().unwrap(), [("general".to_string(), 2)]);
    assert_eq!(s.notes("TH001").unwrap(), None);
    s.save_notes("TH001", "uses jaja", 3).unwrap();
    assert_eq!(s.notes("TH001").unwrap().unwrap().body, "uses jaja");
}

#[test]
fn own_counts_dedupe_exclude_sent_and_are_strictly_after() {
    let s = Store::open_in_memory().unwrap();
    let since = NOW - DAY;
    let at = |secs: i64| secs * 1_000_000;
    let items = vec![
        ("I001".to_string(), at(since)), // exactly at updated_at: not after
        ("I002".to_string(), at(since + 1)),
        ("I003".to_string(), at(since + 2)),
    ];
    s.record_own_activity("TH001", &items, NOW).unwrap();
    s.record_own_activity("TH001", &items, NOW).unwrap();
    assert_eq!(s.own_count_in_thread("TH001", since).unwrap(), 2);
    s.record_sent("I003", "TH001", at(since + 2)).unwrap();
    assert_eq!(s.own_count_in_thread("TH001", since).unwrap(), 1);
    assert_eq!(s.sent_ids("TH001").unwrap().into_iter().collect::<Vec<_>>(), ["I003"]);

    s.record_own_activity("TH002", &[("I010".into(), at(since + 5))], NOW).unwrap();
    s.set_category("TH002", "work").unwrap();
    assert_eq!(s.own_count_in_category("general", since).unwrap(), 1);
    assert_eq!(s.own_count_in_category("work", since).unwrap(), 1);
}

#[test]
fn old_own_activity_is_pruned() {
    let s = Store::open_in_memory().unwrap();
    let old = (NOW - OWN_ACTIVITY_KEEP_SECS - 1) * 1_000_000;
    s.record_own_activity("TH001", &[("I001".into(), old)], NOW).unwrap();
    assert_eq!(s.own_count_in_thread("TH001", 0).unwrap(), 0);
}

#[test]
fn web_ids_round_trip_and_inbox_listing_time_is_kept_apart() {
    let s = Store::open_in_memory().unwrap();
    let mut t = cached("TH001", "ana", 10);
    t.web_id = Some("W001".into());
    s.put_threads(&[t, cached("TH002", "bo", 20)]).unwrap();
    let all = s.cached_threads().unwrap();
    assert_eq!(all.iter().find(|t| t.thread_id == "TH001").unwrap().web_id.as_deref(), Some("W001"));
    assert_eq!(all.iter().find(|t| t.thread_id == "TH002").unwrap().web_id, None);
    assert_eq!(s.inbox_listed_at().unwrap(), None, "caching rows doesn't count as listing the inbox");
    s.set_inbox_listed(30).unwrap();
    assert_eq!(s.inbox_listed_at().unwrap(), Some(30));
}

#[test]
fn a_version_one_database_gains_the_web_id_column() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v1.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE thread_cache (thread_id TEXT PRIMARY KEY, peer_id TEXT NOT NULL, username TEXT NOT NULL,
             full_name TEXT NOT NULL, fetched_at INTEGER NOT NULL);
             INSERT INTO thread_cache VALUES ('TH001', 'U001', 'ana', '', 5);
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    let all = s.cached_threads().unwrap();
    assert_eq!((all[0].thread_id.as_str(), all[0].web_id.as_deref()), ("TH001", None));
}

#[test]
fn a_version_two_database_gains_is_self_and_it_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v2.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE thread_cache (thread_id TEXT PRIMARY KEY, peer_id TEXT NOT NULL, username TEXT NOT NULL,
             full_name TEXT NOT NULL, fetched_at INTEGER NOT NULL, web_id TEXT);
             INSERT INTO thread_cache VALUES ('TH001', 'U001', 'ana', '', 5, NULL);
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert!(!s.cached_threads().unwrap()[0].is_self, "existing rows are chats with people");
    let mut me = cached("TH000", "me", 10);
    me.is_self = true;
    s.put_threads(&[me]).unwrap();
    let all = s.cached_threads().unwrap();
    assert!(all.iter().find(|t| t.thread_id == "TH000").unwrap().is_self);
}

#[test]
fn the_self_chat_is_kept_out_of_category_samples_and_counts() {
    let s = Store::open_in_memory().unwrap();
    let mut me = cached("TH000", "me", 30);
    me.is_self = true;
    s.put_threads(&[me, cached("TH001", "a", 10), cached("TH002", "b", 20)]).unwrap();
    assert_eq!(s.threads_in_category("general", "TH001", 3).unwrap(), ["TH002"]);
    s.record_own_activity("TH000", &[("I001".into(), NOW * 1_000_000)], NOW).unwrap();
    s.record_own_activity("TH002", &[("I002".into(), NOW * 1_000_000)], NOW).unwrap();
    assert_eq!(s.own_count_in_category("general", NOW - DAY).unwrap(), 1);
}

// --- Post transcripts ---

fn item(index: u32, transcript: &str) -> StoredTranscriptItem {
    StoredTranscriptItem { index, duration_ms: Some(61_000), transcript: transcript.into() }
}

fn stored(code: &str, at: i64, caption: Option<&str>, items: Vec<StoredTranscriptItem>) -> StoredPost {
    StoredPost {
        code: code.into(),
        author_username: "ana".into(),
        author_name: "Ana Example".into(),
        taken_at: NOW - DAY,
        caption: caption.map(str::to_string),
        has_audio: !items.is_empty(),
        transcribed_at: at,
        items,
    }
}

fn codes(posts: &[StoredPost]) -> Vec<&str> {
    posts.iter().map(|p| p.code.as_str()).collect()
}

#[test]
fn a_version_three_database_gains_the_transcript_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v3.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE thread_cache (thread_id TEXT PRIMARY KEY, peer_id TEXT NOT NULL, username TEXT NOT NULL,
             full_name TEXT NOT NULL, fetched_at INTEGER NOT NULL, web_id TEXT, is_self INTEGER NOT NULL DEFAULT 0);
             INSERT INTO thread_cache VALUES ('TH001', 'U001', 'ana', '', 5, NULL, 0);
             PRAGMA user_version = 3;",
        )
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.cached_threads().unwrap()[0].thread_id, "TH001", "existing rows survive");
    assert_eq!(s.transcribed_post("P001").unwrap(), None);
    s.save_transcribed_post(&stored("P001", NOW, None, vec![item(1, "hello world")])).unwrap();
    drop(s);
    let again = Store::open(&path).unwrap();
    assert_eq!(again.transcribed_post("P001").unwrap().unwrap().items[0].transcript, "hello world", "persists");
}

#[test]
fn transcribed_posts_round_trip_and_replace() {
    let s = Store::open_in_memory().unwrap();
    let mut p = stored("P001", NOW, Some("fake caption"), vec![item(2, "second"), item(1, "first")]);
    p.items[0].duration_ms = None;
    s.save_transcribed_post(&p).unwrap();
    let got = s.transcribed_post("P001").unwrap().unwrap();
    assert_eq!(got.items.iter().map(|i| i.index).collect::<Vec<_>>(), [1, 2], "items in post order");
    assert_eq!(got.items[1].duration_ms, None);
    assert_eq!(got.items[0].duration_ms, Some(61_000));
    assert_eq!((got.caption.as_deref(), got.has_audio, got.transcribed_at), (Some("fake caption"), true, NOW));

    let photo = stored("P001", NOW + 1, None, vec![]);
    s.save_transcribed_post(&photo).unwrap();
    assert_eq!(s.transcribed_post("P001").unwrap().unwrap(), photo, "a new copy replaces items too");
    assert_eq!(s.transcribed_post("p001").unwrap(), None, "codes are case-sensitive");
}

#[test]
fn a_post_is_saved_with_all_its_items_or_not_at_all() {
    let s = Store::open_in_memory().unwrap();
    let broken = stored("P001", NOW, None, vec![item(1, "hello world"), item(1, "duplicate index")]);
    assert!(s.save_transcribed_post(&broken).is_err());
    assert_eq!(s.transcribed_post("P001").unwrap(), None);
    assert!(s.search_transcribed_posts(Some("hello"), 10).unwrap().is_empty(), "no orphan items either");

    s.save_transcribed_post(&stored("P002", NOW, None, vec![item(1, "kept")])).unwrap();
    assert!(s.save_transcribed_post(&stored("P002", NOW, None, vec![item(1, "a"), item(1, "b")])).is_err());
    assert_eq!(s.transcribed_post("P002").unwrap().unwrap().items[0].transcript, "kept", "the old copy stays");
}

#[test]
fn transcript_search_matches_transcript_caption_and_username_case_insensitively() {
    let s = Store::open_in_memory().unwrap();
    s.save_transcribed_post(&stored("P001", NOW - 3, None, vec![item(1, "fake"), item(2, "Hello World")])).unwrap();
    s.save_transcribed_post(&stored("P002", NOW - 2, Some("a HELLO caption"), vec![])).unwrap();
    let mut by_user = stored("P003", NOW - 1, None, vec![item(1, "nothing")]);
    by_user.author_username = "hello_fan".into();
    s.save_transcribed_post(&by_user).unwrap();
    s.save_transcribed_post(&stored("P004", NOW, Some("other"), vec![item(1, "other")])).unwrap();

    assert_eq!(codes(&s.search_transcribed_posts(Some("hello"), 10).unwrap()), ["P003", "P002", "P001"]);
    assert_eq!(codes(&s.search_transcribed_posts(Some("WORLD"), 10).unwrap()), ["P001"]);
    assert!(s.search_transcribed_posts(Some("absent"), 10).unwrap().is_empty());
    let all = s.search_transcribed_posts(None, 10).unwrap();
    assert_eq!(codes(&all), ["P004", "P003", "P002", "P001"], "newest transcribed first");
    assert_eq!(all[3].items.len(), 2, "items come along");
}

#[test]
fn transcript_search_takes_like_wildcards_literally() {
    let s = Store::open_in_memory().unwrap();
    s.save_transcribed_post(&stored("P001", NOW, None, vec![item(1, "100% sure")])).unwrap();
    s.save_transcribed_post(&stored("P002", NOW - 1, None, vec![item(1, "snake_case")])).unwrap();
    s.save_transcribed_post(&stored("P003", NOW - 2, None, vec![item(1, "back\\slash")])).unwrap();
    s.save_transcribed_post(&stored("P004", NOW - 3, None, vec![item(1, "100 percent, snakeXcase")])).unwrap();
    assert_eq!(codes(&s.search_transcribed_posts(Some("100%"), 10).unwrap()), ["P001"]);
    assert_eq!(codes(&s.search_transcribed_posts(Some("%"), 10).unwrap()), ["P001"]);
    assert_eq!(codes(&s.search_transcribed_posts(Some("e_c"), 10).unwrap()), ["P002"]);
    assert_eq!(codes(&s.search_transcribed_posts(Some("k\\s"), 10).unwrap()), ["P003"]);
    assert_eq!(codes(&s.search_transcribed_posts(Some("'; DROP TABLE x; --"), 10).unwrap()), Vec::<&str>::new());
}

#[test]
fn transcript_listing_honors_the_limit_and_breaks_ties_by_save_order() {
    let s = Store::open_in_memory().unwrap();
    for code in ["P001", "P002", "P003"] {
        s.save_transcribed_post(&stored(code, NOW, None, vec![])).unwrap();
    }
    assert_eq!(codes(&s.search_transcribed_posts(None, 2).unwrap()), ["P003", "P002"]);
    assert!(s.search_transcribed_posts(None, 0).unwrap().is_empty());
}
