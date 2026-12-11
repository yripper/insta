# ig

Last verified: 2026-12-11

## Purpose
The only code that talks HTTP to Instagram (and its CDN). Everything else uses the `InstagramApi` trait. Requests mirror what instagram.com/direct sends; the full captured reference (operations, variables, response shapes, how each was verified) is [`docs/endpoints.md`](../endpoints.md). Update that file first when Instagram changes something, then the code.

## Structure
- `src/ig/api.rs`: `InstagramApi` (`src/ig/api.rs:10`) and `IgResult`.
- `src/ig/types.rs`: domain types, `Credentials` (redacting `Debug`), `IgError`.
- `src/ig/http.rs`: `HttpInstagram`: session token, pacing, GraphQL POSTs, CDN download.
- `src/ig/wire.rs`: pure JSON → domain mapping (`serde_json::Value` navigation, so one odd message degrades instead of failing the page). Tests in `src/ig/wire_tests.rs`.
- `src/ig/fake.rs` (`#[cfg(test)]`): `FakeInstagram` with canned data and call recording.

## Public surface
```rust
async fn whoami(&self) -> IgResult<Me>;
async fn inbox(&self, cursor: Option<&str>, limit: usize) -> IgResult<InboxPage>;          // newest first, includes groups
async fn thread(&self, thread_id: &str, cursor: Option<&str>, limit: usize) -> IgResult<ThreadPage>; // newest first + older_cursor
async fn thread_info(&self, id: &str) -> IgResult<Option<Thread>>;   // by id or web link id (thread_key)
async fn search_users(&self, query: &str) -> IgResult<Vec<UserHit>>; // DM search: people, no thread ids
async fn profile(&self, username: &str) -> IgResult<Option<Profile>>; // None: no such account
async fn post(&self, code: &str) -> IgResult<Option<Post>>;          // None: no such post
async fn user_posts(&self, username: &str, cursor: Option<&str>) -> IgResult<Option<PostPage>>; // grid, pinned first; None: no such account
async fn send_text(&self, thread_id: &str, text: &str) -> IgResult<SentMessage>;
async fn mark_seen(&self, thread_id: &str, item_id: &str) -> IgResult<()>;
async fn fetch_media(&self, url: &str, max_bytes: usize) -> IgResult<Vec<u8>>;
```
`HttpInstagram::raw(what)` (`src/ig/http.rs:145`) returns the raw JSON behind `inbox` / `thread` / `whoami` for `insta probe`.

## Key methods
- GraphQL operations (name + `doc_id`) are constants at `src/ig/http.rs:43-53` (plain constants: nothing overrides them at runtime); the grid page size at `:56`; the DM search path and its stale-token error code at `:59-62`.
- `html_page` (`src/ig/http.rs:163`): a GET with browser navigation headers (inbox HTML, profile pages).
- `dtsg` (`src/ig/http.rs:182`): GETs `/direct/inbox/` once per process and extracts `fb_dtsg` (`wire::extract_dtsg`, `src/ig/wire.rs:95`) and the async token (`wire::extract_async_token`, `:83`). No `fb_dtsg` in the page → `NeedsLogin`.
- `rest_get` (`src/ig/http.rs:209`): REST GET with `__a=1` + `fb_dtsg_ag` (the async token), `X-IG-App-ID`, `Sec-Fetch-Site`, `X-CSRFToken`; strips `for (;;);` and returns `payload`. Error `1357004` (stale token) drops both tokens and retries once; it's read-only. No async token in the page → `Decode` without calling.
- `graphql_body` (`src/ig/http.rs:290`): POST `/api/graphql` with `fb_dtsg`, `doc_id`, `variables`, `fb_api_req_friendly_name` and the headers that are required: `X-IG-App-ID`, `Sec-Fetch-Site: same-origin` (without it Instagram answers HTML). An HTML answer to a read drops the cached token and retries once; sends never retry. Returns status + JSON; the two callers classify it:
  - `graphql` (`src/ig/http.rs:259`): any `wire::graphql_error` is an error, then a non-2xx status (`graphql_status`, `:393`).
  - `graphql_lookup` (`src/ig/http.rs:271`): for lookups by code/username. Challenge / NeedsLogin / RateLimited still win; then `wire::is_field_exception` (`src/ig/wire.rs:371`, checked with or without `data`) → `Ok(None)`; other errors as in `graphql`.
