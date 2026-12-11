//! Which 1:1 chat the user means ("TH001", an instagram.com/direct/t/… link,
//! "@ana", "ana"), backed by the thread cache, which is refreshed from the
//! inbox. Names not among the recent chats are looked for further back, and
//! Instagram's people search covers the rest.

use std::sync::{Arc, Mutex};

use super::errors::{Error, Result};
use crate::ig::InstagramApi;
use crate::ig::types::{Thread, UserHit};
use crate::store::{CachedThread, Store};

/// Inbox reads are paced and Instagram is touchy: re-list at most every 10 min.
const CACHE_TTL: i64 = 600;
/// A name that isn't cached may be a brand-new chat: one forced refresh, but
/// not more than once a minute.
const MISS_REFRESH_AFTER: i64 = 60;
pub const INBOX_PAGE: usize = 20;
pub const INBOX_PAGES: usize = 3;
/// How far back a name that isn't in the recent chats is looked for: the
/// first page (15) plus 11 more, about 235 chats. Each page is a paced call.
pub const DEEP_PAGES: usize = 12;
/// A deep scan is reused this long, so a string of lookups costs one scan.
const DEEP_SCAN_TTL: i64 = 300;

#[derive(Debug, PartialEq, Eq)]
pub enum Resolved {
    One(CachedThread),
    Many(Vec<CachedThread>),
    None,
}

/// The thread id in an instagram.com/direct/t/<id> link (any host form,
/// query string or trailing slash). `None` for anything else.
pub fn link_id(query: &str) -> Option<String> {
    let rest = query.trim().split_once("/direct/t/")?.1;
    let id: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
    (!id.is_empty()).then_some(id)
}

/// What to ask Instagram for directly when the cache doesn't know it: a
/// link's id or a bare numeric id (insta's or the web one).
pub fn direct_id(query: &str) -> Option<String> {
    let q = query.trim();
    link_id(q).or_else(|| (!q.is_empty() && q.bytes().all(|b| b.is_ascii_digit())).then(|| q.to_string()))
}

fn is_id_of(t: &CachedThread, id: &str) -> bool {
    t.thread_id == id || t.web_id.as_deref() == Some(id)
}

/// Pure resolution over the cache. Never guesses: several matches is `Many`.
/// Ids match insta's id or the web link id; a link only ever matches by id.
pub fn resolve(query: &str, threads: &[CachedThread]) -> Resolved {
    let q = query.trim();
    if q.is_empty() {
        return Resolved::None;
    }
    if let Some(id) = link_id(q) {
        return threads.iter().find(|t| is_id_of(t, &id)).map_or(Resolved::None, |t| Resolved::One(t.clone()));
    }
    if let Some(t) = threads.iter().find(|t| is_id_of(t, q)) {
        return Resolved::One(t.clone());
    }
    let by_username = q.starts_with('@');
    let q = q.trim_start_matches('@').to_lowercase();
    if q.is_empty() {
        return Resolved::None;
    }
    let names = |t: &CachedThread| -> Vec<String> {
        let mut n = vec![t.username.to_lowercase()];
        if !by_username && !t.full_name.is_empty() {
            n.push(t.full_name.to_lowercase());
        }
        n
    };
    let exact: Vec<CachedThread> = threads.iter().filter(|t| names(t).contains(&q)).cloned().collect();
    let pick = if exact.is_empty() {
        threads.iter().filter(|t| names(t).iter().any(|n| n.contains(&q))).cloned().collect()
    } else {
        exact
    };
    match pick.len() {
        0 => Resolved::None,
        1 => Resolved::One(pick.into_iter().next().expect("len 1")),
        _ => Resolved::Many(pick),
    }
}

/// Cache row for a 1:1 thread; groups and peerless threads have none.
pub fn to_cached(t: &Thread, now: i64) -> Option<CachedThread> {
    let peer = t.peer.as_ref().filter(|_| !t.is_group)?;
    Some(CachedThread {
        thread_id: t.id.clone(),
        peer_id: peer.id.clone(),
        username: peer.username.clone(),
        full_name: peer.full_name.clone(),
        web_id: t.web_id.clone(),
        fetched_at: now,
    })
}

/// Path segments of instagram.com that aren't profiles.
const NOT_PROFILES: &[&str] = &["direct", "p", "reel", "reels", "stories", "explore", "accounts", "tv"];

/// The username in "@ana", "ana" or an instagram.com/ana/ link, lowercased
/// and validated. Chat, post and story links are refused.
pub fn profile_username(input: &str) -> Result<String> {
    let s = input.trim();
    let raw = match s.split_once("instagram.com/") {
        Some((_, path)) => path.split(['/', '?', '#']).next().unwrap_or(""),
        None => s,
    };
    let u = raw.trim_start_matches('@').to_lowercase();
    if NOT_PROFILES.contains(&u.as_str()) {
        return Err(Error::Invalid(format!("'{s}' is not a profile link (chat links go to read_history)")));
    }
    if !crate::ig::http::valid_username(&u) {
        return Err(Error::Invalid(format!("'{s}' is not an Instagram username")));
    }
    Ok(u)
}

/// `@username (Full Name)` for a search hit.
pub fn person_name(p: &UserHit) -> String {
    if p.full_name.is_empty() { format!("@{}", p.username) } else { format!("@{} ({})", p.username, p.full_name) }
}

/// `@username (Full Name)`, how a chat is shown to the user.
pub fn display_name(c: &CachedThread) -> String {
    if c.full_name.is_empty() { format!("@{}", c.username) } else { format!("@{} ({})", c.username, c.full_name) }
}

