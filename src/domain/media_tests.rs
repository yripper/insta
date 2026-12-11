use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::domain::clock::fake::FakeTimer;

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest";
const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;

fn code(c: &str) -> PostCode {
    PostCode::new(c).unwrap()
}

fn store() -> (tempfile::TempDir, MediaStore) {
    let dir = tempfile::tempdir().unwrap();
    let media = MediaStore::new(dir.path().join("media"));
    (dir, media)
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn set_mtime(p: &Path, ms: i64) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_millis(ms as u64)).unwrap();
}

fn write_aged(p: &Path, age_ms: i64) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, JPEG).unwrap();
    set_mtime(p, NOW - age_ms);
}

#[test]
fn image_ext_follows_magic_bytes() {
    assert_eq!(image_ext(JPEG), "jpg");
    assert_eq!(image_ext(PNG), "png");
    assert_eq!(image_ext(b"RIFF\x10\0\0\0WEBPVP8 "), "webp");
    assert_eq!(image_ext(b"\0\0\0\x18ftypheic\0\0\0\0"), "heic");
    assert_eq!(image_ext(b"\0\0\0\x18ftypmif1\0\0\0\0"), "heic");
    assert_eq!(image_ext(b"\0\0\0\x18ftypisom\0\0\0\0"), "bin");
    assert_eq!(image_ext(b"RIFF\x10\0\0\0WAVE"), "bin");
    assert_eq!(image_ext(b"GIF89a"), "bin");
    assert_eq!(image_ext(b""), "bin");
    assert_eq!(image_ext(&[0xFF, 0xD8]), "bin");
}

#[test]
fn save_writes_under_code_and_index_with_owner_only_modes() {
    let (dir, media) = store();
    let root = dir.path().join("media");
    assert!(!root.exists(), "the media folder is created lazily");

    let path = media.save_image(&code("P001"), 0, JPEG).unwrap();

    assert!(path.is_absolute());
    assert_eq!(path, root.join("P001").join("0.jpg"));
    assert_eq!(std::fs::read(&path).unwrap(), JPEG);
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&root.join("P001")), 0o700);
    assert_eq!(mode(&path), 0o600);
    let names: Vec<_> = std::fs::read_dir(root.join("P001")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["0.jpg"], "no temp file is left behind");
}

#[test]
fn save_tightens_an_existing_media_folder() {
    let (dir, media) = store();
    let root = dir.path().join("media");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    media.save_image(&code("P001"), 0, JPEG).unwrap();
    assert_eq!(mode(&root), 0o700);
}

#[test]
fn unknown_bytes_are_saved_as_bin() {
    let (_dir, media) = store();
    let path = media.save_image(&code("P001"), 3, b"????").unwrap();
    assert_eq!(path.file_name().unwrap(), "3.bin");
}

#[test]
fn find_reuses_an_existing_file_of_any_known_extension() {
    let (_dir, media) = store();
    assert_eq!(media.find(&code("P001"), 1).unwrap(), None);

    let saved = media.save_image(&code("P001"), 1, PNG).unwrap();

    assert_eq!(media.find(&code("P001"), 1).unwrap(), Some(saved));
    assert_eq!(media.find(&code("P001"), 0).unwrap(), None);
    assert_eq!(media.find(&code("P002"), 1).unwrap(), None);
}

#[test]
fn saving_again_overwrites_the_same_file() {
    let (_dir, media) = store();
    let first = media.save_image(&code("P001"), 0, JPEG).unwrap();
    let again = [JPEG, b"more"].concat();
    let second = media.save_image(&code("P001"), 0, &again).unwrap();
    assert_eq!(first, second);
    assert_eq!(std::fs::read(&second).unwrap(), again);
    assert_eq!(mode(&second), 0o600);
}

#[test]
fn find_ignores_symlinks() {
    let (dir, media) = store();
    let outside = dir.path().join("outside.jpg");
    std::fs::write(&outside, JPEG).unwrap();
    let post = dir.path().join("media").join("P001");
    std::fs::create_dir_all(&post).unwrap();
    symlink(&outside, post.join("0.jpg")).unwrap();

    assert_eq!(media.find(&code("P001"), 0).unwrap(), None);
}

#[test]
fn save_refuses_a_post_folder_that_is_a_symlink() {
    let (dir, media) = store();
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(dir.path().join("media")).unwrap();
    symlink(&elsewhere, dir.path().join("media").join("P001")).unwrap();

    assert!(media.save_image(&code("P001"), 0, JPEG).is_err());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert_eq!(media.find(&code("P001"), 0).unwrap(), None);
}

