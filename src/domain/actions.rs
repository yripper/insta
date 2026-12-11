//! What each MCP tool does, independent of MCP. Every method that takes a
//! chat accepts an id, @username or part of a name (or `me` for the user's
//! chat with themselves) and refuses to guess between several.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

use super::clock::Timer;
use super::directory::{Directory, direct_id, display_name, is_self_query, profile_username};
use super::errors::{Error, Result};
use super::media::MediaStore;
use super::pending::{Candidate, is_muted, label_active, select_pending};
use super::post_ref::{PostCode, parse_post_ref};
use super::render::{RenderedMessage, duration, render_message, rfc3339};
use super::send_queue::{Enqueued, QueueStatus, SendQueue};
use super::transcripts::{
    PostOutcome, TRANSCRIBE_BATCH, TRANSCRIPTS_MAX, TranscribeReport, TranscriptList, billed_minutes, post_transcript,
    transcript_summary,
};
use super::voice::{
    CATEGORY_SAMPLE, CHAT_SAMPLE, OwnMessage, VoiceContext, observe_own, own_messages, own_messages_in_category,
    stale_profiles, valid_category, voice_context,
};
use crate::ig::InstagramApi;
use crate::ig::types::{
    IgError, Me, MediaItem, Message, MessageKind, Micros, Post, PostKind, Profile, Thread, User, UserHit,
};
use crate::store::{CachedThread, Label, LabelKind, Store, StoredPost, StoredTranscriptItem, WatchLevel};
use crate::whisper::{MAX_AUDIO_BYTES, Transcriber, WhisperError, audio_file_name};

/// Pending chats whose messages get fetched; each is a paced Instagram call.
const PENDING_DETAIL: usize = 5;
const PENDING_MESSAGES: usize = 10;
const NOTE_MAX: usize = 500;
const PROFILE_MAX: usize = 4_000;
const CHAT_NOTES_MAX: usize = 2_000;
/// How far back transcribe_voice looks for the item.
const VOICE_SEARCH_PAGES: usize = 3;
const VOICE_SEARCH_PAGE: usize = 50;
/// One Instagram grid page. More would mean several paced calls per listing.
pub const POSTS_PAGE: usize = 12;
const CAPTION_PREVIEW: usize = 300;
/// Largest post image get_post downloads. Instagram's biggest candidates are
/// a few MiB; anything far past that isn't a post image.
pub const IMAGE_CAP: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct ChatSummary {
    pub id: String,
    pub name: String,
    pub username: String,
    pub last_activity: String,
    pub last_from_me: bool,
    pub unread: bool,
    pub muted: bool,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<Label>,
    /// The chat on instagram.com, when Instagram gave its web id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The user's chat with themselves (`me`): never pending.
    #[serde(rename = "self", skip_serializing_if = "std::ops::Not::not")]
    pub is_self: bool,
}

