use super::*;
use crate::ig::fake::{FakeData, FakeInstagram, dm, group, hit, user};
use crate::ig::types::IgError;

fn c(id: &str, username: &str, full: &str) -> CachedThread {
    CachedThread {
        thread_id: id.into(),
        peer_id: format!("P{id}"),
        username: username.into(),
        full_name: full.into(),
        web_id: Some(format!("W{id}")),
        fetched_at: 0,
    }
}

fn cache() -> Vec<CachedThread> {
    vec![c("TH001", "ana", "Ana Example"), c("TH002", "anabel", "Bel Example"), c("TH003", "bo_x", "")]
}

fn ids(r: Resolved) -> Vec<String> {
    match r {
        Resolved::One(t) => vec![t.thread_id],
        Resolved::Many(ts) => ts.into_iter().map(|t| t.thread_id).collect(),
        Resolved::None => vec![],
    }
}

#[test]
fn resolves_by_id_username_and_name() {
    assert_eq!(ids(resolve("TH003", &cache())), ["TH003"]);
    assert_eq!(ids(resolve("@ana", &cache())), ["TH001"], "exact username beats prefix");
    assert_eq!(ids(resolve("ANA", &cache())), ["TH001"]);
    assert_eq!(ids(resolve("bel example", &cache())), ["TH002"]);
    assert_eq!(ids(resolve("bo", &cache())), ["TH003"]);
}

#[test]
fn several_partial_matches_are_many_never_a_guess() {
    assert!(matches!(resolve("example", &cache()), Resolved::Many(v) if v.len() == 2));
    assert!(matches!(resolve("an", &cache()), Resolved::Many(v) if v.len() == 2));
}

#[test]
fn at_prefix_searches_usernames_only() {
    assert_eq!(resolve("@example", &cache()), Resolved::None);
}

#[test]
fn empty_and_unknown_queries_are_none() {
    assert_eq!(resolve("", &cache()), Resolved::None);
    assert_eq!(resolve("  @ ", &cache()), Resolved::None);
    assert_eq!(resolve("zed", &cache()), Resolved::None);
    assert_eq!(resolve("ana", &[]), Resolved::None);
}

#[test]
fn groups_are_not_cached_and_names_display() {
    assert_eq!(to_cached(&group("TH009", 1), 5), None);
    let t = to_cached(&dm("TH001", user("U001", "ana", "Ana Example"), 1, false), 5).unwrap();
    assert_eq!(t.fetched_at, 5);
    assert_eq!(display_name(&t), "@ana (Ana Example)");
    assert_eq!(display_name(&c("TH003", "bo_x", "")), "@bo_x");
}

#[tokio::test]
async fn refresh_pages_inbox_and_keeps_only_one_to_one() {
    let mut threads: Vec<_> = (0..25)
        .map(|i| dm(&format!("TH{i:03}"), user(&format!("U{i:03}"), &format!("u{i}"), ""), 100 - i, false))
        .collect();
    threads.insert(1, group("TH900", 99));
    let api = Arc::new(FakeInstagram::new(FakeData { threads, ..Default::default() }));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let dir = Directory::new(api.clone(), store.clone());
    let got = dir.refresh(1_000).await.unwrap();
    assert_eq!(got.len(), 25);
    assert_eq!(api.count("inbox"), 2);
    assert_eq!(store.cached_threads().unwrap().len(), 25);
}

#[tokio::test]
async fn resolve_uses_cache_within_ttl_and_refreshes_once_on_miss() {
    let api = Arc::new(FakeInstagram::new(FakeData {
        threads: vec![dm("TH001", user("U001", "ana", ""), 10, false)],
        ..Default::default()
    }));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let dir = Directory::new(api.clone(), store);
    assert_eq!(dir.resolve_one("ana", 1_000).await.unwrap().thread_id, "TH001");
    assert_eq!(dir.resolve_one("@ana", 1_010).await.unwrap().thread_id, "TH001");
    assert_eq!(api.count("inbox"), 1, "second lookup is served from cache");

    api.data.lock().unwrap().threads.push(dm("TH002", user("U002", "newbie", ""), 20, false));
    // Miss later than a minute after the last refresh: one refresh finds it.
    assert_eq!(dir.resolve_one("newbie", 1_100).await.unwrap().thread_id, "TH002");
    assert_eq!(api.count("inbox"), 2);
    assert_eq!(api.count("search_users"), 0, "found without the people search");
}

fn many(n: usize) -> Vec<Thread> {
    (0..n)
        .map(|i| dm(&format!("TH{i:03}"), user(&format!("U{i:03}"), &format!("u{i:03}"), ""), 1_000 - i as i64, false))
        .collect()
}

fn dir_with(d: FakeData) -> (Arc<FakeInstagram>, Arc<Store>, Directory) {
    let api = Arc::new(FakeInstagram::new(d));
    let store = Arc::new(Store::open_in_memory().unwrap());
    (api.clone(), store.clone(), Directory::new(api, store))
}

#[test]
fn link_ids_are_read_from_chat_links_only() {
    assert_eq!(link_id("https://www.instagram.com/direct/t/1001/").as_deref(), Some("1001"));
    assert_eq!(link_id(" instagram.com/direct/t/1001?hl=es ").as_deref(), Some("1001"));
    assert_eq!(link_id("/direct/t/W001").as_deref(), Some("W001"));
    assert_eq!(link_id("https://www.instagram.com/direct/t/"), None);
    assert_eq!(link_id("https://www.instagram.com/ana/"), None);
    assert_eq!(link_id("ana"), None);
}

