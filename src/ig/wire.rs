//! Instagram web GraphQL JSON → domain types. Pure functions over
//! `serde_json::Value` so a renamed or missing field degrades one message
//! instead of failing a whole page. Shapes are documented in
//! `docs/endpoints.md` (captured from instagram.com/direct, 2026-11-07).

use serde_json::Value;

use super::types::{
    IgError, InboxPage, MediaItem, Message, MessageKind, Micros, Post, PostKind, PostPage, Profile, SentMessage,
    Thread, ThreadPage, User, UserHit,
};

const WEB: &str = "https://www.instagram.com";

/// Ids that identify the viewer in Instagram's responses. Message senders are
/// keyed by the *interop fbid*, not the Instagram user id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    pub interop_fbid: String,
    pub mailbox_id: String,
}

/// A parsed inbox page plus what it taught us about the viewer.
pub struct ParsedInbox {
    pub page: InboxPage,
    pub viewer: Option<Viewer>,
    /// `thread_key` of the newest thread: the only id `IGDThreadDetailQuery` takes.
    pub first_thread_key: Option<String>,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn non_empty(v: Option<&str>) -> Option<String> {
    v.filter(|t| !t.is_empty()).map(str::to_owned)
}

/// Instagram sends millisecond timestamps as strings.
fn ms_to_micros(v: Option<&str>) -> Micros {
    v.and_then(|t| t.parse::<i64>().ok()).unwrap_or(0).saturating_mul(1_000)
}

/// Turns an error-shaped GraphQL body into the matching `IgError`.
/// Returns `None` when the body has data.
pub fn graphql_error(body: &Value) -> Option<IgError> {
    // REST-style failures ({"message": "checkpoint_required", "status": "fail"}).
    if let Some(msg) = s(body, "message") {
        return Some(classify_message(msg));
    }
    let errors = body.get("errors").and_then(Value::as_array)?;
    if body.get("data").is_some_and(|d| !d.is_null()) {
        // Partial errors next to data: the data is still usable.
        return None;
    }
    let msg = errors.iter().filter_map(|e| s(e, "message")).collect::<Vec<_>>().join("; ");
    Some(classify_message(&msg))
}

fn classify_message(msg: &str) -> IgError {
    let m = msg.to_lowercase();
    if m.contains("checkpoint") || m.contains("challenge") || m.contains("feedback_required") {
        IgError::Challenge
    } else if m.contains("login_required") || m.contains("not logged in") {
        IgError::NeedsLogin
    } else if m.contains("please wait") || m.contains("rate limit") || m.contains("too many") {
        IgError::RateLimited { retry_after_secs: None }
    } else {
        IgError::Http(format!("Instagram GraphQL error: {msg}"))
    }
}

/// The value after `marker` up to the next quote, if non-empty.
fn quoted_after(html: &str, marker: &str) -> Option<String> {
    let start = html.find(marker)? + marker.len();
    let len = html[start..].find('"')?;
    (len > 0).then(|| html[start..start + len].to_owned())
}

/// `"async_get_token":"…"` in the inbox HTML (inside `DTSGInitialData`): the
/// `fb_dtsg_ag` query parameter REST calls like the DM search need. Without
/// it they answer error 1357004.
pub fn extract_async_token(html: &str) -> Option<String> {
    quoted_after(html, "\"async_get_token\":\"")
}

/// `"profile_id":"<digits>"` in a profile page's HTML. A username with no
/// account renders a page without it (still 200).
pub fn extract_profile_id(html: &str) -> Option<String> {
    quoted_after(html, "\"profile_id\":\"").filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
}

/// `"DTSGInitialData",[],{"token":"…"}` in the inbox HTML: the per-session
/// token every GraphQL POST needs as `fb_dtsg`.
pub fn extract_dtsg(html: &str) -> Option<String> {
    ["\"DTSGInitialData\",[],{\"token\":\"", "\"dtsg\":{\"token\":\""].iter().find_map(|m| quoted_after(html, m))
}

/// `PolarisDirectInboxQuery` (first page) and
/// `IGDThreadListOffMsysPaginationQuery` (later pages) share the
/// `threads_by_folder` shape under different roots.
pub fn parse_inbox(body: &Value) -> Result<ParsedInbox, IgError> {
    parse_inbox_inner(body, None)
}

/// Like `parse_inbox`, for a page whose threads don't carry the viewer: "from
/// me" and "unread" are judged against the viewer we already know.
pub fn parse_inbox_with(body: &Value, known: &Viewer) -> Result<ParsedInbox, IgError> {
    parse_inbox_inner(body, Some(known))
}

fn parse_inbox_inner(body: &Value, known: Option<&Viewer>) -> Result<ParsedInbox, IgError> {
    let data = body.get("data").ok_or_else(|| IgError::Decode("inbox: no data".into()))?;
    let mailbox = data
        .get("get_slide_mailbox_for_iris_subscription")
        .or_else(|| data.get("fetch__SlideMailbox"))
        .ok_or_else(|| IgError::Decode("inbox: no mailbox".into()))?;
    let folder = mailbox.get("threads_by_folder").ok_or_else(|| IgError::Decode("inbox: no threads".into()))?;
    let nodes: Vec<&Value> = folder
        .get("edges")
        .and_then(Value::as_array)
        .map(|e| e.iter().filter_map(|x| x.pointer("/node/as_ig_direct_thread")).collect())
        .unwrap_or_default();

    let viewer = nodes.first().and_then(|t| {
        Some(Viewer {
            interop_fbid: s(t.get("viewer")?, "interop_messaging_user_fbid")?.to_owned(),
            mailbox_id: s(mailbox, "id")?.to_owned(),
        })
    });
    let my_fbid = viewer.as_ref().or(known).map(|v| v.interop_fbid.as_str()).unwrap_or("");
    let threads = nodes.iter().filter_map(|t| parse_thread(t, my_fbid)).collect();
    let page_info = folder.get("page_info");
    let has_next = page_info.and_then(|p| p.get("has_next_page")).and_then(Value::as_bool).unwrap_or(false);
    let next_cursor = if has_next { page_info.and_then(|p| non_empty(s(p, "end_cursor"))) } else { None };
    Ok(ParsedInbox {
        page: InboxPage { threads, next_cursor },
        viewer,
        first_thread_key: nodes.first().and_then(|t| non_empty(s(t, "thread_key"))),
    })
}

fn parse_thread(t: &Value, my_fbid: &str) -> Option<Thread> {
    let id = s(t, "id")?.to_owned();
    let is_group = t.get("is_group").and_then(Value::as_bool).unwrap_or(false);
    let users = t.get("users").and_then(Value::as_array);
    let peer = if is_group { None } else { users.and_then(|u| u.first()).map(parse_user) };
    // The self-chat lists nobody but the viewer, who is never in `users`.
    let is_self = !is_group && users.is_some_and(|u| u.is_empty());
    let previews: Vec<&Value> = t
        .pointer("/slide_messages/edges")
        .and_then(Value::as_array)
        .map(|e| e.iter().filter_map(|x| x.get("node")).collect())
        .unwrap_or_default();
    // Previews come newest first.
    let newest = previews.first();
    let last_item_from_me = newest.is_some_and(|n| s(n, "sender_fbid") == Some(my_fbid));
    let newest_incoming_ms = previews
        .iter()
        .find(|n| s(n, "sender_fbid") != Some(my_fbid))
        .map(|n| ms_to_micros(s(n, "timestamp_ms")) / 1_000);
    let my_watermark_ms = t
        .get("slide_read_receipts")
        .and_then(Value::as_array)
        .and_then(|r| r.iter().find(|x| s(x, "participant_fbid") == Some(my_fbid)))
        .map(|x| ms_to_micros(s(x, "watermark_timestamp_ms")) / 1_000)
        .unwrap_or(0);
    let marked_unread = t.get("marked_as_unread").and_then(Value::as_bool).unwrap_or(false);
    let unread = marked_unread || newest_incoming_ms.is_some_and(|ms| ms > my_watermark_ms);
    Some(Thread {
        id,
        web_id: non_empty(s(t, "thread_key")),
        is_group,
        peer,
        is_self,
        last_activity_ts: ms_to_micros(s(t, "last_activity_timestamp_ms")),
        last_item_from_me,
        unread,
        muted_in_app: t.get("is_muted").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_user(u: &Value) -> User {
    User {
        id: s(u, "id").unwrap_or_default().to_owned(),
        username: s(u, "username").unwrap_or_default().to_owned(),
        full_name: s(u, "full_name").unwrap_or_default().to_owned(),
    }
}

/// `IGDMessageListOffMsysQuery`: newest first, `end_cursor` pages older.
pub fn parse_messages(body: &Value, my_fbid: &str) -> Result<ThreadPage, IgError> {
    let msgs = body.pointer("/data/fetch__SlideThread/as_ig_direct_thread/slide_messages").ok_or(IgError::NotFound)?;
    let messages = msgs
        .get("edges")
        .and_then(Value::as_array)
        .map(|e| e.iter().filter_map(|x| x.get("node")).filter_map(|n| parse_message(n, my_fbid)).collect())
        .unwrap_or_default();
    let has_next = msgs.pointer("/page_info/has_next_page").and_then(Value::as_bool).unwrap_or(false);
    let older_cursor =
        if has_next { non_empty(msgs.pointer("/page_info/end_cursor").and_then(Value::as_str)) } else { None };
    Ok(ThreadPage { messages, older_cursor })
}

fn parse_message(n: &Value, my_fbid: &str) -> Option<Message> {
    let sender_fbid = s(n, "sender_fbid").unwrap_or_default();
    // `sender.igid` is the Instagram user id (what `Thread.peer.id` holds);
    // `sender_fbid` is a separate interop id, only good for telling "me".
    let sender_id = n.pointer("/sender/igid").and_then(Value::as_str).unwrap_or(sender_fbid).to_owned();
    let mut m = Message {
        id: s(n, "id").or_else(|| s(n, "message_id"))?.to_owned(),
        ts: ms_to_micros(s(n, "timestamp_ms")),
        from_me: !my_fbid.is_empty() && sender_fbid == my_fbid,
        sender_id,
        kind: MessageKind::Text,
        text: non_empty(s(n, "text_body")),
        link: None,
        media_url: None,
        duration_ms: None,
    };
    let content = n.get("content").cloned().unwrap_or(Value::Null);
    let content_type = s(n, "content_type").unwrap_or("UNKNOWN");
    match s(&content, "__typename").unwrap_or("") {
        "SlideMessageText" => {}
        "SlideMessageAdminText" => {
            let line: Vec<&str> = content
                .get("text_fragments")
                .and_then(Value::as_array)
                .map(|f| f.iter().filter_map(|x| s(x, "plaintext")).collect())
                .unwrap_or_default();
            m.text = non_empty(Some(&line.join("")));
            let reaction = content.get("is_reaction_action_log").and_then(Value::as_bool).unwrap_or(false);
            m.kind = if reaction { MessageKind::Like } else { MessageKind::Other("system".into()) };
        }
        "SlideMessageXMAContent" => apply_xma(&mut m, &content, content_type),
        "SlideMessageAudiosContent" => {
            let a = content.pointer("/audio_attachments/0");
            m.kind = MessageKind::Voice;
            m.media_url = a.and_then(|a| non_empty(s(a, "attachment_cdn_url")));
            m.duration_ms = a.and_then(|a| a.get("playable_duration_ms")).and_then(Value::as_u64);
        }
        "SlideMessageImageContent" | "SlideMessageRavenImageContent" => m.kind = MessageKind::Image,
        "SlideMessageAnimatedMediaContent" => m.kind = MessageKind::Gif,
        t if t.contains("Video") => m.kind = MessageKind::Video,
        _ if m.text.is_some() && content_type == "TEXT" => {}
        _ => m.kind = MessageKind::Other(content_type.to_lowercase()),
    }
    Some(m)
}

/// Shared reels, posts and stories arrive as "XMA" cards.
fn apply_xma(m: &mut Message, content: &Value, content_type: &str) {
    let xma = content.get("xma").cloned().unwrap_or(Value::Null);
    let target = s(&xma, "target_url").filter(|u| !u.is_empty());
    let path = target.map(|u| u.trim_start_matches(WEB)).unwrap_or("");
    // Reel and post links carry tracking params; the path alone opens them.
    let clean = if path.starts_with("/reel/") || path.starts_with("/p/") { path.split('?').next() } else { None };
    m.link = target.map(|u| match clean {
        Some(p) => format!("{WEB}{p}"),
        None if u.starts_with('/') => format!("{WEB}{u}"),
        None => u.to_owned(),
    });
    m.kind = if content_type.starts_with("MONTAGE") || path.starts_with("/stories/") {
        MessageKind::Story
    } else if path.starts_with("/reel/") {
        MessageKind::Reel
    } else if path.starts_with("/p/") {
        MessageKind::Post
    } else if target.is_some() {
        MessageKind::Link
    } else {
        MessageKind::Other("unavailable_share".into())
    };
    if m.text.is_none() {
        m.text = non_empty(s(content, "xma_text_body"))
            .or_else(|| non_empty(s(&xma, "caption_body_text")))
            .or_else(|| non_empty(s(&xma, "title_text")));
    }
}

/// `IGDirectTextSendMutation` response.
pub fn parse_sent(body: &Value) -> Result<SentMessage, IgError> {
    let r = body
        .pointer("/data/xig_direct_text_send_with_slide_messaging_response")
        .ok_or_else(|| IgError::Decode("send: no response object".into()))?;
    let item_id =
        s(r, "message_id").or_else(|| s(r, "id")).ok_or_else(|| IgError::Decode("send: no message id".into()))?;
    Ok(SentMessage { item_id: item_id.to_owned(), ts: ms_to_micros(s(r, "timestamp_ms")) })
}

/// `IGDThreadDetailQuery`: one thread by `thread_fbid`, which takes either
/// the thread id or its `thread_key`. A null thread means no such thread.
pub fn parse_thread_detail(body: &Value) -> Result<Option<Thread>, IgError> {
    let root = body
        .pointer("/data/get_slide_thread_nullable")
        .ok_or_else(|| IgError::Decode("thread detail: no data".into()))?;
    let Some(t) = root.get("as_ig_direct_thread").filter(|t| !t.is_null()) else {
        return Ok(None);
    };
    let my_fbid = t.pointer("/viewer/interop_messaging_user_fbid").and_then(Value::as_str).unwrap_or("");
    Ok(parse_thread(t, my_fbid))
}

/// Ids arrive as strings in some responses and numbers in others.
fn id_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn flag(v: &Value, pointer: &str) -> bool {
    v.pointer(pointer).and_then(Value::as_bool).unwrap_or(false)
}

/// `ranked_recipients` (the DM search): `payload.ranked_recipients[].user`.
/// Entries without a user (other result kinds) are skipped.
pub fn parse_user_hits(payload: &Value) -> Vec<UserHit> {
    let Some(items) = payload.get("ranked_recipients").and_then(Value::as_array) else {
        return vec![];
    };
    items
        .iter()
        .filter_map(|x| x.get("user"))
        .filter_map(|u| {
            Some(UserHit {
                id: id_string(u.get("pk")).or_else(|| id_string(u.get("pk_id")))?,
                username: non_empty(s(u, "username"))?,
                full_name: s(u, "full_name").unwrap_or_default().to_owned(),
                is_private: flag(u, "/is_private"),
                is_verified: flag(u, "/is_verified"),
                following: flag(u, "/friendship_status/following"),
                followed_by: flag(u, "/friendship_status/followed_by"),
            })
        })
        .collect()
}

/// `PolarisProfilePageContentQuery`: `data.user`. A null user is no profile.
pub fn parse_profile(body: &Value) -> Option<Profile> {
    let u = body.pointer("/data/user").filter(|u| !u.is_null())?;
    let count = |k: &str| u.get(k).and_then(Value::as_u64);
    Some(Profile {
        id: id_string(u.get("pk")).or_else(|| id_string(u.get("id")))?,
        username: non_empty(s(u, "username"))?,
        full_name: s(u, "full_name").unwrap_or_default().to_owned(),
        biography: s(u, "biography").unwrap_or_default().to_owned(),
        external_url: non_empty(s(u, "external_url")),
        category: non_empty(s(u, "category")),
        follower_count: count("follower_count"),
        following_count: count("following_count"),
        media_count: count("media_count"),
        is_private: flag(u, "/is_private"),
        is_verified: flag(u, "/is_verified"),
        following: flag(u, "/friendship_status/following"),
        followed_by: flag(u, "/friendship_status/followed_by"),
    })
}

/// `IGDThreadDetailQuery` is the only response with the viewer's username.
pub fn parse_viewer_username(body: &Value) -> Option<String> {
    non_empty(
        body.pointer("/data/get_slide_thread_nullable/as_ig_direct_thread/viewer/username").and_then(Value::as_str),
    )
}

/// Lookups by code or username answer `errors[]` with `field_exception` when
/// Instagram has no such post or account. Checked whether or not `data` came
/// along, since a field error may sit next to a null root.
pub fn is_field_exception(body: &Value) -> bool {
    body.get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errs| errs.iter().filter_map(|e| s(e, "message")).any(|m| m.contains("field_exception")))
}

/// `PolarisPostRootQuery`: `data.xdt_api__v1__media__shortcode__web_info.items[0]`.
/// No items means no post.
pub fn parse_post_query(body: &Value) -> Result<Option<Post>, IgError> {
    let items = body
        .pointer("/data/xdt_api__v1__media__shortcode__web_info/items")
        .and_then(Value::as_array)
        .ok_or_else(|| IgError::Decode("post: no items".into()))?;
    let Some(media) = items.first() else {
        return Ok(None);
    };
    parse_post(media).map(Some).ok_or_else(|| IgError::Decode("post: unexpected media shape".into()))
}

/// The profile grid (`PolarisProfilePostsQuery` and its `_connection` next
/// pages): `data.xdt_api__v1__feed__user_timeline_graphql_connection`. Order
/// is kept: Instagram puts pinned posts first. A node that doesn't parse is
/// skipped rather than failing the page.
pub fn parse_post_page(body: &Value) -> Result<PostPage, IgError> {
    let conn = body
        .pointer("/data/xdt_api__v1__feed__user_timeline_graphql_connection")
        .filter(|c| !c.is_null())
        .ok_or_else(|| IgError::Decode("profile posts: no connection".into()))?;
    let posts = conn
        .get("edges")
        .and_then(Value::as_array)
        .map(|e| e.iter().filter_map(|x| x.get("node")).filter_map(parse_post).collect())
        .unwrap_or_default();
    let has_next = flag(conn, "/page_info/has_next_page");
    let next_cursor =
        if has_next { non_empty(conn.pointer("/page_info/end_cursor").and_then(Value::as_str)) } else { None };
    Ok(PostPage { posts, next_cursor })
}

/// One Media object (post query or grid node). `None` without a pk, a code
/// or a known `media_type`.
pub fn parse_post(m: &Value) -> Option<Post> {
    let kind = match m.get("media_type").and_then(Value::as_u64)? {
        1 => PostKind::Photo,
        2 => PostKind::Video,
        8 => PostKind::Carousel,
        _ => return None,
    };
    let items = if kind == PostKind::Carousel {
        m.get("carousel_media").and_then(Value::as_array).map(|c| c.iter().map(parse_media_item).collect())
    } else {
        Some(vec![parse_media_item(m)])
    };
    let author = m.get("user").cloned().unwrap_or(Value::Null);
    Some(Post {
        pk: id_string(m.get("pk"))?,
        code: non_empty(s(m, "code"))?,
        kind,
        taken_at: m.get("taken_at").and_then(Value::as_i64).unwrap_or(0),
        author: User {
            id: id_string(author.get("pk")).or_else(|| id_string(author.get("id"))).unwrap_or_default(),
            username: s(&author, "username").unwrap_or_default().to_owned(),
            full_name: s(&author, "full_name").unwrap_or_default().to_owned(),
        },
        caption: non_empty(m.pointer("/caption/text").and_then(Value::as_str)),
        like_count: m.get("like_count").and_then(Value::as_u64),
        comment_count: m.get("comment_count").and_then(Value::as_u64),
        pinned: m.get("timeline_pinned_user_ids").and_then(Value::as_array).is_some_and(|p| !p.is_empty()),
        items: items.unwrap_or_default(),
    })
}

/// A photo/video post's top level, or one carousel child: both carry the
/// same media fields.
fn parse_media_item(m: &Value) -> MediaItem {
    let manifest = s(m, "video_dash_manifest").unwrap_or("");
    MediaItem {
        is_video: m.get("media_type").and_then(Value::as_u64) == Some(2),
        image_url: largest_image(m),
        video_url: m.pointer("/video_versions/0/url").and_then(Value::as_str).and_then(|u| non_empty(Some(u))),
        audio_url: mpd_audio_url(manifest),
        duration_ms: mpd_duration_ms(manifest),
    }
}

/// The candidate with the most pixels. Instagram lists the largest first
/// today, but nothing promises that order.
fn largest_image(m: &Value) -> Option<String> {
    let candidates = m.pointer("/image_versions2/candidates").and_then(Value::as_array)?;
    candidates
        .iter()
        .filter_map(|c| {
            let url = non_empty(s(c, "url"))?;
            let dim = |k: &str| c.get(k).and_then(Value::as_u64).unwrap_or(0);
            Some((dim("width").saturating_mul(dim("height")), url))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, url)| url)
}

/// The value of `name="…"` inside one XML start tag. The name must start an
/// attribute, so `contentType` doesn't match `xcontentType`.
fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("{name}=\"");
    let mut from = 0;
    while let Some(i) = tag[from..].find(&marker) {
        let at = from + i;
        let starts_attr = tag[..at].chars().next_back().is_some_and(char::is_whitespace);
        if starts_attr {
            let start = at + marker.len();
            let len = tag[start..].find('"')?;
            return Some(&tag[start..start + len]);
        }
        from = at + marker.len();
    }
    None
}

/// The start tag of the first `<name …>` at or after `from`, and where it ends.
fn start_tag<'a>(xml: &'a str, name: &str, from: usize) -> Option<(&'a str, usize)> {
    let open = format!("<{name}");
    let mut at = from;
    loop {
        let i = at + xml[at..].find(&open)?;
        let after = i + open.len();
        // `<AdaptationSet` must not match `<AdaptationSetX`.
        if xml[after..].starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
            let end = after + xml[after..].find('>')? + 1;
            return Some((&xml[i..end], end));
        }
        at = after;
    }
}