/// A person from Instagram's search, with the chat insta knows with them.
#[derive(Debug, Serialize)]
pub struct PersonReport {
    #[serde(flatten)]
    pub person: UserHit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProfileReport {
    #[serde(flatten)]
    pub profile: Profile,
    pub link: String,
    /// The 1:1 chat with them, when insta has seen one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PendingEntry {
    pub id: String,
    pub name: String,
    pub last_activity: String,
    /// Instagram shows the newest incoming message as not seen by the user.
    pub unread: bool,
    /// Their messages since the user's last one, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RenderedMessage>,
    /// Older messages of theirs exist: read_history before replying.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more_before: bool,
    /// Messages not fetched (beyond the first few chats): read_history to see them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub not_fetched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PendingReport {
    pub chats: Vec<PendingEntry>,
}

#[derive(Debug, Serialize)]
pub struct HistoryReport {
    pub chat: String,
    pub chat_id: String,
    /// Oldest first.
    pub messages: Vec<RenderedMessage>,
    /// Pass this as `seen_until` when replying.
    pub newest_ts: Option<Micros>,
    /// Pass as `cursor` for older messages.
    pub older_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MarkReport {
    pub chat: String,
    pub marked_seen_until: String,
}

#[derive(Debug, Serialize)]
pub struct LabelReport {
    pub chat: String,
    pub label: Option<Label>,
}

#[derive(Debug, Serialize)]
pub struct VoiceReport {
    #[serde(flatten)]
    pub context: VoiceContext,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_messages_in_chat: Option<Vec<OwnMessage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_messages_in_category: Option<Vec<OwnMessage>>,
}

#[derive(Debug, Serialize)]
pub struct Transcript {
    pub chat: String,
    pub item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Saved {
    pub ok: bool,
}

/// One post of a profile grid. The caption is other people's text.
#[derive(Debug, Serialize)]
pub struct PostSummary {
    /// 1-based place in the grid as the app shows it, pinned posts first.
    pub position: usize,
    pub pinned: bool,
    pub code: String,
    pub link: String,
    pub kind: PostKind,
    pub date: String,
    /// Cut to about 300 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    pub like_count: Option<u64>,
    pub comment_count: Option<u64>,
    /// Images and videos in the post.
    pub items: usize,
}

#[derive(Debug, Serialize)]
pub struct PostList {
    pub user: String,
    pub posts: Vec<PostSummary>,
    /// Pass as `cursor` for the next posts.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PostItemReport {
    /// 1-based, in carousel order.
    pub index: u32,
    pub is_video: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    /// The saved image (a video's cover), when downloaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// A post in full. The caption is other people's text.
#[derive(Debug, Serialize)]
pub struct PostReport {
    pub code: String,
    pub link: String,
    pub author: User,
    pub date: String,
    pub kind: PostKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    pub like_count: Option<u64>,
    pub comment_count: Option<u64>,
    pub items: Vec<PostItemReport>,
}

pub struct Actions {
    api: Arc<dyn InstagramApi>,
    store: Arc<Store>,
    me: Me,
    dir: Directory,
    queue: Arc<SendQueue>,
    whisper: Arc<dyn Transcriber>,
    timer: Arc<dyn Timer>,
    media: MediaStore,
}

fn peer_of(c: &CachedThread) -> User {
    User { id: c.peer_id.clone(), username: c.username.clone(), full_name: c.full_name.clone() }
}

pub fn web_link(web_id: &str) -> String {
    format!("https://www.instagram.com/direct/t/{web_id}/")
}

fn check_category(category: Option<&str>) -> Result<()> {
    match category {
        Some(c) if !valid_category(c) => Err(Error::Invalid("category must match ^[a-z0-9_-]{1,32}$".into())),
        _ => Ok(()),
    }
}

/// Whether a thread (shown as `name`) is what `query` names: its id, its web
/// id or link, `me` for the self-chat, or part of the name.
fn thread_matches(t: &Thread, name: &str, query: &str) -> bool {
    if let Some(id) = direct_id(query) {
        return t.id == id || t.web_id.as_deref() == Some(id.as_str());
    }
    if is_self_query(query) {
        return t.is_self;
    }
    let q = query.trim().trim_start_matches('@').to_lowercase();
    t.id == query.trim() || (!q.is_empty() && name.to_lowercase().contains(&q))
}

/// Voice, notes and categories describe how the user writes to people.
fn not_self(c: &CachedThread) -> Result<()> {
    if c.is_self {
        return Err(Error::Invalid(
            "that's the user's chat with themselves (me): voice, notes and categories are only for chats with other people"
                .into(),
        ));
    }
    Ok(())
}

/// The first `max` characters, with an ellipsis when cut. Cuts on char
/// boundaries, so multibyte text never splits.
fn preview(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_string(),
    }
}

/// Post time (unix seconds) in the RFC 3339 form other tools use.
pub(super) fn post_date(taken_at: i64) -> String {
    rfc3339(taken_at.saturating_mul(1_000_000))
}

/// Where a `list_posts` page starts: the grid position before it, how many
/// posts of the Instagram page were already shown, and Instagram's cursor for
/// that page (`None` for the first). Handed out as `offset:skip:cursor`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GridCursor {
    offset: usize,
    skip: usize,
    ig: Option<String>,
}

impl GridCursor {
    fn parse(raw: Option<&str>) -> Result<GridCursor> {
        let Some(raw) = raw.map(str::trim).filter(|c| !c.is_empty()) else {
            return Ok(GridCursor { offset: 0, skip: 0, ig: None });
        };
        let bad = || Error::Invalid("cursor must be a next_cursor that list_posts returned".into());
        let mut parts = raw.splitn(3, ':');
        let offset = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let skip = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let ig = parts.next().ok_or_else(bad)?;
        Ok(GridCursor { offset, skip, ig: (!ig.is_empty()).then(|| ig.to_string()) })
    }