- `check_landing` (`src/ig/http.rs:374`): final URL `/challenge*` or `/accounts/suspended` → `Challenge`, `/accounts/login` → `NeedsLogin`, 429 → `RateLimited` (with `Retry-After`), 401/403 → `NeedsLogin`.
- `wire::graphql_error` (`src/ig/wire.rs:46`): `checkpoint`/`challenge`/`feedback_required` → `Challenge`, `login_required` → `NeedsLogin`, "please wait"/rate limit → `RateLimited`, other `errors[]` without data → `Http`.
- `viewer` (`src/ig/http.rs:355`): learns the viewer's interop fbid and the mailbox id from the first inbox page and caches them. Message senders are keyed by interop fbid, so `thread` needs it to tell "from me".
- `inbox` (`src/ig/http.rs:535`): first page via `PolarisDirectInboxQuery` (fixed 15 threads, needs a device id; one random UUID per process). Later pages via `IGDThreadListOffMsysPaginationQuery`, which needs the mailbox id, so insta's cursor is `"<mailbox_id>|<end_cursor>"` (`encode_inbox_cursor`, `:491`).
- `thread` (`src/ig/http.rs:568`): `IGDMessageListOffMsysQuery` with `after: null` for the newest page; `after: end_cursor` pages older.
- `thread_info` (`src/ig/http.rs:574`): `IGDThreadDetailQuery` with `thread_fbid` = the id or the `thread_key` (both work). Non-digit ids return `None` without a call. Parsed by `wire::parse_thread_detail` (`src/ig/wire.rs:293`), "from me" judged by the thread's own `viewer`.
- `search_users` (`src/ig/http.rs:583`): `ranked_recipients` (`mode=universal`, `show_threads=true`) via `rest_get`; `wire::parse_user_hits` (`src/ig/wire.rs:319`) keeps `user` entries (`pk` may be a number).
- `profile` (`src/ig/http.rs:589`): `valid_username` (`:474`) first (the name becomes a URL path), then `GET /<username>/` → `wire::extract_profile_id` (`src/ig/wire.rs:89`; none → `Ok(None)`, no query) → `PolarisProfilePageContentQuery` with `profile_vars` (`:412`, every flag required) → `wire::parse_profile` (`src/ig/wire.rs:341`).
- `post` (`src/ig/http.rs:624`): `PolarisPostRootQuery` with `post_vars` (`:427`: `shortcode`, `include_longform_landscape_cover` and 7 required flags) via `graphql_lookup` → `wire::parse_post_query` (`src/ig/wire.rs:379`, `items[0]`; no items → `None`). Reels use the same query and code. The code goes in the JSON variables only, and the domain validated it, so no check here.
- `user_posts` (`src/ig/http.rs:633`): `valid_username` first (no request for a bad name), then `user_posts_request` (`:443`): no cursor → `PolarisProfilePostsQuery` (takes the username, so no profile-id lookup); a cursor → `PolarisProfilePostsTabContentQuery_connection` with the same 9 variables plus `after`, `before`, `first: 12`, `last`, `include_multi_captions`, `pass_links_in_media_enabled`, `pass_product_tag_indicator_enabled`. Via `graphql_lookup` → `wire::parse_post_page` (`src/ig/wire.rs:394`); the next cursor is `end_cursor` when `has_next_page`.
- `wire::parse_post` (`src/ig/wire.rs:412`): Media object → `Post`. `media_type` 1/2/8 → Photo/Video/Carousel (other types, or no pk/code → `None`, and the grid skips that node). Author from `user {pk|id, username, full_name}`, `caption.text`, optional counts, `pinned` = non-empty `timeline_pinned_user_ids`. Items: one per `carousel_media` child, else one from the top level (`parse_media_item`, `:445`): `image_url` = the candidate with most pixels (`largest_image`, `:458`, order not trusted), `video_url` = first `video_versions` url, `audio_url` / `duration_ms` from the DASH manifest.
- DASH manifest helpers (string scanning, no XML crate): `mpd_audio_url` (`src/ig/wire.rs:507`) takes the `<BaseURL>` inside the `AdaptationSet contentType="audio"` and unescapes the five XML entities (`xml_unescape`, `:569`); `mpd_duration_ms` (`:523`) reads `MPD@mediaPresentationDuration` through `iso8601_duration_ms` (`:531`: `PnDTnHnMn.nS`, sub-ms truncated, years/months refused). `start_tag` / `xml_attr` (`:490`, `:473`) match whole element and attribute names only.
- `whoami` (`src/ig/http.rs:518`): inbox (validates the session) + one `IGDThreadDetailQuery` on the newest thread's `thread_key`, the only response carrying the viewer's username. Empty inbox → username falls back to the user id.
- `send_text` (`src/ig/http.rs:602`): `IGDirectTextSendMutation`; `offline_threading_id` = `(now_ms << 22) | random22` (`:501`).
- `mark_seen` (`src/ig/http.rs:615`): `useIGDMarkThreadAsReadMutation` with the `mid.$…` id of the newest message to mark.
- `fetch_media` (`src/ig/http.rs:644`): https only, hosts ending in `.fbsbx.com`, `.cdninstagram.com`, `.fbcdn.net`; **no cookies** (signed URLs don't need them); size cap enforced on `Content-Length` and while streaming; past it → `IgError::TooLarge { max_bytes }` (callers map it to their own limit, e.g. Whisper's 25 MB).
- `pace` (`src/ig/http.rs:133`): every request (CDN included) waits a random 1.5–3 s after the previous one.
- `wire::parse_message` (`src/ig/wire.rs:205`): content `__typename` → `MessageKind`. Reel/post/story shares are "XMA" cards (`apply_xma`, `:252`): `/reel/` → Reel, `/p/` → Post, `MONTAGE_*` → Story (story replies keep `text_body`), other target → Link, none → `Other("unavailable_share")`. Reaction logs → Like; other admin lines → `Other("system")`; voice → Voice with `media_url` + `duration_ms`.
- Unread (`wire::parse_thread`, `src/ig/wire.rs:143`): `marked_as_unread`, or the newest incoming preview is newer than my `slide_read_receipts` watermark.
- Self-chat (`wire::parse_thread`, `src/ig/wire.rs:149`): `is_self` = not a group and `users` present but empty (the viewer is never in `users`); `peer` is `None`.

