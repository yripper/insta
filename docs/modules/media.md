# media

Last verified: 2026-12-11

## Purpose
Post addressing and downloaded post images. `parse_post_ref` turns a post link or bare code into a validated `PostCode`; `MediaStore` keeps post images under `<home>/media/<post code>/<item index>.<ext>` and prunes them after 30 days. Pure filesystem, no network. Video is never written to disk.

## Structure
- `src/domain/post_ref.rs`: `PostCode`, `parse_post_ref`.
- `src/domain/media.rs`: `MediaStore`, `PruneReport`, `image_ext`, `MEDIA_RETENTION_DAYS`.
- Tests: `src/domain/post_ref_tests.rs`, `src/domain/media_tests.rs`.

## Public surface
- `PostCode::new` (`src/domain/post_ref.rs:19`): `^[A-Za-z0-9_-]{1,64}$`, else `Error::Invalid`. The closed alphabet is what makes a code safe as a path component. `as_str` (`:30`), `link` (`:35`, `https://www.instagram.com/p/<code>/`), `Display`.
- `parse_post_ref` (`src/domain/post_ref.rs:49`): a bare code, or `[http[s]://][www.]instagram.com/{p,reel,reels,tv}/<code>[/]` with any query string or fragment. Scheme and host are case-insensitive; the code keeps its case. Anything else is `Error::Invalid` with a hint of what to pass.
- `MediaStore::new` (`src/domain/media.rs:41`): takes `Paths::media`; creates nothing.
- `MediaStore::save_image` (`src/domain/media.rs:47`): refuses video bytes, creates `media/` and `media/<code>/` 0700, writes `<index>.<ext>` 0600 via a temp file + rename, returns the absolute path. Saving the same item again replaces the file.
- `MediaStore::find` (`src/domain/media.rs:60`): the existing file for (code, index) with any extension `image_ext` can produce, so a second download reuses it. Symlinks are not matches.
- `MediaStore::prune` (`src/domain/media.rs:77`): deletes regular files with mtime older than `now - older_than_days` (now from the injected `Timer`), then post folders left empty. Returns `PruneReport { files, dirs }` (`:30`).
- `image_ext` (`src/domain/media.rs:103`): magic bytes → `jpg`, `png`, `webp`, `heic` (HEIF `ftyp` brands, `:27`), else `bin`.
- `MEDIA_RETENTION_DAYS = 30` (`src/domain/media.rs:19`).

## Dependencies
`errors` (`Error::Invalid`, `Error::Store`), `clock` (`Timer`), anyhow, std only (unix fs extensions). No new crates.

## Gotchas & invariants
- Only images. `save_image` refuses any non-HEIF `ftyp` (MP4/MOV) and EBML (WebM) bytes (`is_video`, `src/domain/media.rs:122`).
- Never follows symlinks: a symlink in place of `media/` or a post folder makes `save_image` fail with a store error; `find` ignores symlinked files; `prune` skips symlinked folders and files (and doesn't delete the links either).
- `prune` only looks at folders directly under `media/` whose name is a valid post code, and only at regular files directly inside them. Stray files in `media/`, nested folders and odd names are left alone. The cutoff is strict: a file exactly `older_than_days` old is kept.
- Callers: `Actions::get_post` with `download` (`download_item`, `src/domain/actions.rs:786`: `find`, else `fetch_media(image_url, IMAGE_CAP)` then `save_image`; `IMAGE_CAP` = 20 MiB, `:48`) and `parse_post_ref` in `get_post` (`:757`) and `transcribe_posts` (`post_outcome`, `:821`). `transcribe_posts` never touches `MediaStore`: post audio and video stay in memory. `prune` runs once on daemon start (`prune_media`, `src/cli/daemon.rs:36`, called right after the timer is built, before serving); a failure is a `warn` and the daemon starts anyway. It is blocking std fs.
- Error contexts never include the path or the post code, since error text can reach logs. Don't log saved paths at info level or above: the folder names are post codes.
- The `.<index>.part` temp file is `create_new`, so an existing path (symlink included) is cleared first and never written through.

## Testing
`cargo test domain::post_ref` and `cargo test domain::media`: code alphabet and length, bare codes, every link form (www, scheme, trailing slash, query, fragment, uppercase host, no scheme), refusal of other hosts (look-alike, userinfo, port, `m.`), stories, profiles, chat links, `..` and bad chars; magic bytes, save paths and 0700/0600 modes, lazy creation, overwrite, reuse via `find`, symlinked files and folders, video refusal, prune keeps fresh and at-cutoff files, removes old files and empty folders, follows the fake clock, leaves symlinks and foreign entries alone. Temp dirs only.