    fn encode(&self) -> String {
        format!("{}:{}:{}", self.offset, self.skip, self.ig.as_deref().unwrap_or(""))
    }
}

fn post_summary(p: &Post, position: usize) -> PostSummary {
    PostSummary {
        position,
        pinned: p.pinned,
        code: p.code.clone(),
        link: post_link(&p.code),
        kind: p.kind,
        date: post_date(p.taken_at),
        caption: p.caption.as_deref().map(|c| preview(c, CAPTION_PREVIEW)),
        like_count: p.like_count,
        comment_count: p.comment_count,
        items: p.items.len(),
    }
}

pub(super) fn post_link(code: &str) -> String {
    PostCode::new(code).map_or_else(|_| format!("https://www.instagram.com/p/{code}/"), |c| c.link())
}

fn check_len(what: &str, body: &str, max: usize) -> Result<()> {
    let n = body.chars().count();
    if n == 0 || n > max {
        return Err(Error::Invalid(format!("{what} must be 1 to {max} characters (got {n})")));
    }
    Ok(())
}

/// Their messages since the user's last one, oldest first, from a newest-first page.
fn since_my_last(page: &[Message]) -> (Vec<Message>, bool) {
    let theirs: Vec<Message> = page.iter().take_while(|m| !m.from_me).cloned().collect();
    let more = theirs.len() == page.len() && !page.is_empty();
    (theirs.into_iter().rev().collect(), more)
}

impl Actions {
    pub fn new(
        api: Arc<dyn InstagramApi>,
        store: Arc<Store>,
        me: Me,
        queue: Arc<SendQueue>,
        whisper: Arc<dyn Transcriber>,
        timer: Arc<dyn Timer>,
        media_root: PathBuf,
    ) -> Actions {
        let dir = Directory::new(api.clone(), store.clone(), me.clone());
        Actions { api, store, me, dir, queue, whisper, timer, media: MediaStore::new(media_root) }
    }

    pub fn me(&self) -> &Me {
        &self.me
    }

    fn now(&self) -> i64 {
        self.timer.now_secs()
    }

    async fn chat(&self, query: &str) -> Result<CachedThread> {
        self.dir.resolve_one(query, self.now()).await
    }

    /// A chat with another person: the self-chat is refused.
    async fn peer_chat(&self, query: &str) -> Result<CachedThread> {
        let c = self.chat(query).await?;
        not_self(&c)?;
        Ok(c)
    }

    fn thread_name(&self, t: &Thread) -> String {
        self.dir.cached(t).map_or_else(|| t.id.clone(), |c| display_name(&c))
    }

    fn candidate(&self, t: Thread) -> Result<Candidate> {
        Ok(Candidate { state: self.store.thread_state(&t.id)?, label: self.store.label(&t.id)?, thread: t })
    }

    fn summary(&self, c: Candidate) -> ChatSummary {
        let username = match (&c.thread.peer, c.thread.is_self) {
            (_, true) => self.me.username.clone(),
            (Some(p), false) => p.username.clone(),
            (None, false) => String::new(),
        };
        ChatSummary {
            id: c.thread.id.clone(),
            name: self.thread_name(&c.thread),
            username,
            last_activity: rfc3339(c.thread.last_activity_ts),
            last_from_me: c.thread.last_item_from_me,
            unread: c.thread.unread,
            muted: is_muted(&c),
            category: c.state.category,
            label: c.label,
            link: c.thread.web_id.as_deref().map(web_link),
            is_self: c.thread.is_self,
        }
    }

