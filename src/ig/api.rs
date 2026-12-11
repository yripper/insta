use async_trait::async_trait;

use super::types::{IgError, InboxPage, Me, Post, PostPage, Profile, SentMessage, Thread, ThreadPage, UserHit};

pub type IgResult<T> = Result<T, IgError>;

/// Everything insta needs from Instagram. `HttpInstagram` talks to the real
/// web endpoints; `fake::FakeInstagram` backs the tests.
#[async_trait]
pub trait InstagramApi: Send + Sync {
    /// The logged-in account. Also how a session is validated.
    async fn whoami(&self) -> IgResult<Me>;
    /// Threads newest first. May include groups; the domain keeps 1:1 only.
    async fn inbox(&self, cursor: Option<&str>, limit: usize) -> IgResult<InboxPage>;
    /// Messages newest first, plus a cursor for older ones.
    async fn thread(&self, thread_id: &str, cursor: Option<&str>, limit: usize) -> IgResult<ThreadPage>;
    /// One thread by its id or its web link id (`thread_key`), wherever it
    /// sits in the inbox. `None` when Instagram has no such thread. Marks nothing seen.
    async fn thread_info(&self, id: &str) -> IgResult<Option<Thread>>;
    /// People matching `query` in Instagram's DM search, best match first.
    async fn search_users(&self, query: &str) -> IgResult<Vec<UserHit>>;
    /// A profile by username (lowercase, already validated). `None` when no such account.
    async fn profile(&self, username: &str) -> IgResult<Option<Profile>>;
    /// One post or reel by its code (already validated). `None` when Instagram
    /// has no such post.
    async fn post(&self, code: &str) -> IgResult<Option<Post>>;
    /// A page of a profile's grid by username (lowercase, already validated),
    /// as the app orders it: pinned posts first. `None` when no such account.
    async fn user_posts(&self, username: &str, cursor: Option<&str>) -> IgResult<Option<PostPage>>;
    async fn send_text(&self, thread_id: &str, text: &str) -> IgResult<SentMessage>;
    /// Shows "Seen" to the other person, up to `item_id`.
    async fn mark_seen(&self, thread_id: &str, item_id: &str) -> IgResult<()>;
    /// Downloads a media URL Instagram returned (voice notes, post images,
    /// post audio). Fails past `max_bytes`.
    async fn fetch_media(&self, url: &str, max_bytes: usize) -> IgResult<Vec<u8>>;
}