## Dependencies
reqwest (rustls), rand, tokio, serde_json, thiserror. Dev: wiremock, url.

## Gotchas & invariants
- Three thread ids exist: `id` (== `thread_fbid`) is insta's thread id and what messages/send/mark take; `thread_key` is the id in instagram.com/direct/t/… links (`Thread.web_id`), and `IGDThreadDetailQuery` takes either; `thread_id` is unused.
- The DM search returns people, never thread ids. Going from a person to their chat is the domain's job (matching `peer.id` against inbox threads); the web client's own path opens the chat, which marks it seen.
- Profile bios are other people's text; they go to Claude only, never to logs or disk.
- `doc_id`s are tied to Instagram's web build. When calls start returning "returned a web page instead of JSON" with a valid session, or GraphQL errors about variables, re-capture (docs/endpoints.md) and update the constants.
- The error mappings for a dead session and for checkpoints haven't been observed live yet (docs/endpoints.md "Errors"); they're the documented best guesses.
- `Message.sender_id` is the Instagram user id from `sender.igid` (matches `Thread.peer.id`); `sender_fbid` is an interop id used only to tell "from me". Verified on 941/977 captured messages (the rest were group members).
- Every request sends `Accept-Language: es-CL,es;q=0.9,en;q=0.8`; without it Instagram chose a locale itself (system lines came back in Thai). Reel/post links drop their tracking query string.
- Never log URLs (signed CDN links), cookies or bodies: `http_err` uses `without_url()`, and the only log line is op name + status.
- Don't add cookies to `fetch_media`: the session must never leave instagram.com.
- Mutations (`send_text`) never retry automatically, so a message is never sent twice.
- Post media URLs (image, video, audio-only) are signed and expire (`oe=`): fetch the post fresh right before downloading, and never log them. They download without cookies through `fetch_media`.
- `audio_url` is an audio-only mp4 (served as `video/mp4`, ~50 kbps), far smaller than the video: it's what transcription should download. Manifests without an audio set give `None`.
- `field_exception` means "no such post / account" only on the lookup calls (`post`, `user_posts`); everywhere else it stays an error. A private account's post wasn't captured, so check the profile first rather than reading this error as "private".
- The grid comes pinned posts first, out of date order; `parse_post_page` keeps Instagram's order and doesn't re-sort.

## Testing
`cargo test ig`. Posts: `post_vars` (all 9 variables, doc_id, name), both grid ops (the first page's 9 variables, the cursor page's 16), `field_exception` → `None` for both, a challenge / other error keeps its meaning, invalid usernames → no request; wire fixtures for a photo, a reel with an audio set, a manifest without one, a mixed carousel, pinned/unpinned + skipped broken nodes, largest-image pick, ISO-8601 forms, XML unescaping, whole-name MPD matching, and `is_self` for a self-chat vs a 1:1 vs a group. Earlier calls: `thread_info` variables + no call for non-digit ids; the search's exact query params/headers, the stale-token retry, no call without an async token; profile id from the page, all 9 profile vars, no query for a missing account or an invalid username. `wire_tests.rs`: fixture JSON with fake ids for every content kind, unread/from-me logic, cursors, error classification. `http_tests.rs`: wiremock checks of the exact request (headers, form fields, variables), token caching, HTML retry, send-no-retry, challenge redirect, 429, checkpoint JSON, cursor round trip, media cap / host allowlist / no cookies. Pacing is off on the mock server (`without_pacing`); its timing is tested on a paused clock.
