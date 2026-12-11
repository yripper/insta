//! In-memory `InstagramApi` for tests. Records every call so tests can assert
//! what was (and wasn't) sent to Instagram. Fake ids and text only.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;

use super::api::{IgResult, InstagramApi};
use super::types::{
    IgError, InboxPage, Me, MediaItem, Message, MessageKind, Post, PostKind, PostPage, Profile, SentMessage, Thread,
    ThreadPage, User, UserHit,
};

pub const ME_ID: &str = "U000";
/// Posts per profile-grid page, as on Instagram.
pub const GRID_PAGE: usize = 12;

#[derive(Default)]
pub struct FakeData {
    /// Newest first, like Instagram.
    pub threads: Vec<Thread>,
    /// Per thread, newest first.
    pub messages: HashMap<String, Vec<Message>>,
    pub media: HashMap<String, Vec<u8>>,
    /// What the DM search knows; a query matches username or name substrings.
    pub people: Vec<UserHit>,
    /// Profiles by username.
    pub profiles: HashMap<String, Profile>,
    /// Posts by code, for `post`.
    pub posts: HashMap<String, Post>,
    /// Profile grids by username, in app order, served `GRID_PAGE` at a time.
    /// A username with no entry is an unknown account.
    pub grids: HashMap<String, Vec<Post>>,
    /// When set, every call fails with this error.
    pub fail_with: Option<IgError>,
    /// Each entry fails the next call whose recorded string starts with the prefix, once.
    pub fail_once: VecDeque<(String, IgError)>,
    pub next_item: u64,
}

pub struct FakeInstagram {
    pub data: Mutex<FakeData>,
    calls: Mutex<Vec<String>>,
}

pub fn me() -> Me {
    Me { user_id: ME_ID.into(), username: "me".into() }
}

pub fn user(id: &str, username: &str, full_name: &str) -> User {
    User { id: id.into(), username: username.into(), full_name: full_name.into() }
}

pub fn dm(id: &str, peer: User, last_ts: i64, last_from_me: bool) -> Thread {
    Thread {
        id: id.into(),
        web_id: None,
        is_group: false,
        peer: Some(peer),
        is_self: false,
        last_activity_ts: last_ts,
        last_item_from_me: last_from_me,
        unread: !last_from_me,
        muted_in_app: false,
    }
}

pub fn group(id: &str, last_ts: i64) -> Thread {
    Thread {
        id: id.into(),
        web_id: None,
        is_group: true,
        peer: None,
        is_self: false,
        last_activity_ts: last_ts,
        last_item_from_me: false,
        unread: true,
        muted_in_app: false,
    }
}

/// The user's chat with themselves: not a group, no peer.
pub fn self_chat(id: &str, last_ts: i64, last_from_me: bool) -> Thread {
    Thread { peer: None, is_self: true, ..dm(id, user(ME_ID, "", ""), last_ts, last_from_me) }
}

pub fn hit(id: &str, username: &str, full_name: &str) -> UserHit {
    UserHit {
        id: id.into(),
        username: username.into(),
        full_name: full_name.into(),
        is_private: false,
        is_verified: false,
        following: false,
        followed_by: false,
    }
}

pub fn profile(id: &str, username: &str, followers: u64) -> Profile {
    Profile {
        id: id.into(),
        username: username.into(),
        full_name: format!("{username} Example"),
        biography: "fake bio".into(),
        external_url: None,
        category: None,
        follower_count: Some(followers),
        following_count: Some(1),
        media_count: Some(2),
        is_private: false,
        is_verified: false,
        following: false,
        followed_by: false,
    }
}

pub fn photo_item(image_url: &str) -> MediaItem {
    MediaItem {
        is_video: false,
        image_url: Some(image_url.into()),
        video_url: None,
        audio_url: None,
        duration_ms: None,
    }
}

/// A video with its cover image. The video URL is fake and never served.
pub fn video_item(cover_url: &str, duration_ms: u64) -> MediaItem {
    MediaItem {
        is_video: true,
        image_url: Some(cover_url.into()),
        video_url: Some(format!("{cover_url}.mp4")),
        audio_url: None,
        duration_ms: Some(duration_ms),
    }
}

/// A post whose kind follows its items: several is a carousel, one video a video.
pub fn post(code: &str, author: User, taken_at: i64, caption: Option<&str>, items: Vec<MediaItem>) -> Post {
    let kind = match items.as_slice() {
        [one] if one.is_video => PostKind::Video,
        [_] | [] => PostKind::Photo,
        _ => PostKind::Carousel,
    };
    Post {
        pk: format!("{code}0"),
        code: code.into(),
        kind,
        taken_at,
        author,
        caption: caption.map(str::to_string),
        like_count: Some(3),
        comment_count: Some(1),
        pinned: false,
        items,
    }
}

pub fn text(id: &str, ts: i64, from: &str, body: &str) -> Message {
    Message {
        id: id.into(),
        ts,
        from_me: from == ME_ID,
        sender_id: from.into(),
        kind: MessageKind::Text,
        text: Some(body.into()),
        link: None,
        media_url: None,
        duration_ms: None,
    }
}