#[test]
fn web_ids_and_links_resolve_by_id_only() {
    assert_eq!(ids(resolve("WTH002", &cache())), ["TH002"]);
    assert_eq!(ids(resolve("https://www.instagram.com/direct/t/WTH003/", &cache())), ["TH003"]);
    assert_eq!(resolve("https://www.instagram.com/direct/t/ana/", &cache()), Resolved::None, "never by name");
}

#[test]
fn profile_usernames_come_from_handles_and_links() {
    assert_eq!(profile_username("@Ana.B_1").unwrap(), "ana.b_1");
    assert_eq!(profile_username("https://www.instagram.com/ana_b/?hl=es").unwrap(), "ana_b");
    assert_eq!(profile_username("instagram.com/ana").unwrap(), "ana");
    assert!(profile_username("https://www.instagram.com/direct/t/1001/").is_err());
    assert!(profile_username("https://www.instagram.com/p/XYZ/").is_err());
    assert!(profile_username("ana b").is_err());
    assert!(profile_username("@").is_err());
    assert!(profile_username(&"a".repeat(31)).is_err());
}

#[tokio::test]
async fn link_to_an_old_chat_is_fetched_directly_and_cached() {
    let mut threads = many(80);
    threads[75].web_id = Some("2075".into());
    let (api, store, dir) = dir_with(FakeData { threads, ..Default::default() });
    let link = "https://www.instagram.com/direct/t/2075/";
    let c = dir.resolve_one(link, 1_000).await.unwrap();
    assert_eq!(c.thread_id, "TH075");
    assert_eq!(c.web_id.as_deref(), Some("2075"));
    assert_eq!(api.count("thread_info 2075"), 1);
    assert_eq!(api.count("inbox"), INBOX_PAGES, "no deep scan for a link");
    assert_eq!(store.inbox_listed_at().unwrap(), Some(1_000));

    assert_eq!(dir.resolve_one(link, 1_010).await.unwrap().thread_id, "TH075");
    assert_eq!(dir.resolve_one("2075", 1_020).await.unwrap().thread_id, "TH075", "bare web id");
    assert_eq!(api.count("thread_info"), 1, "served from cache afterwards");
}

#[tokio::test]
async fn unknown_link_is_not_found_and_group_link_is_refused() {
    let mut g = group("TH900", 5);
    g.web_id = Some("2900".into());
    let (api, _, dir) = dir_with(FakeData { threads: vec![g], ..Default::default() });
    assert!(matches!(dir.resolve_one("/direct/t/2999/", 1_000).await, Err(Error::NotFound(_))));
    assert!(matches!(dir.resolve_one("/direct/t/2900/", 1_000).await, Err(Error::Invalid(_))));
    assert_eq!(api.count("search_users"), 0, "ids are never searched as names");
}

#[tokio::test]
async fn old_names_are_found_by_a_deep_scan_reused_for_a_while() {
    let (api, _, dir) = dir_with(FakeData { threads: many(200), ..Default::default() });
    assert_eq!(dir.resolve_one("@u150", 1_000).await.unwrap().thread_id, "TH150");
    assert_eq!(api.count("inbox"), INBOX_PAGES + 10, "deep scan stops at the end of the inbox");
    assert_eq!(dir.resolve_one("@u170", 1_010).await.unwrap().thread_id, "TH170");
    assert_eq!(api.count("inbox"), INBOX_PAGES + 10, "second old name comes from the same scan");
}

#[tokio::test]
async fn deep_scan_is_bounded() {
    let (api, _, dir) = dir_with(FakeData { threads: many(400), ..Default::default() });
    assert!(matches!(dir.resolve_one("@u390", 1_000).await, Err(Error::NotFound(_))));
    assert_eq!(api.count("inbox"), INBOX_PAGES + DEEP_PAGES);
    assert_eq!(api.count("search_users @u390"), 0, "the @ is not sent");
    assert_eq!(api.count("search_users u390"), 1);
}

#[tokio::test]
async fn people_search_finds_a_renamed_chat_or_suggests_accounts() {
    let (api, _, dir) = dir_with(FakeData {
        threads: vec![dm("TH001", user("U001", "old_name", ""), 10, false)],
        people: vec![hit("U001", "new_name", "New Name"), hit("U777", "new_namez", "")],
        ..Default::default()
    });
    assert!(
        matches!(dir.resolve_one("new_namez", 1_000).await, Err(Error::NoChat { people, .. }) if people == ["@new_namez"])
    );
    assert_eq!(dir.resolve_one("New Name", 1_100).await.unwrap().thread_id, "TH001");
    assert_eq!(api.count("search_users"), 2);
}

#[tokio::test]
async fn failing_people_search_degrades_to_not_found_but_a_dead_session_stops() {
    let (api, _, dir) = dir_with(FakeData { threads: many(3), ..Default::default() });
    api.data.lock().unwrap().fail_once.push_back(("search_users".into(), IgError::Http("boom".into())));
    assert!(matches!(dir.resolve_one("zed", 1_000).await, Err(Error::NotFound(_))));
    api.data.lock().unwrap().fail_once.push_back(("search_users".into(), IgError::Challenge));
    assert!(dir.resolve_one("zed", 1_100).await.unwrap_err().is_fatal());
}

#[tokio::test]
async fn ambiguous_error_lists_candidates_with_ids() {
    let api = Arc::new(FakeInstagram::new(FakeData {
        threads: vec![
            dm("TH001", user("U001", "ana", ""), 10, false),
            dm("TH002", user("U002", "anabel", ""), 9, false),
        ],
        ..Default::default()
    }));
    let dir = Directory::new(api, Arc::new(Store::open_in_memory().unwrap()));
    let e = dir.resolve_one("an", 1_000).await.unwrap_err().to_string();
    assert!(e.contains("@ana (TH001)") && e.contains("@anabel (TH002)"), "{e}");
}
