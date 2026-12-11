use super::*;
use crate::domain::clock::fake::{FakeTimer, SeqGaps};
use crate::domain::send_queue::Step;
use crate::ig::fake::{
    FakeData, FakeInstagram, ME_ID, dm, group, hit, me, photo_item, post, profile, self_chat, text, user, video_item,
    voice,
};
use crate::ig::types::IgError;
use crate::whisper::WhisperError;
use crate::whisper::fake::FakeWhisper;

const NOW: i64 = 1_800_000_000;

fn us(secs: i64) -> i64 {
    secs * 1_000_000
}

struct Rig {
    api: Arc<FakeInstagram>,
    store: Arc<Store>,
    queue: Arc<SendQueue>,
    whisper: Arc<FakeWhisper>,
    /// Temp home whose `media/` get_post downloads into; removed on drop.
    home: tempfile::TempDir,
    a: Actions,
}

fn data() -> FakeData {
    let mut d = FakeData {
        threads: vec![
            dm("TH001", user("U001", "ana", "Ana Example"), us(NOW - 10), false),
            group("TH900", us(NOW - 20)),
            dm("TH002", user("U002", "bo", "Bo Example"), us(NOW - 30), true),
            dm("TH003", user("U003", "cy", ""), us(NOW - 40), false),
        ],
        ..Default::default()
    };
    d.messages.insert(
        "TH001".into(),
        vec![
            text("I012", us(NOW - 10), "U001", "fake question?"),
            text("I011", us(NOW - 11), "U001", "fake hello"),
            text("I010", us(NOW - 12), ME_ID, "fake mine"),
            voice("I009", us(NOW - 13), "U001", "https://cdn.example.com/v1", 12_000),
        ],
    );
    d.messages.insert("TH002".into(), vec![text("I020", us(NOW - 30), ME_ID, "fake reply")]);
    d.messages.insert("TH003".into(), vec![text("I030", us(NOW - 40), "U003", "fake ping")]);
    d.media.insert("https://cdn.example.com/v1".into(), b"\0\0\0\x18ftypM4A ".to_vec());
    d
}

fn rig_with(d: FakeData, whisper: FakeWhisper) -> Rig {
    rig_as(d, whisper, me())
}

fn rig_as(d: FakeData, whisper: FakeWhisper, me: Me) -> Rig {
    build_rig(d, whisper, me, false)
}

/// With `db_on_disk`, the store lives at `<home>/insta.db` like the daemon's.
fn build_rig(d: FakeData, whisper: FakeWhisper, me: Me, db_on_disk: bool) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let api = Arc::new(FakeInstagram::new(d));
    let store = Arc::new(
        if db_on_disk { Store::open(&home.path().join("insta.db")) } else { Store::open_in_memory() }.unwrap(),
    );
    let timer = Arc::new(FakeTimer::at(NOW * 1000));
    let queue = Arc::new(SendQueue::new(store.clone(), timer.clone(), Arc::new(SeqGaps::new(&[20_000]))));
    queue.attach(api.clone());
    let whisper = Arc::new(whisper);
    let a =
        Actions::new(api.clone(), store.clone(), me, queue.clone(), whisper.clone(), timer, home.path().join("media"));
    Rig { api, store, queue, whisper, home, a }
}

fn rig() -> Rig {
    rig_with(data(), FakeWhisper::new(Ok("fake transcript".into())))
}

#[tokio::test]
async fn pending_lists_one_to_one_chats_where_they_wrote_last() {
    let r = rig();
    let p = r.a.pending(None).await.unwrap();
    let ids: Vec<&str> = p.chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["TH001", "TH003"]);
    let first = &p.chats[0];
    assert_eq!(first.name, "@ana (Ana Example)");
    let texts: Vec<&str> = first.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["fake hello", "fake question?"], "their messages since mine, oldest first");
    assert!(!first.more_before);
    assert_eq!(r.api.count("mark_seen"), 0, "pending never marks seen");
}

#[tokio::test]
async fn pending_respects_labels_and_clears_ended_ones() {
    let r = rig();
    r.a.set_label("ana", LabelKind::Done, None, None).await.unwrap();
    let ids = |p: PendingReport| p.chats.into_iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(ids(r.a.pending(None).await.unwrap()), ["TH003"]);
    // A new incoming message clears done.
    r.api.data.lock().unwrap().threads[0].last_activity_ts = us(NOW - 5);
    assert_eq!(ids(r.a.pending(None).await.unwrap()), ["TH001", "TH003"]);
    assert_eq!(r.store.label("TH001").unwrap(), None, "ended label deleted");
}

#[tokio::test]
async fn pending_survives_a_broken_chat_but_not_a_dead_session() {
    let r = rig();
    r.api.data.lock().unwrap().fail_once.push_back(("thread TH001".into(), IgError::Http("boom".into())));
    let p = r.a.pending(None).await.unwrap();
    assert!(p.chats[0].error.is_some());
    assert_eq!(p.chats[1].messages.len(), 1);
    r.api.data.lock().unwrap().fail_once.push_back(("thread TH001".into(), IgError::NeedsLogin));
    assert!(r.a.pending(None).await.unwrap_err().is_fatal());
}

#[tokio::test]
async fn read_history_is_oldest_first_with_newest_ts_and_records_own_activity() {
    let r = rig();
    let h = r.a.read_history("@ana", 30, None).await.unwrap();
    assert_eq!(h.chat_id, "TH001");
    assert_eq!(h.messages.first().unwrap().id, "I009");
    assert_eq!(h.newest_ts, Some(us(NOW - 10)));
    assert_eq!(h.messages[0].text, "[voice 0:12] — call transcribe_voice");
    assert_eq!(r.store.own_count_in_thread("TH001", NOW - 100).unwrap(), 1);
    assert_eq!(r.api.count("mark_seen"), 0);
}