#[test]
fn prune_with_no_media_folder_does_nothing() {
    let (_dir, media) = store();
    let report = media.prune(&FakeTimer::at(NOW), MEDIA_RETENTION_DAYS).unwrap();
    assert_eq!(report, PruneReport::default());
}

#[test]
fn prune_keeps_fresh_files() {
    let (dir, media) = store();
    let fresh = dir.path().join("media/P001/0.jpg");
    write_aged(&fresh, DAY);
    let at_cutoff = dir.path().join("media/P001/1.jpg");
    write_aged(&at_cutoff, 30 * DAY);

    let report = media.prune(&FakeTimer::at(NOW), 30).unwrap();

    assert_eq!(report, PruneReport::default());
    assert!(fresh.exists() && at_cutoff.exists());
}

#[test]
fn prune_removes_old_files_and_then_empty_post_folders() {
    let (dir, media) = store();
    let root = dir.path().join("media");
    write_aged(&root.join("P001/0.jpg"), 31 * DAY);
    write_aged(&root.join("P001/1.png"), 400 * DAY);
    write_aged(&root.join("P002/0.jpg"), 31 * DAY);
    write_aged(&root.join("P002/1.jpg"), DAY);
    std::fs::create_dir_all(root.join("P003")).unwrap();

    let report = media.prune(&FakeTimer::at(NOW), 30).unwrap();

    assert_eq!(report, PruneReport { files: 3, dirs: 2 });
    assert!(!root.join("P001").exists());
    assert!(!root.join("P003").exists());
    assert!(!root.join("P002/0.jpg").exists());
    assert!(root.join("P002/1.jpg").exists());
    assert!(root.exists(), "the media folder itself stays");
}

#[test]
fn prune_takes_now_from_the_timer() {
    let (dir, media) = store();
    let file = dir.path().join("media/P001/0.jpg");
    write_aged(&file, DAY);
    let timer = FakeTimer::at(NOW);

    assert_eq!(media.prune(&timer, 30).unwrap().files, 0);
    timer.advance(30 * DAY);
    assert_eq!(media.prune(&timer, 30).unwrap().files, 1);
    assert!(!file.exists());
}

#[test]
fn prune_never_follows_or_removes_symlinks() {
    let (dir, media) = store();
    let root = dir.path().join("media");
    let outside_dir = dir.path().join("outside");
    let outside_file = outside_dir.join("0.jpg");
    write_aged(&outside_file, 400 * DAY);
    std::fs::create_dir_all(root.join("P001")).unwrap();
    symlink(&outside_file, root.join("P001/0.jpg")).unwrap();
    symlink(&outside_dir, root.join("P002")).unwrap();

    let report = media.prune(&FakeTimer::at(NOW), 30).unwrap();

    assert_eq!(report, PruneReport::default());
    assert!(outside_file.exists());
    assert!(std::fs::symlink_metadata(root.join("P001/0.jpg")).unwrap().file_type().is_symlink());
    assert!(std::fs::symlink_metadata(root.join("P002")).unwrap().file_type().is_symlink());
}

#[test]
fn prune_leaves_what_it_did_not_write() {
    let (dir, media) = store();
    let root = dir.path().join("media");
    let stray = root.join("notes.txt");
    write_aged(&stray, 400 * DAY);
    let odd_dir = root.join("not.a.code").join("0.jpg");
    write_aged(&odd_dir, 400 * DAY);
    let nested = root.join("P001/sub/0.jpg");
    write_aged(&nested, 400 * DAY);

    let report = media.prune(&FakeTimer::at(NOW), 30).unwrap();

    assert_eq!(report, PruneReport::default());
    assert!(stray.exists() && odd_dir.exists() && nested.exists());
}

#[test]
fn video_bytes_are_never_written() {
    let (dir, media) = store();
    for video in [&b"\0\0\0\x18ftypisom\0\0\0\0"[..], b"\0\0\0\x14ftypqt  \0\0\0\0", &[0x1A, 0x45, 0xDF, 0xA3, 0]] {
        let e = media.save_image(&code("P001"), 0, video).unwrap_err();
        assert_eq!(e.kind(), "invalid");
    }
    assert!(!dir.path().join("media").exists());
}
