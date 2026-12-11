# domain

Last verified: 2026-12-11

## Purpose
What each MCP tool does, independent of MCP: resolving chats (the self-chat included), the pending rule, rendering, labels, profile grids and posts, and the glue to the send queue, voice, whisper and post media. Voice, the send queue and post media have their own docs ([voice.md](voice.md), [send_queue.md](send_queue.md), [media.md](media.md)).

## Structure
- `src/domain/actions.rs`: `Actions`, one method per tool, plus the report structs (`PostList`/`PostSummary`, `PostReport`/`PostItemReport` for posts) and the private grid cursor `GridCursor` (`src/domain/actions.rs:277`).
- `src/domain/directory.rs`: pure `resolve`, `link_id`, `direct_id`, `is_self_query`, `is_one_on_one`, `profile_username`, `to_cached`, `display_name`, and `Directory` (inbox refresh, deep scan, lookups by id, people search).
- `src/domain/pending.rs`: the pure pending rule.
- `src/domain/render.rs`: `RenderedMessage`, `Sender`, markers.
- `src/domain/clock.rs`: `Timer` / `GapRng` traits, `SystemTimer`, `ThreadRng`, and test fakes `FakeTimer` (virtual clock; sleeping moves time) and `SeqGaps`.
- `src/domain/media.rs`, `src/domain/post_ref.rs`: post images on disk and post link parsing, see [media.md](media.md).
- `src/domain/errors.rs`: `Error` (Ig, Whisper, Ambiguous, NotFound, NoChat (no chat, but matching accounts), Invalid, Store), `kind()` (log-safe, `src/domain/errors.rs:31`), `is_fatal()` (`:48`).

## Public surface (`Actions`)
`Actions::new` (`src/domain/actions.rs:336`, takes the media root, `Paths::media`), `list_chats` (`:416`), `search_people` (`:453`), `get_profile` (`:470`), `pending` (`:483`), `read_history` (`:536`), `mark_read` (`:557`), `send` (`:567`), `send_status` (`:572`), `set_label` (`:576`), `clear_label` (`:603`), `set_watch` (`:609`), `set_category` (`:615`), `get_voice` (`:624`), `get_my_messages` (`:644`), `save_profile` (`:664`), `save_chat_notes` (`:673`), `list_stale_profiles` (`:680`), `transcribe_voice` (`:686`), `list_posts` (`:705`), `get_post` (`:750`). Constants: `POSTS_PAGE = 12` (`:37`), `IMAGE_CAP = 20 MiB` (`:41`).

