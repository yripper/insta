# Instagram web DM endpoints (captured 2026-11-07)

Ground truth for `src/ig/http.rs`. Captured from instagram.com/direct in a logged-in browser,
then replayed from a non-browser client (Playwright APIRequestContext) to confirm the minimal
request. All ids below are fake. When Instagram changes something, re-capture and update this
file first, then the code.

Web DMs no longer use the old REST API: `GET /api/v1/direct_v2/inbox/` returns 404 (an HTML page)
for a web session. Everything goes through GraphQL. The page also opens websockets
(gateway.instagram.com/ws/*, edge-chat), but reading, sending and marking seen are all plain
HTTP GraphQL calls; the websockets only carry realtime push, typing and presence, which insta
doesn't need.

## Auth

- Cookies: the browser session for `.instagram.com`. Confirmed with the full cookie jar; the
  minimal subset (`sessionid`, `csrftoken`, `ds_user_id`) is what `insta login` asks for and must
  be confirmed on the first real run (`insta status`).
- `ds_user_id` == the viewer's Instagram id (`viewer.id` in thread responses).
- `fb_dtsg`: a per-session CSRF token for GraphQL. Fetch `GET https://www.instagram.com/direct/inbox/`
  with the cookies and a browser User-Agent, then extract it from the HTML with
  `"DTSGInitialData",[],{"token":"<fb_dtsg>"` (a fallback pattern `"dtsg":{"token":"<fb_dtsg>"` also
  matched). Cache it in memory and refetch on failure. Not found in the HTML → treat as NeedsLogin.
- There's no refresh token. When `sessionid` dies, the user logs in again in the browser.

## GraphQL call

```
POST https://www.instagram.com/api/graphql
Content-Type: application/x-www-form-urlencoded
User-Agent: <desktop Chrome UA>
X-IG-App-ID: 936619743392459
Sec-Fetch-Site: same-origin        # REQUIRED: without it the response is an HTML page
Cookie: <session cookies>

fb_dtsg=<fb_dtsg>&doc_id=<doc_id>&variables=<json>&fb_api_req_friendly_name=<name>
```

Also send `Accept-Language` (insta: `es-CL,es;q=0.9,en;q=0.8`): without it system lines ("liked a message") come back in an arbitrary locale.

Bisected: Origin, Referer, Sec-Fetch-Mode/Dest, X-CSRFToken, X-FB-LSD/lsd and X-ASBD-ID are all
optional. Without `fb_dtsg`, or without `Sec-Fetch-Site`, the response is HTML. The response is JSON
`{data, extensions}`; on failure it's `{errors:[{message}]}` (e.g. "missing_required_variable_value").

`doc_id`s are tied to the web bundle and can change when Instagram deploys. They live in one table
of constants in `src/ig/http.rs` (not overridable at runtime), so a change is a one-line code edit.

Every `__relay_internal__pv__*` variable below is a feature flag the web client sends; send the
same values.

### Inbox (first page)
name `PolarisDirectInboxQuery`, doc_id `28881837051457834`
vars: `{device_id_for_iris_subscription: <uuid v4, generate once per install and keep>,
  __relay_internal__pv__IGDIsProfessionalAccountGKrelayprovider: false,
  __relay_internal__pv__IGDPinnedThreadsRenderEnabledGKrelayprovider: true,
  __relay_internal__pv__IGDMaxUnreadMessagesCountrelayprovider: 5,
  __relay_internal__pv__IGDThreadListActionsEnabledGKrelayprovider: true}`
(no device id → `missing_required_variable_value`)
resp: `data.get_slide_mailbox_for_iris_subscription`:
- `id` — the **mailbox id** (needed for the next page; not the viewer id)
- `threads_by_folder.edges[].node.as_ig_direct_thread` → Thread (below), 15 per page
- `threads_by_folder.page_info {end_cursor, has_next_page}`

### Inbox (next pages)
name `IGDThreadListOffMsysPaginationQuery`, doc_id `29461858216751557`
vars: `{count: <n>, cursor: <end_cursor>, folder: "INBOX", newer_than_timestamp_ms: null, id: <mailbox id>,
  __relay_internal__pv__IGDPinnedThreadsRenderEnabledGKrelayprovider: true,
  __relay_internal__pv__IGDMaxUnreadMessagesCountrelayprovider: 5,
  __relay_internal__pv__IGDThreadListActionsEnabledGKrelayprovider: true}`
resp: `data.fetch__SlideMailbox.threads_by_folder` (same edges/page_info shape). Confirmed with count 10.

### Thread object (inbox and detail)
- `id` (== `thread_fbid`): the thread id for **messages, send, mark seen**. Use this as insta's thread id.
- `thread_key`: a second id, and **the id in web links**: `instagram.com/direct/t/<thread_key>`
  (checked 2026-11-07: a link the user opened matched the `thread_key` of the inbox thread whose `id`
  insta used). insta caches it as the chat's `web_id`.
- `thread_id`: a third (legacy) id; unused.
- `is_group: bool`; `thread_subtype` e.g. `IG_ONLY_ONE_TO_ONE`, `IG_BUSINESS_ACCOUNT_ONE_TO_ONE`, `IGD_GROUP`.
- `folder` (`PRIMARY`…), `system_folder` (`INBOX`).
- `last_activity_timestamp_ms: string(ms)`, `is_muted: bool`, `marked_as_unread: bool`, `is_pin`.
- `thread_title`
- `users[]` (without the viewer): `{id (== pk, IG id), interop_messaging_user_fbid, username, full_name, is_verified, friendship_status}`. Empty in the self-chat (see "Self-chat" below).
- `viewer {id (IG id == ds_user_id), interop_messaging_user_fbid}`
- `slide_read_receipts[] {participant_fbid, watermark_timestamp_ms}`: one per participant, keyed by
  **interop fbid**. Unread for me = newest incoming `timestamp_ms` > my watermark, or `marked_as_unread`.
- `slide_messages.edges[].node`: the newest 5 messages in the inbox (preview nodes are lighter: `sender_fbid,
  timestamp_ms, id, content_type, text_body, igd_snippet, content.__typename`).

### Messages (first page and older pages)
name `IGDMessageListOffMsysQuery`, doc_id `28947835764870439`
vars: `{after: <null for the newest page | end_cursor>, before: null, first: 20, last: null,
  newer_than_message_id: null, older_than_message_id: null, id: <thread id>,
  __relay_internal__pv__IGDInitialMessagePageCountrelayprovider: 20}`
resp: `data.fetch__SlideThread.as_ig_direct_thread {id, slide_messages {edges[{node, cursor}], page_info {end_cursor, has_next_page, has_previous_page, start_cursor}}}`
- Newest first. `after = end_cursor` gives the next older page. Confirmed `after: null` returns the
  newest 20, so reading never needs `thread_key`.

### Message node
- `id` == `message_id`: `"mid.$…"` (34 chars)
- `sender_fbid`: compare with `viewer.interop_messaging_user_fbid` (from the inbox) → from_me. Not the IG id.
- `sender {name, id, igid, user_dict {username, full_name, …}}` (present in detail/message-list nodes). `sender.igid` == the user's Instagram id (`users[].id` / `viewer.id`): checked on 941 of 977 captured messages, the rest from group members.
- `timestamp_ms: string(ms)`, `text_body`, `content_type`, `content.__typename`
- `reactions[] {reaction, sender_fbid, …}`, `replied_to_message_id`, `igd_is_forwarded`, `is_ai_generated`

Content kinds seen (content_type | content.__typename):
| kind | where the useful bits are |
|---|---|
| `TEXT` \| `SlideMessageText` | `text_body` |
| `TEXT`/`REACTION_LOG_XMAT` \| `SlideMessageAdminText` | system line ("reacted …"): `content.text_fragments[].plaintext`; render as a system marker or skip |
| `MESSAGE_INLINE_SHARE` \| `SlideMessageXMAContent` + `xma.__typename` `SlideMessagePortraitXMA` | reel share: `xma.target_url` (path `/reel/…`), `xma.header_title_text` (author) |
| same + `SlideMessageStandardXMA` | post share: `xma.target_url` (path `/p/…`), `xma.title_text`, `xma.caption_body_text` |
| `MONTAGE_SHARE_XMA` \| `SlideMessageXMAContent` (Portrait / `SlideMessageExpiredPlaceholderXMA`) | story share / story reply; `text_body` holds the reply text; expired → placeholder |
| `…` + `SlideMessagePlaceholderXMA` | unavailable share: `xma.title_text` |
| `AUDIOS` \| `SlideMessageAudiosContent` | voice note: `content.audio_attachments[0] {attachment_cdn_url, playable_duration_ms}` |
| `IMAGES` \| `SlideMessageImageContent` | `content.attachments[] {attachment_cdn_url, preview_cdn_url}` |
| `RAVEN_IMAGE` \| `SlideMessageRavenImageContent` | view-once photo; `attachment` is null |
| `INSTAGRAM_MESSAGING_ANIMATED_IMAGE` \| `SlideMessageAnimatedMediaContent` | GIF/sticker: `animated_media[0] {is_sticker, attachment_mp4_url}` |
Anything else → `Other(content_type)`.

### Send text
name `IGDirectTextSendMutation`, doc_id `28737274835943013`
vars:
```json
{"ig_thread_igid": "<thread id>", "offline_threading_id": "<otid>", "recipient_igids": null,
 "replied_to_client_context": null, "replied_to_item_id": null, "reply_to_message_id": null,
 "sampled": null, "text": {"sensitive_string_value": "<text>"}, "mentions": [], "mentioned_user_ids": [],
 "commands": null, "forwarded_from_thread_id": null, "is_forwarded_from_own_message": null,
 "send_attribution": "igd_web_chat_tab:in_thread"}
```
- `offline_threading_id` = `(now_ms << 22) | random 22 bits`, as a decimal string (checked: the captured
  otid >> 22 was the send time in ms). It's the client's dedupe key; reuse it on a retry of the same message.
resp: `data.xig_direct_text_send_with_slide_messaging_response {message_id, id, timestamp_ms}`
Verified end to end from insta on 2026-11-07: the sent message came back in `IGDMessageListOffMsysQuery` with the returned `message_id`, marked from me.

### Mark seen
name `useIGDMarkThreadAsReadMutation`, doc_id `27399783383056109`
vars: `{"metadata": {"ig_thread_igid": "<thread id>"}, "data": {"item_id": "", "message_id": "<mid.$… of the newest message to mark>"}}`
resp: `data.xig_direct_item_seen_mutation_with_slide_messaging_response {participant_eimu_id, watermark_timestamp_ms}`
The web app also fires `useIGDMarkThreadAsReadValidationMutation` (doc `35211594988486314`,
`data {message_id, message_timestamp_ms}` → `{xig_direct_mark_read_id_validation: bool}`) at the same
moment; it's a client-side check, insta skips it. Opening a chat marks seen and so does sending: the
app fired a mark-seen right before the send mutation.

### Voice note download
`GET <attachment_cdn_url>` on `*.fbsbx.com`: a signed URL (has an `oe=` expiry), works **without cookies**
→ `video/mp4` (AAC audio, ~300 KB for a short note). Whisper accepts mp4. The URL expires, so fetch the
message fresh before downloading.

### One thread by id or link id
name `IGDThreadDetailQuery`, doc_id `28655271404173792`
vars: `{min_uq_seq_id: null, thread_fbid: <thread_key OR id>,
  __relay_internal__pv__IGDEnableOffMsysChatThemesQErelayprovider: false,
  __relay_internal__pv__IGDInitialMessagePageCountrelayprovider: 1}`
resp: `data.get_slide_thread_nullable.as_ig_direct_thread`: the thread object (`id`, `thread_key`, `thread_id`,
`is_group`, `users[] {id, pk, username, full_name, …}`, `viewer {id, username, interop_messaging_user_fbid}`,
`slide_messages` (1 message), `slide_read_receipts`, `last_activity_timestamp_ms`, `marked_as_unread`; no `is_muted`).
- Replayed 2026-11-07: `thread_fbid` accepts **either** the `thread_key` or the `id`; both return the same thread.
  An unknown id returns `get_slide_thread_nullable: null` (no error).
- It's a query: the web client fires it for each of the 15 inbox threads when the inbox loads (prefetch),
  so it doesn't mark seen.

### DM search (people)
The search box in /direct fires, as the user types:
`GET /api/v1/direct_v2/ranked_recipients/?mode=universal&query=<q>&show_threads=true&__a=1&fb_dtsg_ag=<async token>&…`
(the web client adds many `__*` tracking params; not needed). Also `search_secondary` (message content search)
and the GraphQL `IGDInboxSearchNullStateQuery` (suggestions before typing); insta uses neither.
- Headers: `X-IG-App-ID`, `Sec-Fetch-Site: same-origin`, `X-CSRFToken`, cookies.
- Bisected 2026-11-07 from a plain client: without `__a=1` → HTML. With `__a=1` but no `fb_dtsg_ag` →
  `{"error": 1357004, "errorSummary": …, "errorDescription": "close and reopen the browser window"}`.
- `fb_dtsg_ag` = `async_get_token` from the inbox HTML: `"DTSGInitialData",[],{"token":"<fb_dtsg>","async_get_token":"<token>"}`.
- resp (prefixed `for (;;);`): `{__ar, rid, payload: {ranked_recipients: [{user: {pk (number), pk_id, id, username,
  full_name, is_private, is_verified, interop_messaging_user_fbid, friendship_status {following, followed_by, …}}}],
  section_order, rank_token, …}, lid}`.
- With `show_threads=true` it still returned only `user` entries (checked with the username of an existing chat):
  **no thread ids**. Going from a user to their chat means finding a thread whose `users[].id` is that `pk`.
  The web client opens a chat from a result by navigating to it, which marks it seen, so that path wasn't
  captured and insta doesn't use it.

### Profile
Two steps, as the profile page itself does:
1. `GET https://www.instagram.com/<username>/` (navigation headers, like the inbox HTML). The page embeds
   `"profile_id":"<user id>"`. A username with no account still answers 200 but without `profile_id`.
2. name `PolarisProfilePageContentQuery`, doc_id `40158838120366999`
   vars (all required; with `id` only → `missing_required_variable_value`; a bad id → `field_exception`):
   `{enable_integrity_filters: true, id: <user id>,
     __relay_internal__pv__PolarisCannesGuardianExperienceEnabledrelayprovider: true,
     __relay_internal__pv__PolarisCASB976ProfileEnabledrelayprovider: false,
     __relay_internal__pv__PolarisProfileInformTreatmentBannerEnabledrelayprovider: false,
     __relay_internal__pv__PolarisWebSchoolsEnabledrelayprovider: false,
     __relay_internal__pv__PolarisProfileRingsGradientEnabledrelayprovider: true,
     __relay_internal__pv__PolarisRepostsConsumptionEnabledrelayprovider: true,
     __relay_internal__pv__PolarisShortDramaEnabledrelayprovider: true}`
   resp: `data.user {pk, id, username, full_name, biography, external_url, category, follower_count,
   following_count, media_count, is_private, is_verified, is_business, friendship_status {following, followed_by, …},
   bio_links[], profile_pic_url, …}`, `data.viewer`. Replayed from a plain client 2026-11-07.

## Posts and the self-chat (captured 2026-12-11)

Captured from instagram.com in a logged-in browser (a post page, the public `@instagram` profile
and its grid pagination, the inbox) and replayed from Playwright's APIRequestContext with the same
minimal GraphQL call as above (`fb_dtsg`, `X-IG-App-ID`, `Sec-Fetch-Site`, `Accept-Language`,
cookies). All ids below are fake.

### doc_id drift
On 2026-12-11 the web client used newer `doc_id`s for operations insta already calls:
`PolarisDirectInboxQuery` `30045970898424867`, `IGDThreadDetailQuery` `29293392310330710`,
`PolarisProfilePageContentQuery` `29442174885450179`. The ones in code (above) still answered with
data the same day, so nothing changed in insta; if they start failing, these are the replacements
(and their flag variables may have grown: the new thread-detail call also sends
`IGDStoryReplyGroupingEnabled`, `IGDHideSeenWhenReadReceiptsOffGK` and `IGDSafetyNoticesWebEnabled`
provider flags; the new profile call adds `PolarisLegalReportEnabled`).

### Self-chat (the thread with yourself)
- It's an ordinary inbox thread: `is_group: false`, `thread_subtype: "IG_ONLY_ONE_TO_ONE"`,
  `folder: "PRIMARY"`, **`users: []` and `usersWithoutViewer: []`**; `viewer.id` is the viewer.
  Every message's `sender_fbid` == `viewer.interop_messaging_user_fbid`.
- So the signal is: not a group **and** `users[]` empty. (Checked on one account's self-thread.)
- `IGDMessageListOffMsysQuery` with its `id` reads it like any thread (replayed: 20 messages).
- Shares in it are the usual XMA cards. Beyond the fields in the table above, the XMA object also
  carries `target_id` (the post's numeric media id, 19 digits, == the post's `pk`) and
  `preview_image {url, fallback_url, width, height}` (a `*.cdninstagram.com` thumbnail). There's no
  video URL on the card, so audio needs the post query below. Reel `target_url`s look like
  `/reel/P001/?id=…&is_sponsored=…&is_ineligible_for_clips_chaining=…`.

### Post by code
name `PolarisPostRootQuery`, doc_id `29449182124741650`
The post page (`/p/<code>/`) doesn't fire it: the server preloads its result into the HTML
(`"queryID":"…","variables":{…},"queryName":"PolarisPostRootQuery"`). Replayed as a normal GraphQL
POST with those variables, it returns the same data. A `/reel/<code>/` link redirects to the Reels tab
(a different feed); the same code works with this query, so reels and posts share it.
vars (all required; `{shortcode}` alone → `missing_required_variable_value`):
`{include_longform_landscape_cover: false, shortcode: <code>,
  __relay_internal__pv__PolarisLegalReportEnabledrelayprovider: false,
  __relay_internal__pv__PolarisAdDebugToolEnabledrelayprovider: false,
  __relay_internal__pv__PolarisShortDramaEnabledrelayprovider: true,
  __relay_internal__pv__PolarisProductTagIndicatorEnabledrelayprovider: false,
  __relay_internal__pv__PolarisLinksInMediaEnabledrelayprovider: false,
  __relay_internal__pv__PolarisThreadsStyleCommentsEnabledrelayprovider: false,
  __relay_internal__pv__PolarisMultiCaptionCarouselEnabledrelayprovider: true}`
resp: `data.xdt_api__v1__media__shortcode__web_info.items[0]` → Media (below).
- Unknown code → `errors[]` with `field_exception` (same as an unknown profile id). A private
  account's post was not captured: check the profile (`is_private` + `friendship_status.following`)
  first rather than relying on this error.

### Media object (post query and profile grid)
- `pk` (string, 19 digits), `id` (`<pk>_<owner id>`), `code` (the post code in links), `taken_at`
  (unix seconds), `media_type` (1 photo, 2 video, 8 carousel), `product_type` (`feed`, `clips`
  (reel), `carousel_container`, `longform`).
- `caption {text, pk, created_at, has_translation}` or `null`; `user {pk, id, username, full_name,
  is_private, is_verified}`; `owner_id` (grid only); `like_count`, `comment_count` (numbers),
  `view_count` (null on the reel checked); `has_audio` (top level, videos).
- `image_versions2.candidates[] {url, width, height}`: largest first (12 sizes on the one checked),
  on `*.cdninstagram.com`. Videos have one too (the cover).
- `video_versions[] {type (101/102/103), url, width, height}` for videos, `null` for photos. On the reel
  checked all three URLs served the **same** progressive mp4 (a video track + AAC `mp4a` audio), 10.7 MB for 61 s.
- `video_dash_manifest`: an MPD XML string. One `AdaptationSet contentType="video"` (several
  `video/mp4` representations) and one `contentType="audio"` with a `Representation`
  `mimeType="audio/mp4" codecs="mp4a.40.5"` whose `<BaseURL>` (XML-escaped `&amp;`) is an
  **audio-only** mp4 on `*.cdninstagram.com`: 385 KB for the same 61 s (~50 kbps, so Whisper's 25 MB
  fits about an hour). `MPD@mediaPresentationDuration="PT60.672291S"` is the only duration on the
  object (there's no `video_duration` field).
- `carousel_media_count`, `carousel_media[]` for `media_type` 8: each child has `id, pk, media_type,
  image_versions2, video_versions, video_dash_manifest, original_width, original_height,
  accessibility_caption, carousel_parent_id` (no `has_audio`). Video children have their own
  manifest. The parent has `video_versions` and `video_dash_manifest` null.
- `timeline_pinned_user_ids[]` (grid): non-empty (contains the owner's id) on pinned posts, `[]`
  otherwise. Pinned posts come first in the grid, out of date order (checked on three public
  profiles with 1–3 pins).

### CDN downloads (post media)
- Video, audio-only and image URLs are signed (`oe=` expiry) and download with **no cookies**:
  `video/mp4` (the audio-only track is also served as `video/mp4`, `ftyp` brand `mp41`, no video
  track) and `image/jpeg` (`ffd8ffe0`). Fetch the post fresh before downloading.

### Profile posts (first page)
name `PolarisProfilePostsQuery`, doc_id `30256722173933552`
Takes the **username**, so no profile-id lookup is needed.
vars: `{data: {count: 12, include_reel_media_seen_timestamp: true, include_relationship_info: true,
  latest_besties_reel_media: true, latest_reel_media: true}, username: <username>,
  __relay_internal__pv__PolarisProductTagIndicatorEnabledrelayprovider: false,
  __relay_internal__pv__PolarisLinksInMediaEnabledrelayprovider: false,
  __relay_internal__pv__PolarisMultiCaptionCarouselEnabledrelayprovider: true,
  __relay_internal__pv__PolarisShortDramaEnabledrelayprovider: true,
  __relay_internal__pv__PolarisSEOIsCrawlerrelayprovider: false,
  __relay_internal__pv__PolarisThreadsStyleCommentsEnabledrelayprovider: false,
  __relay_internal__pv__PolarisReelsRecoDebugOverlayEnabledrelayprovider: false}`
resp: `data.xdt_api__v1__feed__user_timeline_graphql_connection {edges[{node: Media}], page_info
  {end_cursor, has_next_page, has_previous_page, start_cursor}}` (+ `data.xdt_viewer`). 12 per page,
  each node a full Media object (media URLs and manifests included).
- Unknown username → `errors[]` with `field_exception`.

### Profile posts (next pages)
name `PolarisProfilePostsTabContentQuery_connection`, doc_id `29992045333816371`
vars: the first page's, plus `{after: <end_cursor>, before: null, first: 12, last: null,
  include_multi_captions: true, pass_links_in_media_enabled: false,
  pass_product_tag_indicator_enabled: false}`.
resp: same connection shape. Replayed: the second page shared no codes with the first; scrolling in
the browser fired it 6 times in a row with the previous `end_cursor`.

## Errors (not yet observed; best guesses to confirm)
- Logged out / dead session: the inbox HTML has no DTSG token (and the `<html>` class has `not-logged-in`)
  → NeedsLogin.
- Checkpoint / challenge: a redirect to `/challenge/` or `/accounts/suspended/`, or JSON with
  `checkpoint_required` / `challenge_required` / `"message":"feedback_required"` → Challenge (halt).
- 429 or `"Please wait a few minutes"` → RateLimited.
- GraphQL `errors[]` → Http(message). HTML where JSON was expected (with a valid session) → Decode("unexpected html").

## Viewer
- `Me.user_id` = `ds_user_id`. The viewer's interop fbid comes from any inbox thread's
  `viewer.interop_messaging_user_fbid`; cache it.
- The username isn't in the inbox HTML or the message-list response (`viewer.username` only appears
  in `IGDThreadDetailQuery`). Keep it optional.