#[tokio::test]
async fn groups_cannot_be_resolved() {
    let r = rig();
    assert!(matches!(r.a.read_history("TH900", 10, None).await, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn mark_read_marks_newest_or_given_item() {
    let r = rig();
    assert_eq!(r.a.mark_read("ana", None).await.unwrap().marked_seen_until, "I012");
    r.a.mark_read("ana", Some("I011")).await.unwrap();
    assert_eq!(r.api.calls().iter().filter(|c| c.starts_with("mark_seen")).count(), 2);
    assert_eq!(r.api.count("mark_seen TH001 I011"), 1);
}

#[tokio::test]
async fn send_enqueues_and_the_worker_sends() {
    let r = rig();
    let e = r.a.send("ana", "fake answer", Some(us(NOW - 10))).await.unwrap();
    assert_eq!(e.position, 1);
    assert_eq!(r.api.count("send_text"), 0);
    while r.queue.step().await != Step::Idle {}
    let st = r.a.send_status(Some(e.job_id)).unwrap();
    assert!(st.jobs[0].marked_seen);
    assert_eq!(r.api.count("send_text TH001"), 1);
}

#[tokio::test]
async fn send_to_ambiguous_name_is_refused() {
    let mut d = data();
    d.threads.push(dm("TH004", user("U004", "anabel", ""), us(NOW - 50), false));
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    assert!(matches!(r.a.send("an", "x", None).await, Err(Error::Ambiguous { .. })));
    assert_eq!(r.queue.queued_count(), 0);
}

#[tokio::test]
async fn set_label_validates_inputs() {
    let r = rig();
    assert!(r.a.set_label("ana", LabelKind::Snoozed, None, None).await.is_err());
    assert!(r.a.set_label("ana", LabelKind::Snoozed, None, Some(NOW - 1)).await.is_err());
    assert!(r.a.set_label("ana", LabelKind::Done, None, Some(NOW + 60)).await.is_err());
    assert!(r.a.set_label("ana", LabelKind::Waiting, Some("x".repeat(501)), None).await.is_err());
    let ok = r.a.set_label("ana", LabelKind::Snoozed, Some("after lunch".into()), Some(NOW + 60)).await.unwrap();
    assert_eq!(ok.label.unwrap().set_at_ts, us(NOW - 10), "set at the newest message");
    r.a.clear_label("ana").await.unwrap();
    assert_eq!(r.store.label("TH001").unwrap(), None);
}

#[tokio::test]
async fn watch_and_category_and_listing() {
    let r = rig();
    r.a.set_watch("cy", WatchLevel::Muted).await.unwrap();
    let names: Vec<String> = r.a.list_chats(None, None, 30).await.unwrap().into_iter().map(|c| c.id).collect();
    assert_eq!(names, ["TH001", "TH002"], "groups and muted hidden");
    let found = r.a.list_chats(Some("@cy"), None, 30).await.unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].muted);
    assert!(r.a.set_category("ana", "Friends").await.is_err());
    r.a.set_category("ana", "friends").await.unwrap();
    assert_eq!(r.store.thread_state("TH001").unwrap().category, "friends");
    assert_eq!(r.a.list_chats(None, None, 1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn get_voice_returns_samples_when_learning_is_needed() {
    let r = rig();
    let v = r.a.get_voice("ana").await.unwrap();
    assert!(v.context.needs_learning && v.context.notes_stale);
    let chat: Vec<&str> = v.my_messages_in_chat.as_ref().unwrap().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(chat, ["I010"]);
    let cat: Vec<&str> = v.my_messages_in_category.as_ref().unwrap().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(cat, ["I020"], "other general chats, live");
    let json = serde_json::to_value(&v).unwrap();
    assert!(json.get("needsLearning").is_some() && json.get("my_messages_in_chat").is_some());
}

#[tokio::test]
async fn get_voice_fetches_nothing_when_profile_and_notes_are_fresh() {
    let r = rig();
    r.a.save_profile("general", "casual").unwrap();
    r.a.save_chat_notes("ana", "jaja").await.unwrap();
    let before = r.api.count("thread");
    let v = r.a.get_voice("ana").await.unwrap();
    assert!(!v.context.needs_learning && !v.context.notes_stale);
    assert!(v.my_messages_in_chat.is_none() && v.my_messages_in_category.is_none());
    assert_eq!(r.api.count("thread"), before);
}

#[tokio::test]
async fn get_voice_with_profile_but_no_notes_samples_chat_only() {
    let r = rig();
    r.a.save_profile("general", "casual").unwrap();
    let v = r.a.get_voice("ana").await.unwrap();
    assert!(!v.context.needs_learning && v.context.notes_stale);
    assert!(v.my_messages_in_chat.is_some() && v.my_messages_in_category.is_none());
}

#[tokio::test]
async fn voice_samples_exclude_messages_insta_sent() {
    let r = rig();
    r.store.record_sent("I010", "TH001", us(NOW - 12)).unwrap();
    assert!(r.a.get_my_messages(Some("ana"), None, 60).await.unwrap().is_empty());
}

#[tokio::test]
async fn get_my_messages_needs_exactly_one_source_and_save_validates() {
    let r = rig();
    assert!(r.a.get_my_messages(None, None, 10).await.is_err());
    assert!(r.a.get_my_messages(Some("ana"), Some("general"), 10).await.is_err());
    assert!(r.a.get_my_messages(None, Some("Bad Slug"), 10).await.is_err());
    r.a.read_history("ana", 5, None).await.unwrap(); // fills the cache
    assert_eq!(r.a.get_my_messages(None, Some("general"), 10).await.unwrap().len(), 2);
    assert!(r.a.save_profile("general", "").is_err());
    assert!(r.a.save_profile("general", &"x".repeat(4_001)).is_err());
    assert!(r.a.save_chat_notes("ana", &"x".repeat(2_001)).await.is_err());
    r.a.save_profile("general", "x").unwrap();
    assert!(r.a.list_stale_profiles().unwrap().is_empty());
}

#[tokio::test]
async fn transcribe_voice_fetches_media_and_returns_text() {
    let r = rig();
    let t = r.a.transcribe_voice("ana", "I009").await.unwrap();
    assert_eq!(t.text, "fake transcript");
    assert_eq!(t.duration.as_deref(), Some("0:12"));
    assert_eq!(r.whisper.calls.lock().unwrap()[0].1, "voice.m4a");
    assert_eq!(r.api.count("fetch_media"), 1);
}

#[tokio::test]
async fn transcribe_voice_refuses_non_voice_and_missing_key() {
    let r = rig();
    assert!(matches!(r.a.transcribe_voice("ana", "I012").await, Err(Error::Invalid(_))));
    assert!(matches!(r.a.transcribe_voice("ana", "I999").await, Err(Error::Invalid(_))));
    let nokey = rig_with(data(), FakeWhisper::new(Err(WhisperError::MissingKey)));
    let e = nokey.a.transcribe_voice("ana", "I009").await.unwrap_err();
    assert!(e.to_string().contains("insta set-openai-key"));
    assert_eq!(nokey.api.count("fetch_media"), 0, "no download without a key");
}

#[test]
fn since_my_last_takes_their_trailing_run() {
    let page = vec![text("I3", 3, "U001", "c"), text("I2", 2, "U001", "b"), text("I1", 1, ME_ID, "a")];
    let (msgs, more) = since_my_last(&page);
    assert_eq!(msgs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["I2", "I3"]);
    assert!(!more);
    let (all, more) = since_my_last(&page[..2]);
    assert_eq!(all.len(), 2);
    assert!(more);
    assert_eq!(since_my_last(&[]), (vec![], false));
}

#[tokio::test]
async fn pending_and_list_chats_filter_by_category() {
    let r = rig();
    r.a.set_category("cy", "dating").await.unwrap();
    let p = r.a.pending(Some("dating")).await.unwrap();
    assert_eq!(p.chats.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH003"]);
    assert!(r.a.pending(Some("friends")).await.unwrap().chats.is_empty());
    assert!(r.a.pending(Some("Not A Slug")).await.is_err());

    let l = r.a.list_chats(None, Some("dating"), 30).await.unwrap();
    assert_eq!(l.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH003"]);
    assert_eq!(l[0].category, "dating");
    let general = r.a.list_chats(None, Some("general"), 30).await.unwrap();
    assert_eq!(general.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH001", "TH002"]);
    assert!(r.a.list_chats(Some("ana"), Some("dating"), 30).await.unwrap().is_empty());
}

#[tokio::test]
async fn pending_category_filter_still_clears_ended_labels_everywhere() {
    let r = rig();
    r.store
        .set_label("TH001", &Label { label: LabelKind::Done, snooze_until: None, note: None, set_at_ts: 0 })
        .unwrap();
    r.a.pending(Some("dating")).await.unwrap();
    assert_eq!(r.store.label("TH001").unwrap(), None, "a newer message ended the done label");
}

fn old_chat_data() -> FakeData {
    let mut d = data();
    for i in 0..70 {
        d.threads.push(dm(
            &format!("TH5{i:02}"),
            user(&format!("U5{i:02}"), &format!("filler{i:02}"), ""),
            us(NOW - 100 - i),
            true,
        ));
    }
    let mut old = dm("TH777", user("U777", "oldflame", "Old Flame"), us(NOW - 9_000), false);
    old.web_id = Some("7770".into());
    d.threads.push(old);
    d.messages.insert("TH777".into(), vec![text("I777", us(NOW - 9_000), "U777", "fake old hello")]);
    d
}

#[tokio::test]
async fn list_chats_reaches_old_chats_by_name_or_link() {
    let r = rig_with(old_chat_data(), FakeWhisper::new(Ok(String::new())));
    let by_name = r.a.list_chats(Some("Old Flame"), None, 30).await.unwrap();
    assert_eq!(by_name.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH777"]);
    assert_eq!(by_name[0].link.as_deref(), Some("https://www.instagram.com/direct/t/7770/"));

    let r = rig_with(old_chat_data(), FakeWhisper::new(Ok(String::new())));
    let by_link = r.a.list_chats(Some("https://www.instagram.com/direct/t/7770/"), None, 30).await.unwrap();
    assert_eq!(by_link.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH777"]);
    assert_eq!(r.api.count("thread_info 7770"), 1);
    // The link now works everywhere a chat is named.
    assert_eq!(r.a.read_history("instagram.com/direct/t/7770", 10, None).await.unwrap().chat_id, "TH777");
}

#[tokio::test]
async fn list_chats_matches_recent_chats_by_web_id_without_extra_calls() {
    let mut d = data();
    d.threads[0].web_id = Some("1010".into());
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    let got = r.a.list_chats(Some("/direct/t/1010/"), None, 30).await.unwrap();
    assert_eq!(got.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH001"]);
    assert_eq!(r.api.count("thread_info"), 0);
}

#[tokio::test]
async fn search_people_marks_known_chats() {
    let mut d = data();
    d.people = vec![hit("U001", "ana", "Ana Example"), hit("U900", "anais", "")];
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    r.a.list_chats(None, None, 30).await.unwrap();
    let got = r.a.search_people("@ana", 10).await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].chat_id.as_deref(), Some("TH001"));
    assert_eq!(got[1].chat_id, None);
    assert_eq!(r.a.search_people("ana", 1).await.unwrap().len(), 1);
    assert!(r.a.search_people(" @ ", 10).await.is_err());
}

#[tokio::test]
async fn get_profile_by_handle_or_link_with_chat_id() {
    let mut d = data();
    d.profiles.insert("ana".into(), profile("U001", "ana", 1_234));
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    r.a.list_chats(None, None, 30).await.unwrap();
    let p = r.a.get_profile("https://www.instagram.com/Ana/?hl=es").await.unwrap();
    assert_eq!(p.profile.follower_count, Some(1_234));
    assert_eq!(p.chat_id.as_deref(), Some("TH001"));
    assert_eq!(p.link, "https://www.instagram.com/ana/");
    assert_eq!(r.api.count("profile ana"), 1);
    assert!(matches!(r.a.get_profile("@nobody").await, Err(Error::Invalid(m)) if m.contains("no account")));
    assert!(r.a.get_profile("bad name").await.is_err());
    assert_eq!(r.api.count("profile"), 2, "an invalid name never reaches Instagram");
}

// --- Self-chat ---

fn selfuser() -> Me {
    Me { user_id: ME_ID.into(), username: "selfuser".into() }
}

fn self_chat_data() -> FakeData {
    let mut d = data();
    let mut t = self_chat("TH050", us(NOW - 5), true);
    t.web_id = Some("2050".into());
    d.threads.insert(0, t);
    d.messages.insert("TH050".into(), vec![text("I050", us(NOW - 5), ME_ID, "fake saved note")]);
    d
}

fn self_rig() -> Rig {
    rig_as(self_chat_data(), FakeWhisper::new(Ok(String::new())), selfuser())
}

#[tokio::test]
async fn the_self_chat_resolves_by_me_own_username_id_and_link() {
    let r = self_rig();
    for name in ["me", "@selfuser", "TH050", "2050", "https://www.instagram.com/direct/t/2050/"] {
        let h = r.a.read_history(name, 10, None).await.unwrap();
        assert_eq!(h.chat_id, "TH050", "{name}");
        assert_eq!(h.chat, "me (@selfuser)");
        assert!(matches!(h.messages[0].from, crate::domain::render::Sender::Me(_)));
    }
    assert_eq!(r.api.count("mark_seen"), 0, "reading the self-chat marks nothing seen");
}

#[tokio::test]
async fn the_self_chat_is_listed_marked_and_never_pending() {
    let r = self_rig();
    let all = r.a.list_chats(None, None, 30).await.unwrap();
    let me_chat = all.iter().find(|c| c.id == "TH050").unwrap();
    assert!(me_chat.is_self);
    assert_eq!((me_chat.name.as_str(), me_chat.username.as_str()), ("me (@selfuser)", "selfuser"));
    let json = serde_json::to_value(me_chat).unwrap();
    assert_eq!(json["self"], true);
    assert!(serde_json::to_value(all.iter().find(|c| c.id == "TH001").unwrap()).unwrap().get("self").is_none());

    let only = r.a.list_chats(Some("me"), None, 30).await.unwrap();
    assert_eq!(only.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["TH050"]);

    // Even with an unread item from "someone else", it's never owed.
    r.api.data.lock().unwrap().threads[0].last_item_from_me = false;
    let p = r.a.pending(None).await.unwrap();
    assert!(p.chats.iter().all(|c| c.id != "TH050"));
}

#[tokio::test]
async fn voice_and_category_refuse_the_self_chat_but_labels_are_harmless() {
    let r = self_rig();
    for err in [
        r.a.get_voice("me").await.unwrap_err(),
        r.a.set_category("me", "friends").await.unwrap_err(),
        r.a.save_chat_notes("me", "fake notes").await.unwrap_err(),
        r.a.get_my_messages(Some("me"), None, 10).await.unwrap_err(),
    ] {
        assert!(matches!(err, Error::Invalid(_)), "{err}");
        assert!(err.to_string().contains("themselves"), "{err}");
    }
    assert_eq!(r.store.thread_state("TH050").unwrap().category, "general");
    r.a.set_label("me", LabelKind::Done, None, None).await.unwrap();
}

#[tokio::test]
async fn category_voice_samples_skip_the_self_chat() {
    let r = self_rig();
    r.a.list_chats(None, None, 30).await.unwrap();
    // Leave the self-chat as the only other general chat, so a sample would reach it.
    r.a.set_category("bo", "work").await.unwrap();
    r.a.set_category("cy", "work").await.unwrap();
    let got = r.a.get_my_messages(None, Some("general"), 60).await.unwrap();
    assert!(r.api.count("thread TH001") > 0);
    assert!(got.iter().all(|m| m.chat_id != "TH050"));
    assert_eq!(r.api.count("thread TH050"), 0);
}

// --- Posts ---

const CDN: &str = "https://scontent.cdninstagram.com/fake";
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

fn grid_post(i: usize) -> Post {
    let mut p = post(
        &format!("P{i:03}"),
        user("U001", "ana", "Ana Example"),
        1_700_000_000 - i as i64,
        Some("fake caption"),
        vec![photo_item(&format!("{CDN}/{i}.jpg"))],
    );
    p.pinned = i == 1;
    p
}

fn posts_data() -> FakeData {
    let mut d = data();
    d.grids.insert("ana".into(), (1..=15).map(grid_post).collect());
    d.grids.insert("empty".into(), vec![]);
    d.grids.insert("hidden".into(), vec![]);
    d.profiles.insert("empty".into(), profile("U010", "empty", 5));
    let mut hidden = profile("U011", "hidden", 5);
    hidden.is_private = true;
    d.profiles.insert("hidden".into(), hidden);
    let carousel = post(
        "P100",
        user("U001", "ana", "Ana Example"),
        1_700_000_000,
        Some("fake full caption"),
        vec![photo_item(&format!("{CDN}/1.jpg")), video_item(&format!("{CDN}/2.jpg"), 61_400)],
    );
    d.posts.insert("P100".into(), carousel);
    d.media.insert(format!("{CDN}/1.jpg"), JPEG.to_vec());
    d.media.insert(format!("{CDN}/2.jpg"), JPEG.to_vec());
    d
}

fn posts_rig() -> Rig {
    rig_with(posts_data(), FakeWhisper::new(Ok(String::new())))
}

fn positions(l: &PostList) -> Vec<usize> {
    l.posts.iter().map(|p| p.position).collect()
}

#[tokio::test]
async fn list_posts_numbers_the_grid_across_pages_with_pinned_flagged() {
    let r = posts_rig();
    let first = r.a.list_posts("@ana", 12, None).await.unwrap();
    assert_eq!(first.user, "ana");
    assert_eq!(positions(&first), (1..=12).collect::<Vec<_>>());
    assert!(first.posts[0].pinned && !first.posts[1].pinned);
    let p = &first.posts[0];
    assert_eq!((p.code.as_str(), p.link.as_str()), ("P001", "https://www.instagram.com/p/P001/"));
    assert_eq!((p.kind, p.items, p.like_count, p.comment_count), (PostKind::Photo, 1, Some(3), Some(1)));
    assert_eq!(p.date, "2023-11-14T22:13:19Z");
    let next = r.a.list_posts("https://www.instagram.com/ana/", 12, first.next_cursor.as_deref()).await.unwrap();
    assert_eq!(positions(&next), [13, 14, 15]);
    assert_eq!(next.next_cursor, None);
    assert_eq!(r.api.count("user_posts"), 2);
    assert_eq!(r.api.count("profile"), 0, "a non-empty grid never fetches the profile");
}

#[tokio::test]
async fn list_posts_caps_the_limit_and_resumes_mid_page() {
    let r = posts_rig();
    assert_eq!(r.a.list_posts("ana", 50, None).await.unwrap().posts.len(), POSTS_PAGE);
    let five = r.a.list_posts("ana", 5, None).await.unwrap();
    assert_eq!(positions(&five), [1, 2, 3, 4, 5]);
    let more = r.a.list_posts("ana", 12, five.next_cursor.as_deref()).await.unwrap();
    assert_eq!(positions(&more), (6..=12).collect::<Vec<_>>());
    assert_eq!(more.posts[0].code, "P006");
    let rest = r.a.list_posts("ana", 12, more.next_cursor.as_deref()).await.unwrap();
    assert_eq!(positions(&rest), [13, 14, 15]);
    assert!(matches!(r.a.list_posts("ana", 12, Some("garbage")).await, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn list_posts_cuts_long_captions_on_char_boundaries() {
    let mut d = posts_data();
    let long = "é".repeat(400);
    let grid = d.grids.get_mut("ana").unwrap();
    grid[0].caption = Some(long);
    grid[1].caption = Some("short".into());
    grid[2].caption = None;
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    let l = r.a.list_posts("ana", 3, None).await.unwrap();
    let cut = l.posts[0].caption.as_deref().unwrap();
    assert_eq!(cut.chars().count(), 301);
    assert!(cut.ends_with("é…"));
    assert_eq!(l.posts[1].caption.as_deref(), Some("short"));
    assert_eq!(l.posts[2].caption, None);
    assert_eq!(preview(&"a".repeat(300), 300), "a".repeat(300), "exactly at the limit isn't cut");
}

#[tokio::test]
async fn list_posts_errors_for_unknown_and_hidden_accounts() {
    let r = posts_rig();
    let err = r.a.list_posts("@nobody", 12, None).await.unwrap_err().to_string();
    assert!(err.contains("no account @nobody"), "{err}");
    assert_eq!(r.api.count("profile"), 0);

    let err = r.a.list_posts("@hidden", 12, None).await.unwrap_err().to_string();
    assert!(err.contains("private account you don't follow"), "{err}");
    assert_eq!(r.api.count("profile hidden"), 1, "profile checked only for an empty grid");

    let empty = r.a.list_posts("@empty", 12, None).await.unwrap();
    assert!(empty.posts.is_empty() && empty.next_cursor.is_none(), "an empty public profile is just empty");
    assert!(matches!(r.a.list_posts("instagram.com/direct/t/1/", 12, None).await, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn get_post_by_link_or_code() {
    let r = posts_rig();
    for reference in ["P100", "https://www.instagram.com/reel/P100/?igsh=fake", "instagram.com/p/P100/"] {
        let p = r.a.get_post(reference, false).await.unwrap();
        assert_eq!(p.code, "P100");
        assert_eq!(p.link, "https://www.instagram.com/p/P100/");
        assert_eq!(p.author.username, "ana");
        assert_eq!(p.kind, PostKind::Carousel);
        assert_eq!(p.caption.as_deref(), Some("fake full caption"));
        assert_eq!(p.date, "2023-11-14T22:13:20Z");
        let items: Vec<(u32, bool, Option<u64>)> =
            p.items.iter().map(|i| (i.index, i.is_video, i.duration_secs)).collect();
        assert_eq!(items, [(1, false, None), (2, true, Some(61))]);
        assert!(p.items.iter().all(|i| i.path.is_none()));
    }
    assert_eq!(r.api.count("fetch_media"), 0, "nothing downloaded without download");
}

#[tokio::test]
async fn get_post_refuses_bad_refs_without_calling_and_reports_missing_posts() {
    let r = posts_rig();
    for bad in ["https://example.com/p/P100/", "../etc", "instagram.com/stories/ana/1/"] {
        assert!(matches!(r.a.get_post(bad, true).await, Err(Error::Invalid(_))), "{bad}");
    }
    assert!(r.api.calls().is_empty());
    let err = r.a.get_post("P404", false).await.unwrap_err().to_string();
    assert!(err.contains("not found") && err.contains("private account"), "{err}");
}

#[tokio::test]
async fn get_post_downloads_images_and_video_covers_once() {
    let r = posts_rig();
    let media = r.home.path().join("media");
    let p = r.a.get_post("P100", true).await.unwrap();
    let paths: Vec<String> = p.items.iter().map(|i| i.path.clone().unwrap()).collect();
    assert_eq!(paths[0], media.join("P100").join("1.jpg").to_string_lossy());
    assert_eq!(paths[1], media.join("P100").join("2.jpg").to_string_lossy(), "the video's cover");
    for path in &paths {
        assert_eq!(std::fs::read(path).unwrap(), JPEG);
    }
    assert_eq!(r.api.count("fetch_media"), 2);
    assert!(r.api.calls().iter().all(|c| !c.ends_with(".mp4")), "video bytes are never fetched");

    let again = r.a.get_post("P100", true).await.unwrap();
    assert_eq!(again.items.iter().map(|i| i.path.clone().unwrap()).collect::<Vec<_>>(), paths);
    assert_eq!(r.api.count("fetch_media"), 2, "a second download reuses the files");
}

#[tokio::test]
async fn get_post_refuses_an_image_over_the_cap() {
    let mut d = posts_data();
    d.media.insert(format!("{CDN}/1.jpg"), vec![0xFF; IMAGE_CAP + 1]);
    let r = rig_with(d, FakeWhisper::new(Ok(String::new())));
    assert!(r.a.get_post("P100", true).await.is_err());
    assert!(!r.home.path().join("media").join("P100").join("1.jpg").exists());
}

// --- Post transcripts ---

use crate::domain::transcripts::PostTranscript;

const AUDIO: &str = "https://scontent.cdninstagram.com/fake/a.mp4";
const AUDIO_B: &str = "https://scontent.cdninstagram.com/fake/b.mp4";
const AUDIO_C: &str = "https://scontent.cdninstagram.com/fake/c.mp4";
const VIDEO: &str = "https://scontent.cdninstagram.com/fake/v.mp4";
/// An audio-only mp4, as the DASH audio track is served.
const MP4: &[u8] = b"\0\0\0\x18ftypmp41fake";
/// A progressive mp4 (video + audio): a different length so tests can tell them apart.
const VIDEO_MP4: &[u8] = b"\0\0\0\x18ftypmp41fake video and audio";

fn reel_item(audio: Option<&str>, video: Option<&str>, duration_ms: Option<u64>) -> MediaItem {
    MediaItem {
        is_video: true,
        image_url: Some(format!("{CDN}/cover.jpg")),
        video_url: video.map(str::to_string),
        audio_url: audio.map(str::to_string),
        duration_ms,
    }
}

/// P001 a reel with an audio track, P002 a photo, P003 a carousel (photo,
/// two videos), P004 a video with no audio track, P005 a reel whose audio is gone.
fn transcripts_data() -> FakeData {
    let mut d = data();
    let ana = || user("U001", "ana", "Ana Example");
    let posts = [
        post(
            "P001",
            ana(),
            1_700_000_000,
            Some("fake caption"),
            vec![reel_item(Some(AUDIO), Some(VIDEO), Some(60_000))],
        ),
        post("P002", ana(), 1_700_000_100, Some("fake photo caption"), vec![photo_item(&format!("{CDN}/1.jpg"))]),
        post(
            "P003",
            ana(),
            1_700_000_200,
            None,
            vec![
                photo_item(&format!("{CDN}/1.jpg")),
                reel_item(Some(AUDIO_B), None, Some(30_000)),
                reel_item(Some(AUDIO_C), None, Some(45_500)),
            ],
        ),
        post("P004", ana(), 1_700_000_300, None, vec![reel_item(None, Some(VIDEO), None)]),
        post("P005", ana(), 1_700_000_400, None, vec![reel_item(Some(&format!("{CDN}/gone.mp4")), None, Some(1_000))]),
    ];
    for p in posts {
        d.posts.insert(p.code.clone(), p);
    }
    for url in [AUDIO, AUDIO_B, AUDIO_C] {
        d.media.insert(url.into(), MP4.to_vec());
    }
    d.media.insert(VIDEO.into(), VIDEO_MP4.to_vec());
    d
}

fn transcripts_rig_with(whisper: FakeWhisper) -> Rig {
    rig_with(transcripts_data(), whisper)
}

fn transcripts_rig() -> Rig {
    transcripts_rig_with(FakeWhisper::new(Ok("hello world".into())))
}

fn inputs(posts: &[&str]) -> Vec<String> {
    posts.iter().map(|p| p.to_string()).collect()
}

fn done(o: &PostOutcome) -> &PostTranscript {
    match o {
        PostOutcome::Done(t) => t,
        PostOutcome::Failed { post, error } => panic!("{post} failed: {error}"),
    }
}

fn failure(o: &PostOutcome) -> &str {
    match o {
        PostOutcome::Failed { error, .. } => error,
        PostOutcome::Done(t) => panic!("{} unexpectedly done", t.post),
    }
}

fn whisper_calls(r: &Rig) -> Vec<(usize, String)> {
    r.whisper.calls.lock().unwrap().clone()
}

#[tokio::test]
async fn transcribe_posts_transcribes_a_reel_saves_it_and_then_serves_it_free() {
    let r = transcripts_rig();
    let rep = r.a.transcribe_posts(&inputs(&["https://www.instagram.com/reel/P001/?igsh=fake"])).await.unwrap();
    let t = done(&rep.results[0]);
    assert_eq!(t.post, "https://www.instagram.com/reel/P001/?igsh=fake");
    assert_eq!((t.code.as_str(), t.link.as_str()), ("P001", "https://www.instagram.com/p/P001/"));
    assert_eq!((t.author.username.as_str(), t.author.full_name.as_str()), ("ana", "Ana Example"));
    assert_eq!(t.date, "2023-11-14T22:13:20Z");
    assert_eq!(t.caption.as_deref(), Some("fake caption"));
    assert!(!t.from_store && !t.no_audio);
    let items: Vec<(u32, Option<u64>, &str)> =
        t.items.iter().map(|i| (i.index, i.duration_secs, i.transcript.as_str())).collect();
    assert_eq!(items, [(1, Some(60), "hello world")]);
    assert_eq!((rep.billed_minutes, rep.transcribed, rep.from_store, rep.failed), (1.0, 1, 0, 0));
    assert_eq!(whisper_calls(&r), [(MP4.len(), "voice.m4a".to_string())]);
    let saved = r.store.transcribed_post("P001").unwrap().unwrap();
    assert_eq!((saved.items[0].transcript.as_str(), saved.transcribed_at), ("hello world", NOW));

    let calls = r.api.calls().len();
    let again = r.a.transcribe_posts(&inputs(&["P001"])).await.unwrap();
    let t = done(&again.results[0]);
    assert!(t.from_store);
    assert_eq!(t.items[0].transcript, "hello world");
    assert_eq!(t.caption.as_deref(), Some("fake caption"));
    assert_eq!((again.billed_minutes, again.transcribed, again.from_store), (0.0, 0, 1));
    assert_eq!(r.api.calls().len(), calls, "no Instagram call for a saved post");
    assert_eq!(whisper_calls(&r).len(), 1, "no OpenAI call for a saved post");
}

#[tokio::test]
async fn saved_and_photo_posts_need_no_key_and_no_whisper() {
    let r = transcripts_rig_with(FakeWhisper::new(Err(WhisperError::MissingKey)));
    r.store
        .save_transcribed_post(&StoredPost {
            code: "P009".into(),
            author_username: "bo".into(),
            author_name: "Bo Example".into(),
            taken_at: 1_700_000_000,
            caption: None,
            has_audio: true,
            transcribed_at: NOW - 10,
            items: vec![StoredTranscriptItem { index: 1, duration_ms: None, transcript: "hello world".into() }],
        })
        .unwrap();
    let rep = r.a.transcribe_posts(&inputs(&["P009", "P002"])).await.unwrap();
    assert!(done(&rep.results[0]).from_store);
    let photo = done(&rep.results[1]);
    assert!(photo.no_audio && !photo.from_store && photo.items.is_empty());
    assert_eq!(photo.caption.as_deref(), Some("fake photo caption"));
    assert_eq!(r.api.calls(), ["post P002"], "the saved post makes no call, the photo one");
    assert!(whisper_calls(&r).is_empty());
    let saved = r.store.transcribed_post("P002").unwrap().unwrap();
    assert!(!saved.has_audio && saved.items.is_empty(), "photo posts are saved too");
    assert_eq!((rep.billed_minutes, rep.transcribed, rep.from_store), (0.0, 1, 1));
}

#[tokio::test]
async fn a_carousel_gets_one_transcript_per_video() {
    let r = transcripts_rig();
    let rep = r.a.transcribe_posts(&inputs(&["P003"])).await.unwrap();
    let t = done(&rep.results[0]);
    let items: Vec<(u32, Option<u64>)> = t.items.iter().map(|i| (i.index, i.duration_secs)).collect();
    assert_eq!(items, [(2, Some(30)), (3, Some(46))], "indexes count the photo too");
    assert_eq!(r.api.count("fetch_media"), 2, "the photo isn't downloaded");
    assert_eq!(whisper_calls(&r).len(), 2);
    assert_eq!(r.store.transcribed_post("P003").unwrap().unwrap().items.len(), 2);
}

#[tokio::test]
async fn the_audio_track_is_preferred_and_the_video_is_the_fallback() {
    let r = transcripts_rig();
    let rep = r.a.transcribe_posts(&inputs(&["P001", "P004"])).await.unwrap();
    let fetched: Vec<String> = r.api.calls().into_iter().filter(|c| c.starts_with("fetch_media")).collect();
    assert_eq!(fetched, [format!("fetch_media {AUDIO}"), format!("fetch_media {VIDEO}")]);
    let sizes: Vec<usize> = whisper_calls(&r).into_iter().map(|(n, _)| n).collect();
    assert_eq!(sizes, [MP4.len(), VIDEO_MP4.len()]);
    assert_eq!(done(&rep.results[1]).items[0].duration_secs, None, "unknown duration stays unknown");
    assert_eq!(rep.billed_minutes, 1.0, "an unknown duration counts as 0");
}

#[tokio::test]
async fn audio_over_whispers_cap_fails_that_post_and_saves_nothing() {
    let mut d = transcripts_data();
    d.media.insert(AUDIO.into(), vec![0; MAX_AUDIO_BYTES + 1]);
    let r = rig_with(d, FakeWhisper::new(Ok("hello world".into())));
    let rep = r.a.transcribe_posts(&inputs(&["P001", "P002"])).await.unwrap();
    let err = failure(&rep.results[0]);
    assert!(err.contains("over Whisper's 25 MB limit"), "{err}");
    assert!(done(&rep.results[1]).no_audio);
    assert_eq!(r.store.transcribed_post("P001").unwrap(), None);
    assert!(whisper_calls(&r).is_empty());
    assert_eq!((rep.failed, rep.transcribed, rep.billed_minutes), (1, 1, 0.0));
}

#[tokio::test]
async fn one_failing_post_does_not_fail_the_others_and_order_is_kept() {
    let r = transcripts_rig();
    let rep =
        r.a.transcribe_posts(&inputs(&["P404", "https://example.com/p/P001/", "P002", "P005", "P001"])).await.unwrap();
    let err = failure(&rep.results[0]);
    assert!(err.contains("not found (deleted, or private account you don't follow)"), "{err}");
    assert!(failure(&rep.results[1]).contains("not an Instagram post"));
    assert_eq!(done(&rep.results[2]).code, "P002");
    assert!(!failure(&rep.results[3]).is_empty());
    assert_eq!(done(&rep.results[4]).code, "P001");
    let posts: Vec<&str> = rep
        .results
        .iter()
        .map(|o| match o {
            PostOutcome::Done(t) => t.post.as_str(),
            PostOutcome::Failed { post, .. } => post.as_str(),
        })
        .collect();
    assert_eq!(posts, ["P404", "https://example.com/p/P001/", "P002", "P005", "P001"], "input order");
    assert_eq!((rep.transcribed, rep.from_store, rep.failed), (2, 0, 3));
    assert_eq!(r.api.count("post"), 4, "the bad ref makes no call");
    assert_eq!(r.store.transcribed_post("P005").unwrap(), None, "a failed post isn't saved");
}

#[tokio::test]
async fn a_missing_key_stops_the_batch_before_any_download() {
    let r = transcripts_rig_with(FakeWhisper::new(Err(WhisperError::MissingKey)));
    let err = r.a.transcribe_posts(&inputs(&["P002", "P001", "P003"])).await.unwrap_err();
    assert!(err.to_string().contains("insta set-openai-key"), "{err}");
    assert_eq!(r.api.count("fetch_media"), 0, "nothing downloaded without a key");
    assert_eq!(r.api.count("post P003"), 0, "the batch stops");
    assert_eq!(r.store.transcribed_post("P001").unwrap(), None);
}

#[tokio::test]
async fn a_rejected_key_stops_the_batch() {
    let r = transcripts_rig_with(FakeWhisper::new(Err(WhisperError::BadKey)));
    let err = r.a.transcribe_posts(&inputs(&["P001", "P003"])).await.unwrap_err();
    assert!(matches!(err, Error::Whisper(WhisperError::BadKey)), "{err}");
    assert_eq!(r.api.count("post P003"), 0);
    assert_eq!(r.store.transcribed_post("P001").unwrap(), None);
}

#[tokio::test]
async fn an_openai_failure_fails_only_that_post() {
    let r = transcripts_rig_with(FakeWhisper::new(Err(WhisperError::Api("fake outage".into()))));
    let rep = r.a.transcribe_posts(&inputs(&["P001", "P002"])).await.unwrap();
    assert!(failure(&rep.results[0]).contains("fake outage"));
    assert!(done(&rep.results[1]).no_audio);
    assert_eq!(rep.billed_minutes, 0.0, "nothing was transcribed");
}

#[tokio::test]
async fn a_challenge_mid_batch_aborts_it() {
    let r = transcripts_rig();
    r.api.data.lock().unwrap().fail_once.push_back(("post P003".into(), IgError::Challenge));
    let err = r.a.transcribe_posts(&inputs(&["P001", "P003", "P002"])).await.unwrap_err();
    assert!(err.is_fatal());
    assert_eq!(r.api.count("post P002"), 0, "nothing after the challenge");
    assert!(r.store.transcribed_post("P001").unwrap().is_some(), "posts finished before it stay saved");

    let r = transcripts_rig();
    r.api.data.lock().unwrap().fail_once.push_back((format!("fetch_media {AUDIO}"), IgError::NeedsLogin));
    assert!(r.a.transcribe_posts(&inputs(&["P001", "P002"])).await.unwrap_err().is_fatal());
    assert_eq!(r.api.count("post P002"), 0);
}

#[tokio::test]
async fn more_than_20_posts_or_none_are_refused_without_calls() {
    let r = transcripts_rig();
    let many: Vec<String> = (0..=TRANSCRIBE_BATCH).map(|i| format!("P{i:03}")).collect();
    assert_eq!(many.len(), 21);
    let err = r.a.transcribe_posts(&many).await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)) && err.to_string().contains("1 to 20"), "{err}");
    assert!(matches!(r.a.transcribe_posts(&[]).await, Err(Error::Invalid(_))));
    assert!(r.api.calls().is_empty());
    let twenty: Vec<String> = (0..TRANSCRIBE_BATCH).map(|_| "P002".to_string()).collect();
    assert_eq!(r.a.transcribe_posts(&twenty).await.unwrap().results.len(), 20, "20 is fine");
}

#[tokio::test]
async fn duplicate_posts_are_transcribed_once() {
    let r = transcripts_rig();
    let rep = r.a.transcribe_posts(&inputs(&["P001", "instagram.com/p/P001/", "P404", "P001", "P404"])).await.unwrap();
    assert!(!done(&rep.results[0]).from_store);
    assert!(done(&rep.results[1]).from_store && done(&rep.results[3]).from_store);
    assert_eq!(failure(&rep.results[2]), failure(&rep.results[4]));
    assert_eq!((r.api.count("post P001"), r.api.count("post P404")), (1, 1), "a repeat that failed isn't retried");
    assert_eq!(whisper_calls(&r).len(), 1);
    assert_eq!((rep.billed_minutes, rep.transcribed, rep.from_store, rep.failed), (1.0, 1, 2, 2));
}

#[tokio::test]
async fn billed_minutes_add_up_over_the_batch() {
    let r = transcripts_rig();
    let rep = r.a.transcribe_posts(&inputs(&["P001", "P003", "P004", "P002"])).await.unwrap();
    // 60 s + 30 s + 45.5 s (+ unknown, counted as 0) = 135.5 s.
    assert_eq!(rep.billed_minutes, 2.3);
    assert_eq!(whisper_calls(&r).len(), 4);
}

#[tokio::test]
async fn transcription_writes_nothing_to_disk_but_the_database() {
    let r = build_rig(transcripts_data(), FakeWhisper::new(Ok("hello world".into())), me(), true);
    let rep = r.a.transcribe_posts(&inputs(&["P001", "P003", "P004", "P002"])).await.unwrap();
    assert_eq!(rep.transcribed, 4);
    let names: Vec<String> = std::fs::read_dir(r.home.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.is_empty() && names.iter().all(|n| n.starts_with("insta.db")), "{names:?}");
}

#[tokio::test]
async fn list_transcripts_lists_and_searches_saved_posts_without_network() {
    let r = transcripts_rig();
    r.a.transcribe_posts(&inputs(&["P001", "P002"])).await.unwrap();
    let calls = r.api.calls().len();

    let all = r.a.list_transcripts(None, 20).unwrap();
    let codes: Vec<&str> = all.transcripts.iter().map(|t| t.code.as_str()).collect();
    assert_eq!(codes, ["P002", "P001"], "newest first");
    let photo = &all.transcripts[0];
    assert!(photo.no_audio);
    assert_eq!(photo.snippet.as_deref(), Some("fake photo caption"));
    assert_eq!((photo.link.as_str(), photo.author.username.as_str()), ("https://www.instagram.com/p/P002/", "ana"));
    assert_eq!((photo.date.as_str(), photo.transcribed_at.as_str()), ("2023-11-14T22:15:00Z", "2027-01-15T08:00:00Z"));

    let hit = r.a.list_transcripts(Some("  HELLO "), 20).unwrap();
    assert_eq!(hit.transcripts.len(), 1);
    assert_eq!(
        (hit.transcripts[0].code.as_str(), hit.transcripts[0].snippet.as_deref()),
        ("P001", Some("hello world"))
    );
    assert_eq!(r.a.list_transcripts(Some("ANA"), 20).unwrap().transcripts.len(), 2, "author username matches");
    assert!(r.a.list_transcripts(Some("absent"), 20).unwrap().transcripts.is_empty());
    assert_eq!(r.a.list_transcripts(Some(""), 0).unwrap().transcripts.len(), 1, "limit is at least 1");
    assert_eq!(r.api.calls().len(), calls, "listing makes no Instagram call");
    assert_eq!(whisper_calls(&r).len(), 1, "nor an OpenAI one");
}

#[tokio::test]
async fn list_transcripts_snippets_cut_multibyte_text_safely() {
    let r = transcripts_rig();
    let long = format!("{}needle{}", "é".repeat(150), "ñ".repeat(150));
    r.store
        .save_transcribed_post(&StoredPost {
            code: "P010".into(),
            author_username: "ana".into(),
            author_name: String::new(),
            taken_at: 1_700_000_000,
            caption: None,
            has_audio: true,
            transcribed_at: NOW,
            items: vec![StoredTranscriptItem { index: 1, duration_ms: Some(1_000), transcript: long }],
        })
        .unwrap();
    let l = r.a.list_transcripts(Some("NEEDLE"), 5).unwrap();
    let snippet = l.transcripts[0].snippet.as_deref().unwrap();
    assert!(snippet.starts_with("…é") && snippet.ends_with("ñ…") && snippet.contains("needle"), "{snippet}");
    assert_eq!(snippet.chars().count(), 202);
    assert!(r.api.calls().is_empty());
}