/// Cached threads whose peer is one of `people`, keeping the search's order.
fn chats_with(people: &[UserHit], threads: &[CachedThread]) -> Resolved {
    let pick: Vec<CachedThread> =
        people.iter().filter_map(|p| threads.iter().find(|t| t.peer_id == p.id)).cloned().collect();
    match pick.len() {
        0 => Resolved::None,
        1 => Resolved::One(pick.into_iter().next().expect("len 1")),
        _ => Resolved::Many(pick),
    }
}

pub struct Directory {
    api: Arc<dyn InstagramApi>,
    store: Arc<Store>,
    /// The last deep scan and when it ran (unix seconds). Memory only.
    deep: Mutex<Option<(i64, Vec<Thread>)>>,
}

impl Directory {
    pub fn new(api: Arc<dyn InstagramApi>, store: Arc<Store>) -> Directory {
        Directory { api, store, deep: Mutex::new(None) }
    }

    /// Reads the newest inbox pages and caches their 1:1 threads. Returns the
    /// 1:1 threads, newest first.
    pub async fn refresh(&self, now: i64) -> Result<Vec<Thread>> {
        self.scan(INBOX_PAGES, now).await
    }

    /// Like `refresh`, `DEEP_PAGES` deep, for chats older than the recent
    /// ones. Reuses the last scan for `DEEP_SCAN_TTL`.
    pub async fn deep_scan(&self, now: i64) -> Result<Vec<Thread>> {
        let last = self.deep.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((at, threads)) = last
            && now - at < DEEP_SCAN_TTL
        {
            return Ok(threads);
        }
        let threads = self.scan(DEEP_PAGES, now).await?;
        *self.deep.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, threads.clone()));
        Ok(threads)
    }

    /// One thread by insta's id or its web link id, straight from Instagram,
    /// wherever it is in the inbox. Caches it. Groups are refused.
    pub async fn lookup_id(&self, id: &str, now: i64) -> Result<Option<Thread>> {
        let Some(t) = self.api.thread_info(id).await? else {
            return Ok(None);
        };
        if t.is_group || t.peer.is_none() {
            return Err(Error::Invalid("that chat is a group; insta only handles one-on-one chats".into()));
        }
        if let Some(c) = to_cached(&t, now) {
            self.store.put_threads(&[c])?;
        }
        Ok(Some(t))
    }

    /// People matching `query` in Instagram's search. A search failure that
    /// isn't a dead session just means no suggestions.
    pub async fn search_people(&self, query: &str) -> Result<Vec<UserHit>> {
        let q = query.trim().trim_start_matches('@').trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        match self.api.search_users(q).await {
            Ok(hits) => Ok(hits),
            Err(e) if e.is_fatal() => Err(e.into()),
            Err(_) => Ok(vec![]),
        }
    }

    async fn scan(&self, pages: usize, now: i64) -> Result<Vec<Thread>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..pages {
            let page = self.api.inbox(cursor.as_deref(), INBOX_PAGE).await?;
            out.extend(page.threads.into_iter().filter(|t| !t.is_group && t.peer.is_some()));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let cached: Vec<CachedThread> = out.iter().filter_map(|t| to_cached(t, now)).collect();
        self.store.put_threads(&cached)?;
        self.store.set_inbox_listed(now)?;
        Ok(out)
    }

    async fn refresh_if_older(&self, now: i64, max_age: i64) -> Result<bool> {
        let fresh = self.store.inbox_listed_at()?.is_some_and(|t| now - t < max_age);
        if !fresh {
            self.refresh(now).await?;
        }
        Ok(!fresh)
    }

    /// The recent chats first; then, for an id or link, that one thread from
    /// Instagram; for a name, a deep scan of older chats.
    pub async fn resolve(&self, query: &str, now: i64) -> Result<Resolved> {
        let refreshed = self.refresh_if_older(now, CACHE_TTL).await?;
        let mut r = resolve(query, &self.store.cached_threads()?);
        if r == Resolved::None && !refreshed && self.refresh_if_older(now, MISS_REFRESH_AFTER).await? {
            r = resolve(query, &self.store.cached_threads()?);
        }
        if r != Resolved::None {
            return Ok(r);
        }
        if let Some(id) = direct_id(query) {
            let t = self.lookup_id(&id, now).await?;
            return Ok(t.and_then(|t| to_cached(&t, now)).map_or(Resolved::None, Resolved::One));
        }
        self.deep_scan(now).await?;
        Ok(resolve(query, &self.store.cached_threads()?))
    }

    /// Exactly one chat, or an error that lists the candidates. When no chat
    /// matches a name, Instagram's people search can still find the chat
    /// (the name in the chat list may be out of date) or suggest accounts.
    pub async fn resolve_one(&self, query: &str, now: i64) -> Result<CachedThread> {
        let mut r = self.resolve(query, now).await?;
        let mut people = vec![];
        if r == Resolved::None && direct_id(query).is_none() {
            people = self.search_people(query).await?;
            r = chats_with(&people, &self.store.cached_threads()?);
        }
        match r {
            Resolved::One(c) => Ok(c),
            Resolved::Many(cs) => Err(Error::Ambiguous {
                query: query.to_string(),
                candidates: cs.iter().map(|c| format!("{} ({})", display_name(c), c.thread_id)).collect(),
            }),
            Resolved::None if people.is_empty() => Err(Error::NotFound(query.to_string())),
            Resolved::None => Err(Error::NoChat {
                query: query.to_string(),
                people: people.iter().take(5).map(person_name).collect(),
            }),
        }
    }
}

#[cfg(test)]
#[path = "directory_tests.rs"]
mod tests;