## Key methods
- `resolve` (`src/domain/directory.rs:66`): an instagram.com/direct/t/… link (`link_id`, `:37`) matches only by id; otherwise exact thread id or `web_id` → One; `me` (any case, `is_self_query`, `:51`) → the self-chat or None, never a name match; then exact username (or full name, unless the query starts with `@`) → else substring. Several matches is `Many` (the error lists `@user (Name) (id)`): never a guess. Only 1:1 threads and the self-chat are cached (`to_cached`, `:109`; `is_one_on_one`, `:56`), so groups can't be resolved.
- Self-chat (`Thread.is_self`): cached with `is_self = true` under the user's own id and username (`to_cached` takes `Me`), so `me`, `@<own username>`, its id and its link all resolve to it. `display_name` (`src/domain/directory.rs:157`) shows it as `me (@username)`, or `me` when whoami fell back to the numeric id.
- `Directory::refresh` (`src/domain/directory.rs:195`): up to `INBOX_PAGES = 3` pages of `INBOX_PAGE = 20` (`:18`), keeps 1:1 threads and the self-chat, upserts the cache and records the listing time (`set_inbox_listed`).
- `Directory::resolve` (`src/domain/directory.rs:278`): the cache, refreshed when the inbox listing is older than 10 min and once more on a miss if older than 60 s. Still nothing: an id or link (`direct_id`, `:45`) → `lookup_id` (`:216`, one `thread_info` call, cached; groups refused, the self-chat not); a name (or `me`) → `deep_scan` (`:201`, up to `DEEP_PAGES = 12` pages ≈ 235 chats, reused for 5 min).
- `Directory::resolve_one` (`src/domain/directory.rs:298`): if a name still matches nothing, Instagram's people search (`search_people`, `:239`; non-fatal failures → no suggestions) maps people to cached chats by `peer_id` (a renamed peer), else `NoChat` lists up to 5 matching accounts. `me` is never searched as a name: a missing self-chat is `NotFound`.
- `profile_username` (`src/domain/directory.rs:134`): `@ana`, `ana` or an instagram.com/ana link → lowercase, validated; chat/post/story links are refused.
- Pending rule (`src/domain/pending.rs`): `is_pending` (`:32`) = 1:1 with a peer, not the self-chat, newest item not from me, not muted, no active label. `is_muted` (`:16`): a local watch level wins; otherwise muted in the Instagram app counts as muted. `label_active` (`:25`): done/waiting stay while `last_activity_ts <= set_at_ts` (or I wrote last); snoozed stays while `snooze_until > now`. `select_pending` (`:42`) sorts newest first.
- `Actions::list_chats` (`src/domain/actions.rs:416`): filters the recent chats by query (`thread_matches`, `:237`: id, web id/link, `me` → the self-chat only, or part of the name) and `category`. The self-chat is listed with `self: true`, name `me (@username)` and the user's own username. A query with no recent match goes to `older_chats`: a link/id via `lookup_id`, a name via the deep scan, then people search matched by peer id. A category alone only filters the recent chats (no deep scan). Each summary carries `link` when the web id is known.
- `Actions::pending` (`src/domain/actions.rs:483`): one inbox refresh, deletes labels that ended (in every category), keeps only `category` when given, and fetches messages (10, their run since my last message) only for the first `PENDING_DETAIL = 5` chats (`:25`): each is a paced call. The rest come back with `not_fetched`. Per-chat failures are reported in `error`; a fatal error aborts (`soft`, `:808`).
- `set_label`: `set_at_ts` = the newest message's ts (one `thread(limit 1)` call). Validates note ≤ 500 chars, snoozed needs a future `snooze_until`, other labels refuse one.
- Render (`src/domain/render.rs`): `from` is `"me"` or `{id, username, name}` (`Sender`, `:12`). `marker` (`:64`): `[reel] <link>`, `[post]`, `[story]`, `[gif]`, `[voice m:ss] — call transcribe_voice`, `[image]`, `[video]`, `[like]`, `[<other>]`; `[link] url` only when the text lacks the url. Each message carries `ts` (µs) and `at` (RFC 3339 UTC).
- `search_people` / `get_profile` (`src/domain/actions.rs:453`, `:470`): add `chat_id` when a cached chat's `peer_id` is the person's id (the user's own profile maps to the self-chat). A missing account is `Invalid` ("Instagram has no account @x").
- Self-chat refusals: `get_voice`, `set_category`, `save_chat_notes` and `get_my_messages{chat}` go through `peer_chat` (`src/domain/actions.rs:362`), which refuses the self-chat (`not_self`, `:249`) with an `Invalid` that says it's the user's chat with themselves. Labels and watch levels still work on it (harmless).
- `list_posts` (`src/domain/actions.rs:705`): `profile_username`, then one `user_posts` call. `limit` is clamped to 1..=`POSTS_PAGE`. Positions are 1-based in app order (pinned first) and continue across pages: the cursor handed out is `offset:skip:<instagram cursor>` (`GridCursor`, `:277`), where `offset` is the last position shown and `skip` how much of that Instagram page was already shown, so a `limit` below 12 resumes mid-page by re-reading the same page. Captions are cut to 300 chars on a char boundary with `…` (`preview`, `:261`). `None` → `Invalid` "no account"; an empty first page → one `profile` call (`refuse_if_hidden`, `:738`): private and not followed → `Invalid` "private account you don't follow", else an empty list.
- `get_post` (`src/domain/actions.rs:750`): `parse_post_ref` first (a bad ref makes no call), then one `post` call; `None` → `Invalid` "not found (deleted, or from a private account you don't follow)". Items are 1-based with `is_video` and `duration_secs` (videos). With `download`, each item (`download_item`, `:779`) reuses `MediaStore::find`, else `fetch_media(image_url, IMAGE_CAP)` and `save_image`, and reports the absolute path. Video items download only their cover (`image_url`); `video_url` is never fetched. An over-cap image fails the call.
- `transcribe_voice` (`src/domain/actions.rs:686`): `check_ready` first (no download without a key), finds the item in up to 3 pages of 50, requires `Voice` + `media_url`, `fetch_media` capped at 25 MiB, then Whisper.

## Dependencies
ig (trait only), store, whisper (trait only), media (`MediaStore`, `parse_post_ref`), chrono, serde.

## Gotchas & invariants
- Nothing here marks seen except `mark_read` (and the send queue). `lookup_id`, the deep scan and the people search are reads.
- A name miss can cost ~15 paced calls (deep scan + search, ~30 s). The deep scan result is kept in memory for 5 min so a string of lookups pays once.
- The cache's freshness is the inbox listing time in `kv`, not the newest row: a chat cached by link must not make the inbox look fresh.
- Every thread page read goes through `observe_own` so voice staleness counts stay current.
- `Actions` uses the injected `Timer` for "now", so tests are deterministic.
- The self-chat is excluded from voice category samples and counts in the store (`is_self`), not here: see [store.md](store.md).
- Never log captions, post codes or media paths: folder names are post codes.

## Testing
`cargo test domain`: resolve rules (id, web id, links, @, exact vs partial, Many, None), the self-chat (cached under the user's name, `me` never name-matches, kept by refresh, opened by link while groups are still refused, a missing one isn't people-searched, listed with `self`, never pending, voice/category/notes refused, kept out of category samples), link and profile parsing, lookup by link (cached afterwards, groups refused), deep scan bounds and reuse, people-search fallback and its failure modes, category filters, refresh paging and cache TTLs, pending rule incl. label clearing and snooze, render markers, the action flows against `FakeInstagram` + `FakeWhisper`; `list_posts` (positions across pages and mid-page, pinned, limit cap, multibyte caption cut, unknown account, private-and-empty with the profile fetched only then, empty public profile, bad cursor) and `get_post` (link and code, bad refs with no call, not found, download into a temp media root and reuse, over-cap image, video covers only).