    /// Summaries of the threads that match `query` (all but muted ones
    /// without a query) and are in `category`.
    fn summaries(&self, threads: Vec<Thread>, query: Option<&str>, category: Option<&str>) -> Result<Vec<ChatSummary>> {
        let mut out = Vec::new();
        for t in threads {
            let named = query.is_none_or(|q| thread_matches(&t, &self.thread_name(&t), q));
            let s = self.summary(self.candidate(t)?);
            let shown = if query.is_some() { named } else { !s.muted };
            if shown && category.is_none_or(|c| s.category == c) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// Recent 1:1 chats (and the self-chat, marked), newest first. Muted ones
    /// only show when searched for.
    /// A query that matches none of them looks further: one thread by id or
    /// link, otherwise older chats and Instagram's people search.
    pub async fn list_chats(
        &self,
        query: Option<&str>,
        category: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ChatSummary>> {
        check_category(category)?;
        let now = self.now();
        let q = query.map(str::trim).filter(|q| !q.is_empty());
        let mut out = self.summaries(self.dir.refresh(now).await?, q, category)?;
        if let (true, Some(q)) = (out.is_empty(), q) {
            out = self.older_chats(q, category, now).await?;
        }
        out.truncate(limit);
        Ok(out)
    }

    async fn older_chats(&self, q: &str, category: Option<&str>, now: i64) -> Result<Vec<ChatSummary>> {
        if let Some(id) = direct_id(q) {
            let found = self.dir.lookup_id(&id, now).await?;
            return self.summaries(found.into_iter().collect(), Some(q), category);
        }
        let older = self.dir.deep_scan(now).await?;
        let by_name = self.summaries(older.clone(), Some(q), category)?;
        if !by_name.is_empty() {
            return Ok(by_name);
        }
        // The chat list's name can be out of date; the search knows them by id.
        let people = self.dir.search_people(q).await?;
        let theirs: Vec<Thread> = older
            .into_iter()
            .filter(|t| t.peer.as_ref().is_some_and(|p| people.iter().any(|h| h.id == p.id)))
            .collect();
        self.summaries(theirs, None, category)
    }

    /// People on Instagram matching `query`, with the chat insta knows with each.
    pub async fn search_people(&self, query: &str, limit: usize) -> Result<Vec<PersonReport>> {
        if query.trim().trim_start_matches('@').trim().is_empty() {
            return Err(Error::Invalid("query must not be empty".into()));
        }
        let cached = self.store.cached_threads()?;
        let mut hits = self.dir.search_people(query).await?;
        hits.truncate(limit);
        Ok(hits
            .into_iter()
            .map(|p| {
                let chat_id = cached.iter().find(|c| c.peer_id == p.id).map(|c| c.thread_id.clone());
                PersonReport { person: p, chat_id }
            })
            .collect())
    }

    /// A profile by @username or instagram.com/<username> link.
    pub async fn get_profile(&self, user: &str) -> Result<ProfileReport> {
        let username = profile_username(user)?;
        let profile = self
            .api
            .profile(&username)
            .await?
            .ok_or_else(|| Error::Invalid(format!("Instagram has no account @{username}")))?;
        let chat_id = self.store.cached_threads()?.into_iter().find(|c| c.peer_id == profile.id).map(|c| c.thread_id);
        Ok(ProfileReport { link: format!("https://www.instagram.com/{}/", profile.username), chat_id, profile })
    }

    /// Chats waiting on the user, newest first, with their latest messages.
    /// With `category`, only chats in it.
    pub async fn pending(&self, category: Option<&str>) -> Result<PendingReport> {
        check_category(category)?;
        let now = self.now();
        let mut cands = Vec::new();
        for t in self.dir.refresh(now).await? {
            let c = self.candidate(t)?;
            // Labels that a newer message (or time) ended are cleared for good.
            if let Some(l) = &c.label
                && !label_active(l, &c.thread, now)
            {
                self.store.clear_label(&c.thread.id)?;
            }
            if category.is_none_or(|cat| c.state.category == cat) {
                cands.push(c);
            }
        }
        let mut chats = Vec::new();
        for (i, c) in select_pending(cands, now).into_iter().enumerate() {
            let mut entry = self.pending_entry(&c.thread);
            if i < PENDING_DETAIL {
                match soft(self.recent_from_them(&c.thread).await)? {
                    Ok((msgs, more)) => (entry.messages, entry.more_before) = (msgs, more),
                    Err(e) => entry.error = Some(e),
                }
            } else {
                entry.not_fetched = true;
            }
            chats.push(entry);
        }
        Ok(PendingReport { chats })
    }

    fn pending_entry(&self, t: &Thread) -> PendingEntry {
        let name = self.thread_name(t);
        PendingEntry {
            id: t.id.clone(),
            name,
            last_activity: rfc3339(t.last_activity_ts),
            unread: t.unread,
            messages: vec![],
            more_before: false,
            not_fetched: false,
            error: None,
        }
    }

    async fn recent_from_them(&self, t: &Thread) -> Result<(Vec<RenderedMessage>, bool)> {
        let page = self.api.thread(&t.id, None, PENDING_MESSAGES).await?;
        observe_own(&self.store, &t.id, &page.messages, self.now())?;
        let (msgs, more) = since_my_last(&page.messages);
        Ok((msgs.iter().map(|m| render_message(m, t.peer.as_ref())).collect(), more))
    }

    pub async fn read_history(&self, chat: &str, limit: usize, cursor: Option<&str>) -> Result<HistoryReport> {
        let c = self.chat(chat).await?;
        let page = self.api.thread(&c.thread_id, cursor, limit).await?;
        observe_own(&self.store, &c.thread_id, &page.messages, self.now())?;
        let peer = peer_of(&c);
        let newest_ts = page.messages.iter().map(|m| m.ts).max();
        let messages = page.messages.iter().rev().map(|m| render_message(m, Some(&peer))).collect();
        Ok(HistoryReport {
            chat: display_name(&c),
            chat_id: c.thread_id,
            messages,
            newest_ts,
            older_cursor: page.older_cursor,
        })
    }

    async fn newest(&self, thread_id: &str) -> Result<Option<Message>> {
        Ok(self.api.thread(thread_id, None, 1).await?.messages.into_iter().next())
    }

    /// Marks the chat seen (the other person sees "Seen") up to `item_id` or the newest message.
    pub async fn mark_read(&self, chat: &str, item_id: Option<&str>) -> Result<MarkReport> {
        let c = self.chat(chat).await?;
        let item = match item_id {
            Some(i) => i.to_string(),
            None => self.newest(&c.thread_id).await?.ok_or_else(|| Error::Invalid("chat has no messages".into()))?.id,
        };
        self.api.mark_seen(&c.thread_id, &item).await?;
        Ok(MarkReport { chat: display_name(&c), marked_seen_until: item })
    }

    pub async fn send(&self, chat: &str, text: &str, seen_until: Option<Micros>) -> Result<Enqueued> {
        let c = self.chat(chat).await?;
        self.queue.enqueue(&c.thread_id, &display_name(&c), text, seen_until)
    }

    pub fn send_status(&self, job_id: Option<u64>) -> Result<QueueStatus> {
        self.queue.status(job_id)
    }

    pub async fn set_label(
        &self,
        chat: &str,
        label: LabelKind,
        note: Option<String>,
        snooze_until: Option<i64>,
    ) -> Result<LabelReport> {
        if let Some(n) = &note {
            check_len("note", n, NOTE_MAX)?;
        }
        match (label, snooze_until) {
            (LabelKind::Snoozed, None) => return Err(Error::Invalid("snoozed needs snooze_until".into())),
            (LabelKind::Snoozed, Some(t)) if t <= self.now() => {
                return Err(Error::Invalid("snooze_until must be in the future".into()));
            }
            (LabelKind::Done | LabelKind::Waiting, Some(_)) => {
                return Err(Error::Invalid("snooze_until only goes with label snoozed".into()));
            }
            _ => {}
        }
        let c = self.chat(chat).await?;
        let set_at_ts = self.newest(&c.thread_id).await?.map_or(0, |m| m.ts);
        let l = Label { label, snooze_until, note, set_at_ts };
        self.store.set_label(&c.thread_id, &l)?;
        Ok(LabelReport { chat: display_name(&c), label: Some(l) })
    }

    pub async fn clear_label(&self, chat: &str) -> Result<LabelReport> {
        let c = self.chat(chat).await?;
        self.store.clear_label(&c.thread_id)?;
        Ok(LabelReport { chat: display_name(&c), label: None })
    }

    pub async fn set_watch(&self, chat: &str, level: WatchLevel) -> Result<Saved> {
        let c = self.chat(chat).await?;
        self.store.set_watch(&c.thread_id, level)?;
        Ok(Saved { ok: true })
    }

    pub async fn set_category(&self, chat: &str, category: &str) -> Result<Saved> {
        if !valid_category(category) {
            return Err(Error::Invalid("category must match ^[a-z0-9_-]{1,32}$".into()));
        }
        let c = self.peer_chat(chat).await?;
        self.store.set_category(&c.thread_id, category)?;
        Ok(Saved { ok: true })
    }

    pub async fn get_voice(&self, chat: &str) -> Result<VoiceReport> {
        let c = self.peer_chat(chat).await?;
        let now = self.now();
        let context = voice_context(&self.store, &c.thread_id, now)?;
        let mut report = VoiceReport { my_messages_in_chat: None, my_messages_in_category: None, context };
        if report.context.needs_learning || report.context.notes_stale {
            report.my_messages_in_chat =
                Some(own_messages(self.api.as_ref(), &self.store, &c.thread_id, CHAT_SAMPLE, now).await?);
        }
        if report.context.needs_learning {
            let cat = report.context.category.clone();
            report.my_messages_in_category = Some(
                own_messages_in_category(self.api.as_ref(), &self.store, &cat, &c.thread_id, CATEGORY_SAMPLE, now)
                    .await?,
            );
        }
        Ok(report)
    }

    /// Exactly one of `chat` or `category`.
    pub async fn get_my_messages(
        &self,
        chat: Option<&str>,
        category: Option<&str>,
        limit: usize,
    ) -> Result<Vec<OwnMessage>> {
        let now = self.now();
        match (chat, category) {
            (Some(chat), None) => {
                let c = self.peer_chat(chat).await?;
                own_messages(self.api.as_ref(), &self.store, &c.thread_id, limit, now).await
            }
            (None, Some(cat)) if valid_category(cat) => {
                own_messages_in_category(self.api.as_ref(), &self.store, cat, "", limit, now).await
            }
            (None, Some(_)) => Err(Error::Invalid("category must match ^[a-z0-9_-]{1,32}$".into())),
            _ => Err(Error::Invalid("give exactly one of chat or category".into())),
        }
    }

    pub fn save_profile(&self, category: &str, body: &str) -> Result<Saved> {
        if !valid_category(category) {
            return Err(Error::Invalid("category must match ^[a-z0-9_-]{1,32}$".into()));
        }
        check_len("profile", body, PROFILE_MAX)?;
        self.store.save_profile(category, body, self.now())?;
        Ok(Saved { ok: true })
    }

    pub async fn save_chat_notes(&self, chat: &str, body: &str) -> Result<Saved> {
        check_len("notes", body, CHAT_NOTES_MAX)?;
        let c = self.peer_chat(chat).await?;
        self.store.save_notes(&c.thread_id, body, self.now())?;
        Ok(Saved { ok: true })
    }

    pub fn list_stale_profiles(&self) -> Result<Vec<String>> {
        stale_profiles(&self.store, self.now())
    }

    /// Fetches a voice note's audio and transcribes it. Costs OpenAI money;
    /// nothing is written to disk.
    pub async fn transcribe_voice(&self, chat: &str, item_id: &str) -> Result<Transcript> {
        self.whisper.check_ready().await?;
        let c = self.chat(chat).await?;
        let m = self.find_item(&c.thread_id, item_id).await?;
        let url = match (&m.kind, &m.media_url) {
            (MessageKind::Voice, Some(u)) => u.clone(),
            (MessageKind::Voice, None) => return Err(Error::Invalid("that voice note has no audio url".into())),
            _ => return Err(Error::Invalid(format!("item {item_id} is not a voice note"))),
        };
        let audio = self.api.fetch_media(&url, MAX_AUDIO_BYTES).await?;
        let name = audio_file_name(&audio);
        let text = self.whisper.transcribe(audio, name).await?;
        Ok(Transcript { chat: display_name(&c), item_id: m.id, duration: m.duration_ms.map(duration), text })
    }

    /// Up to `limit` posts of a profile's grid, numbered as the app shows it
    /// (pinned first), positions continuing across pages through the cursor.
    /// One Instagram grid page per call: a cursor that resumes mid-page
    /// re-reads that page and skips what was already shown.
    pub async fn list_posts(&self, user: &str, limit: usize, cursor: Option<&str>) -> Result<PostList> {
        let username = profile_username(user)?;
        let at = GridCursor::parse(cursor)?;
        let limit = limit.clamp(1, POSTS_PAGE);
        let page = self
            .api
            .user_posts(&username, at.ig.as_deref())
            .await?
            .ok_or_else(|| Error::Invalid(format!("Instagram has no account @{username}")))?;
        if page.posts.is_empty() && at.ig.is_none() {
            // Only now: an extra paced call on every listing would be waste.
            self.refuse_if_hidden(&username).await?;
        }
        let shown: Vec<PostSummary> = page
            .posts
            .iter()
            .skip(at.skip)
            .take(limit)
            .enumerate()
            .map(|(i, p)| post_summary(p, at.offset + i + 1))
            .collect();
        let offset = at.offset + shown.len();
        let skip = at.skip + shown.len();
        let next = if skip < page.posts.len() {
            Some(GridCursor { offset, skip, ig: at.ig })
        } else {
            page.next_cursor.map(|c| GridCursor { offset, skip: 0, ig: Some(c) })
        };
        Ok(PostList { user: username, posts: shown, next_cursor: next.map(|c| c.encode()) })
    }

    /// An empty grid is either really empty or a private account the user
    /// doesn't follow; the profile tells which.
    async fn refuse_if_hidden(&self, username: &str) -> Result<()> {
        match self.api.profile(username).await? {
            Some(p) if p.is_private && !p.following => Err(Error::Invalid(format!(
                "@{username} is a private account you don't follow: its posts aren't visible"
            ))),
            _ => Ok(()),
        }
    }

    /// A post in full by link or code. With `download`, its images (and each
    /// video's cover, never the video) are saved under the media folder, or
    /// reused when already there, and their paths returned.
    pub async fn get_post(&self, post: &str, download: bool) -> Result<PostReport> {
        let code = parse_post_ref(post)?;
        let p = self.api.post(code.as_str()).await?.ok_or_else(|| {
            Error::Invalid(format!("post {code} not found (deleted, or from a private account you don't follow)"))
        })?;
        let mut items = Vec::with_capacity(p.items.len());
        for (i, item) in p.items.iter().enumerate() {
            let index = u32::try_from(i + 1).unwrap_or(u32::MAX);
            let path = if download { self.download_item(&code, index, item).await? } else { None };
            items.push(PostItemReport {
                index,
                is_video: item.is_video,
                duration_secs: item.duration_ms.filter(|_| item.is_video).map(|ms| (ms + 500) / 1000),
                path: path.map(|p| p.to_string_lossy().into_owned()),
            });
        }
        Ok(PostReport {
            link: code.link(),
            code: code.as_str().to_string(),
            author: p.author,
            date: post_date(p.taken_at),
            kind: p.kind,
            caption: p.caption,
            like_count: p.like_count,
            comment_count: p.comment_count,
            items,
        })
    }

    async fn download_item(&self, code: &PostCode, index: u32, item: &MediaItem) -> Result<Option<PathBuf>> {
        if let Some(path) = self.media.find(code, index)? {
            return Ok(Some(path));
        }
        let Some(url) = &item.image_url else {
            return Ok(None);
        };
        let bytes = self.api.fetch_media(url, IMAGE_CAP).await?;
        Ok(Some(self.media.save_image(code, index, &bytes)?))
    }

    /// Transcribes every video of 1 to `TRANSCRIBE_BATCH` posts, in input
    /// order. Saved posts come from the store at no cost; new ones are saved
    /// only once all their videos are transcribed. Audio stays in memory.
    /// One post failing doesn't stop the rest; a dead session or a missing
    /// or rejected OpenAI key stops the batch.
    pub async fn transcribe_posts(&self, posts: &[String]) -> Result<TranscribeReport> {
        if posts.is_empty() || posts.len() > TRANSCRIBE_BATCH {
            return Err(Error::Invalid(format!("pass 1 to {TRANSCRIBE_BATCH} posts (got {})", posts.len())));
        }
        let mut batch = Batch::default();
        let mut results = Vec::with_capacity(posts.len());
        for post in posts {
            results.push(self.post_outcome(post, &mut batch).await?);
        }
        let count = |pick: fn(&PostOutcome) -> bool| results.iter().filter(|r| pick(r)).count();
        Ok(TranscribeReport {
            transcribed: count(|r| matches!(r, PostOutcome::Done(t) if !t.from_store)),
            from_store: count(|r| matches!(r, PostOutcome::Done(t) if t.from_store)),
            failed: count(|r| matches!(r, PostOutcome::Failed { .. })),
            billed_minutes: billed_minutes(batch.billed_ms),
            results,
        })
    }

    async fn post_outcome(&self, post: &str, batch: &mut Batch) -> Result<PostOutcome> {
        let failed = |error: String| Ok(PostOutcome::Failed { post: post.to_string(), error });
        let code = match parse_post_ref(post) {
            Ok(code) => code,
            Err(e) => return failed(e.to_string()),
        };
        // A repeat of a post that already failed in this batch would fail (and maybe cost) again.
        if let Some(error) = batch.failed.get(code.as_str()) {
            return failed(error.clone());
        }
        match self.transcribed_post(&code, batch).await {
            Ok((stored, from_store)) => Ok(PostOutcome::Done(post_transcript(post, stored, from_store))),
            Err(e) if aborts_batch(&e) => Err(e),
            Err(e) => {
                batch.failed.insert(code.as_str().to_string(), e.to_string());
                failed(e.to_string())
            }
        }
    }

    /// The saved copy (`true`), or the post fetched, transcribed and saved now.
    async fn transcribed_post(&self, code: &PostCode, batch: &mut Batch) -> Result<(StoredPost, bool)> {
        if let Some(saved) = self.store.transcribed_post(code.as_str())? {
            return Ok((saved, true));
        }
        let p = self
            .api
            .post(code.as_str())
            .await?
            .ok_or_else(|| Error::Invalid("not found (deleted, or private account you don't follow)".into()))?;
        let mut items = Vec::new();
        for (i, item) in p.items.iter().enumerate().filter(|(_, item)| item.is_video) {
            let index = u32::try_from(i + 1).unwrap_or(u32::MAX);
            items.push(self.transcribe_item(index, item, batch).await?);
        }
        let stored = StoredPost {
            code: code.as_str().to_string(),
            author_username: p.author.username,
            author_name: p.author.full_name,
            taken_at: p.taken_at,
            caption: p.caption,
            has_audio: !items.is_empty(),
            transcribed_at: self.now(),
            items,
        };
        self.store.save_transcribed_post(&stored)?;
        Ok((stored, false))
    }

    /// The audio-only track when the post has one: about a tenth of the video's size.
    async fn transcribe_item(&self, index: u32, item: &MediaItem, batch: &mut Batch) -> Result<StoredTranscriptItem> {
        let url = item
            .audio_url
            .as_ref()
            .or(item.video_url.as_ref())
            .ok_or_else(|| Error::Invalid(format!("video {index} has no downloadable audio")))?;
        if !batch.ready {
            // Only before the first download: a batch of saved or photo-only posts needs no key.
            self.whisper.check_ready().await?;
            batch.ready = true;
        }
        let audio = self.api.fetch_media(url, MAX_AUDIO_BYTES).await.map_err(|e| over_whisper_cap(e, index))?;
        let name = audio_file_name(&audio);
        let transcript = self.whisper.transcribe(audio, name).await?;
        batch.billed_ms += item.duration_ms.unwrap_or(0);
        Ok(StoredTranscriptItem { index, duration_ms: item.duration_ms, transcript })
    }

    /// Saved post transcripts, newest first, optionally only those whose
    /// transcript, caption or author username contains `query`. No network.
    pub fn list_transcripts(&self, query: Option<&str>, limit: usize) -> Result<TranscriptList> {
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let posts = self.store.search_transcribed_posts(query, limit.clamp(1, TRANSCRIPTS_MAX))?;
        Ok(TranscriptList { transcripts: posts.iter().map(|p| transcript_summary(p, query)).collect() })
    }

    async fn find_item(&self, thread_id: &str, item_id: &str) -> Result<Message> {
        let mut cursor: Option<String> = None;
        for _ in 0..VOICE_SEARCH_PAGES {
            let page = self.api.thread(thread_id, cursor.as_deref(), VOICE_SEARCH_PAGE).await?;
            if let Some(m) = page.messages.into_iter().find(|m| m.id == item_id) {
                return Ok(m);
            }
            cursor = page.older_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Err(Error::Invalid(format!("item {item_id} not found in the recent messages of this chat")))
    }
}

/// Splits per-chat failures (reported, the rest goes on) from a dead session
/// (aborts: nothing else will work either).
fn soft<T>(r: Result<T>) -> Result<std::result::Result<T, String>> {
    match r {
        Err(e) if e.is_fatal() => Err(e),
        Err(e) => Ok(Err(e.to_string())),
        Ok(v) => Ok(Ok(v)),
    }
}

/// State shared by the posts of one `transcribe_posts` call.
#[derive(Default)]
struct Batch {
    /// `check_ready` already passed.
    ready: bool,
    /// Duration of the audio OpenAI transcribed, unknown durations as 0.
    billed_ms: u64,
    /// Post code → error, for posts that failed earlier in the batch.
    failed: HashMap<String, String>,
}

/// Like `soft`'s fatal errors, plus a missing or rejected OpenAI key: every
/// later post would fail the same way.
fn aborts_batch(e: &Error) -> bool {
    e.is_fatal() || matches!(e, Error::Whisper(WhisperError::MissingKey | WhisperError::BadKey))
}

/// Turns the download cap into the limit the user actually hits: Whisper's.
fn over_whisper_cap(e: IgError, index: u32) -> Error {
    match e {
        IgError::TooLarge { .. } => Error::Invalid(format!("video {index}: its audio is over Whisper's 25 MB limit")),
        e => Error::Ig(e),
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
