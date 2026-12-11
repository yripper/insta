# domain

Last verified: 2026-11-07

## Purpose
What each MCP tool does, independent of MCP: resolving chats, the pending rule, rendering, labels, and the glue to the send queue, voice and whisper. Voice and the send queue have their own docs ([voice.md](voice.md), [send_queue.md](send_queue.md)).

## Structure
- `src/domain/actions.rs`: `Actions`, one method per tool, plus the report structs.
- `src/domain/directory.rs`: pure `resolve`, `link_id`, `direct_id`, `profile_username`, `to_cached`, `display_name`, and `Directory` (inbox refresh, deep scan, lookups by id, people search).
- `src/domain/pending.rs`: the pure pending rule.
- `src/domain/render.rs`: `RenderedMessage`, `Sender`, markers.
- `src/domain/clock.rs`: `Timer` / `GapRng` traits, `SystemTimer`, `ThreadRng`, and test fakes `FakeTimer` (virtual clock; sleeping moves time) and `SeqGaps`.
- `src/domain/errors.rs`: `Error` (Ig, Whisper, Ambiguous, NotFound, NoChat (no chat, but matching accounts), Invalid, Store), `kind()` (log-safe, `src/domain/errors.rs:31`), `is_fatal()` (`:48`).

## Public surface (`Actions`)
`list_chats` (`src/domain/actions.rs:259`), `search_people` (`:296`), `get_profile` (`:313`), `pending` (`:326`), `read_history` (`:379`), `mark_read` (`:400`), `send` (`:410`), `send_status` (`:415`), `set_label` (`:419`), `clear_label` (`:446`), `set_watch` (`:452`), `set_category` (`:458`), `get_voice` (`:467`), `get_my_messages` (`:487`), `save_profile` (`:507`), `save_chat_notes` (`:516`), `list_stale_profiles` (`:523`), `transcribe_voice` (`:529`).

## Key methods
- `resolve` (`src/domain/directory.rs:54`): an instagram.com/direct/t/… link (`link_id`, `:35`) matches only by id; otherwise exact thread id or `web_id` → One; then exact username (or full name, unless the query starts with `@`) → else substring. Several matches is `Many` (the error lists `@user (Name) (id)`): never a guess. Only 1:1 threads are cached (`to_cached`, `:91`), so groups can't be resolved.
- `Directory::refresh` (`src/domain/directory.rs:159`): up to `INBOX_PAGES = 3` pages of `INBOX_PAGE = 20` (`:18`), keeps 1:1 threads, upserts the cache and records the listing time (`set_inbox_listed`).
- `Directory::resolve` (`src/domain/directory.rs:233`): the cache, refreshed when the inbox listing is older than 10 min and once more on a miss if older than 60 s. Still nothing: an id or link (`direct_id`, `:43`) → `lookup_id` (`:179`, one `thread_info` call, cached, groups refused); a name → `deep_scan` (`:165`, up to `DEEP_PAGES = 12` pages ≈ 235 chats, reused for 5 min).
- `Directory::resolve_one` (`src/domain/directory.rs:253`): if a name still matches nothing, Instagram's people search (`search_people`, `:194`; non-fatal failures → no suggestions) maps people to cached chats by `peer_id` (a renamed peer), else `NoChat` lists up to 5 matching accounts.
- `profile_username` (`src/domain/directory.rs:108`): `@ana`, `ana` or an instagram.com/ana link → lowercase, validated; chat/post/story links are refused.
- Pending rule (`src/domain/pending.rs`): `is_pending` (`:32`) = 1:1 with a peer, newest item not from me, not muted, no active label. `is_muted` (`:16`): a local watch level wins; otherwise muted in the Instagram app counts as muted. `label_active` (`:25`): done/waiting stay while `last_activity_ts <= set_at_ts` (or I wrote last); snoozed stays while `snooze_until > now`. `select_pending` (`:42`) sorts newest first.
- `Actions::list_chats` (`src/domain/actions.rs:259`): filters the recent chats by query (`thread_matches`, `:174`: id, web id/link, or part of the name) and `category`. A query with no recent match goes to `older_chats`: a link/id via `lookup_id`, a name via the deep scan, then people search matched by peer id. A category alone only filters the recent chats (no deep scan). Each summary carries `link` when the web id is known.
- `Actions::pending` (`src/domain/actions.rs:326`): one inbox refresh, deletes labels that ended (in every category), keeps only `category` when given, and fetches messages (10, their run since my last message) only for the first `PENDING_DETAIL = 5` chats (`:25`): each is a paced call. The rest come back with `not_fetched`. Per-chat failures are reported in `error`; a fatal error aborts (`soft`, `:562`).
- `set_label`: `set_at_ts` = the newest message's ts (one `thread(limit 1)` call). Validates note ≤ 500 chars, snoozed needs a future `snooze_until`, other labels refuse one.
- Render (`src/domain/render.rs`): `from` is `"me"` or `{id, username, name}` (`Sender`, `:12`). `marker` (`:64`): `[reel] <link>`, `[post]`, `[story]`, `[gif]`, `[voice m:ss] — call transcribe_voice`, `[image]`, `[video]`, `[like]`, `[<other>]`; `[link] url` only when the text lacks the url. Each message carries `ts` (µs) and `at` (RFC 3339 UTC).
- `search_people` / `get_profile` (`src/domain/actions.rs:296`, `:313`): add `chat_id` when a cached chat's `peer_id` is the person's id. A missing account is `Invalid` ("Instagram has no account @x").
- `transcribe_voice` (`src/domain/actions.rs:529`): `check_ready` first (no download without a key), finds the item in up to 3 pages of 50, requires `Voice` + `media_url`, `fetch_media` capped at 25 MiB, then Whisper.

## Dependencies
ig (trait only), store, whisper (trait only), chrono, serde.

## Gotchas & invariants
- Nothing here marks seen except `mark_read` (and the send queue). `lookup_id`, the deep scan and the people search are reads.
- A name miss can cost ~15 paced calls (deep scan + search, ~30 s). The deep scan result is kept in memory for 5 min so a string of lookups pays once.
- The cache's freshness is the inbox listing time in `kv`, not the newest row: a chat cached by link must not make the inbox look fresh.
- Every thread page read goes through `observe_own` so voice staleness counts stay current.
- `Actions` uses the injected `Timer` for "now", so tests are deterministic.

## Testing
`cargo test domain`: resolve rules (id, web id, links, @, exact vs partial, Many, None), link and profile parsing, lookup by link (cached afterwards, groups refused), deep scan bounds and reuse, people-search fallback and its failure modes, category filters, refresh paging and cache TTLs, pending rule incl. label clearing and snooze, render markers, the action flows against `FakeInstagram` + `FakeWhisper`.