pub fn voice(id: &str, ts: i64, from: &str, url: &str, duration_ms: u64) -> Message {
    Message {
        kind: MessageKind::Voice,
        text: None,
        media_url: Some(url.into()),
        duration_ms: Some(duration_ms),
        ..text(id, ts, from, "")
    }
}

impl FakeInstagram {
    pub fn new(data: FakeData) -> FakeInstagram {
        FakeInstagram { data: Mutex::new(FakeData { next_item: 900, ..data }), calls: Mutex::new(vec![]) }
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.calls().iter().filter(|c| c.starts_with(prefix)).count()
    }

    fn record(&self, call: String) -> IgResult<()> {
        self.calls.lock().unwrap().push(call.clone());
        let mut d = self.data.lock().unwrap();
        if let Some(pos) = d.fail_once.iter().position(|(p, _)| call.starts_with(p.as_str())) {
            let (_, e) = d.fail_once.remove(pos).expect("position is in range");
            return Err(e);
        }
        match &d.fail_with {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }
}

/// Cursor = index of the first item of the page.
fn page<T: Clone>(all: &[T], cursor: Option<&str>, limit: usize) -> (Vec<T>, Option<String>) {
    let start: usize = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
    let items: Vec<T> = all.iter().skip(start).take(limit).cloned().collect();
    let next = (start + limit < all.len()).then(|| (start + limit).to_string());
    (items, next)
}

#[async_trait]
impl InstagramApi for FakeInstagram {
    async fn whoami(&self) -> IgResult<Me> {
        self.record("whoami".into())?;
        Ok(me())
    }

    async fn inbox(&self, cursor: Option<&str>, limit: usize) -> IgResult<InboxPage> {
        self.record(format!("inbox {}", cursor.unwrap_or("-")))?;
        let d = self.data.lock().unwrap();
        let (threads, next_cursor) = page(&d.threads, cursor, limit);
        Ok(InboxPage { threads, next_cursor })
    }

    async fn thread(&self, thread_id: &str, cursor: Option<&str>, limit: usize) -> IgResult<ThreadPage> {
        self.record(format!("thread {thread_id} {}", cursor.unwrap_or("-")))?;
        let d = self.data.lock().unwrap();
        let Some(all) = d.messages.get(thread_id) else {
            return Err(IgError::NotFound);
        };
        let (messages, older_cursor) = page(all, cursor, limit);
        Ok(ThreadPage { messages, older_cursor })
    }

    async fn thread_info(&self, id: &str) -> IgResult<Option<Thread>> {
        self.record(format!("thread_info {id}"))?;
        let d = self.data.lock().unwrap();
        Ok(d.threads.iter().find(|t| t.id == id || t.web_id.as_deref() == Some(id)).cloned())
    }

    async fn search_users(&self, query: &str) -> IgResult<Vec<UserHit>> {
        self.record(format!("search_users {query}"))?;
        let q = query.to_lowercase();
        let d = self.data.lock().unwrap();
        Ok(d.people
            .iter()
            .filter(|h| h.username.contains(&q) || h.full_name.to_lowercase().contains(&q))
            .cloned()
            .collect())
    }

    async fn profile(&self, username: &str) -> IgResult<Option<Profile>> {
        self.record(format!("profile {username}"))?;
        Ok(self.data.lock().unwrap().profiles.get(username).cloned())
    }

    async fn send_text(&self, thread_id: &str, body: &str) -> IgResult<SentMessage> {
        self.record(format!("send_text {thread_id}"))?;
        let mut d = self.data.lock().unwrap();
        d.next_item += 1;
        let id = format!("I{}", d.next_item);
        let ts = d.messages.get(thread_id).and_then(|m| m.first()).map_or(1_000, |m| m.ts + 1);
        d.messages.entry(thread_id.to_string()).or_default().insert(0, text(&id, ts, ME_ID, body));
        Ok(SentMessage { item_id: id, ts })
    }

    async fn mark_seen(&self, thread_id: &str, item_id: &str) -> IgResult<()> {
        self.record(format!("mark_seen {thread_id} {item_id}"))
    }

    async fn post(&self, code: &str) -> IgResult<Option<Post>> {
        self.record(format!("post {code}"))?;
        Ok(self.data.lock().unwrap().posts.get(code).cloned())
    }

    async fn user_posts(&self, username: &str, cursor: Option<&str>) -> IgResult<Option<PostPage>> {
        self.record(format!("user_posts {username} {}", cursor.unwrap_or("-")))?;
        let d = self.data.lock().unwrap();
        let Some(all) = d.grids.get(username) else {
            return Ok(None);
        };
        let (posts, next_cursor) = page(all, cursor, GRID_PAGE);
        Ok(Some(PostPage { posts, next_cursor }))
    }

    async fn fetch_media(&self, url: &str, max_bytes: usize) -> IgResult<Vec<u8>> {
        self.record(format!("fetch_media {url}"))?;
        let d = self.data.lock().unwrap();
        let bytes = d.media.get(url).cloned().ok_or(IgError::NotFound)?;
        if bytes.len() > max_bytes {
            return Err(IgError::Http(format!("media is larger than {max_bytes} bytes")));
        }
        Ok(bytes)
    }
}