/// `<BaseURL>` of the audio `AdaptationSet` in a DASH manifest: an audio-only
/// mp4, a fraction of the video's size, which is what transcription needs.
fn mpd_audio_url(mpd: &str) -> Option<String> {
    let mut from = 0;
    while let Some((tag, body_start)) = start_tag(mpd, "AdaptationSet", from) {
        let body_end = mpd[body_start..].find("</AdaptationSet>").map_or(mpd.len(), |i| body_start + i);
        if xml_attr(tag, "contentType") == Some("audio") {
            let set = &mpd[body_start..body_end];
            let (_, url_start) = start_tag(set, "BaseURL", 0)?;
            let url_end = url_start + set[url_start..].find("</BaseURL>")?;
            return non_empty(Some(xml_unescape(set[url_start..url_end].trim()).as_str()));
        }
        from = body_end;
    }
    None
}

/// `MPD@mediaPresentationDuration`, the only duration a Media object carries.
fn mpd_duration_ms(mpd: &str) -> Option<u64> {
    let (tag, _) = start_tag(mpd, "MPD", 0)?;
    iso8601_duration_ms(xml_attr(tag, "mediaPresentationDuration")?)
}

/// ISO-8601 durations as DASH writes them (`PT60.672291S`, `PT1M2.5S`,
/// `PT1H`, optionally with days). Sub-millisecond digits are dropped. Years
/// and months have no fixed length, so they're refused.
fn iso8601_duration_ms(d: &str) -> Option<u64> {
    let rest = d.strip_prefix('P')?;
    let mut in_time = false;
    let mut total: u64 = 0;
    let mut num = String::new();
    let mut parts = 0;
    for c in rest.chars() {
        match c {
            'T' if !in_time && num.is_empty() => in_time = true,
            '0'..='9' | '.' => num.push(c),
            unit => {
                let secs: u64 = match (unit, in_time) {
                    ('D', false) => 86_400,
                    ('H', true) => 3_600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
                total = total.checked_add(decimal_ms(&num)?.checked_mul(secs)?)?;
                num.clear();
                parts += 1;
            }
        }
    }
    (num.is_empty() && parts > 0).then_some(total)
}

/// `"60.672291"` → 60672: a decimal number of units, in thousandths.
fn decimal_ms(n: &str) -> Option<u64> {
    let (whole, frac) = n.split_once('.').unwrap_or((n, ""));
    if whole.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let milli: String = frac.chars().chain("000".chars()).take(3).collect();
    whole.parse::<u64>().ok()?.checked_mul(1_000)?.checked_add(milli.parse::<u64>().ok()?)
}

/// The five predefined XML entities. `&amp;` goes last so `&amp;lt;` stays `&lt;`.
fn xml_unescape(v: &str) -> String {
    v.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
