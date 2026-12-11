//! Downloaded post images under `<home>/media/<post code>/<item index>.<ext>`.
//! Images only: video is never written to disk. Files older than the
//! retention window are pruned, and nothing outside the media folder (or
//! behind a symlink) is ever touched.

use std::fs::{self, DirBuilder, Metadata, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, anyhow};

use super::clock::Timer;
use super::errors::{Error, Result};
use super::post_ref::PostCode;

/// How long a downloaded image is kept.
pub const MEDIA_RETENTION_DAYS: u32 = 30;

const DAY_MS: i64 = 86_400_000;

/// Every extension `image_ext` can return, so `find` knows what to look for.
const EXTENSIONS: &[&str] = &["jpg", "png", "webp", "heic", "bin"];

/// ISO-BMFF brands of HEIF still images; any other `ftyp` brand is a video.
const HEIF_BRANDS: &[&[u8; 4]] = &[b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneReport {
    pub files: usize,
    pub dirs: usize,
}

pub struct MediaStore {
    root: PathBuf,
}

impl MediaStore {
    /// `root` is `Paths::media`. Nothing is created until the first save.
    pub fn new(root: PathBuf) -> MediaStore {
        MediaStore { root }
    }

    /// Writes one image of a post and returns its absolute path. Writing the
    /// same item again replaces the file.
    pub fn save_image(&self, code: &PostCode, index: u32, bytes: &[u8]) -> Result<PathBuf> {
        if is_video(bytes) {
            return Err(Error::Invalid("video is never saved to disk; only post images are".into()));
        }
        ensure_private_dir(&self.root, true)?;
        let dir = self.root.join(code.as_str());
        ensure_private_dir(&dir, false)?;
        let path = dir.join(format!("{index}.{}", image_ext(bytes)));
        write_private(&dir.join(format!(".{index}.part")), &path, bytes)?;
        Ok(std::path::absolute(&path).context("resolving a media path")?)
    }

    /// The image already saved for this item, so a second download reuses it.
    pub fn find(&self, code: &PostCode, index: u32) -> Result<Option<PathBuf>> {
        let dir = self.root.join(code.as_str());
        if !is_real_dir(&self.root)? || !is_real_dir(&dir)? {
            return Ok(None);
        }
        for ext in EXTENSIONS {
            let path = dir.join(format!("{index}.{ext}"));
            if lstat(&path)?.is_some_and(|m| m.is_file()) {
                return Ok(Some(std::path::absolute(&path).context("resolving a media path")?));
            }
        }
        Ok(None)
    }

    /// Deletes images whose mtime is more than `older_than_days` before the
    /// timer's now, then post folders left empty. Only real files directly
    /// inside folders named like a post code are considered.
    pub fn prune(&self, timer: &dyn Timer, older_than_days: u32) -> Result<PruneReport> {
        let cutoff = timer.now_ms().saturating_sub(i64::from(older_than_days).saturating_mul(DAY_MS));
        let mut report = PruneReport::default();
        if !is_real_dir(&self.root)? {
            return Ok(report);
        }
        for entry in fs::read_dir(&self.root).context("listing media")? {
            let entry = entry.context("listing media")?;
            // DirEntry::file_type doesn't follow symlinks, so a linked folder is skipped.
            let is_post_dir = entry.file_type().context("reading media")?.is_dir()
                && entry.file_name().to_str().is_some_and(|n| PostCode::new(n).is_ok());
            if !is_post_dir {
                continue;
            }
            let dir = entry.path();
            report.files += prune_post_dir(&dir, cutoff)?;
            if fs::read_dir(&dir).context("listing media")?.next().is_none() {
                fs::remove_dir(&dir).context("removing an empty media folder")?;
                report.dirs += 1;
            }
        }
        Ok(report)
    }
}

/// File extension from the image's magic bytes; `bin` when unknown.
pub fn image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if ftyp_brand(bytes).is_some_and(|b| HEIF_BRANDS.contains(&b)) {
        "heic"
    } else {
        "bin"
    }
}

fn ftyp_brand(bytes: &[u8]) -> Option<&[u8; 4]> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" { bytes[8..12].try_into().ok() } else { None }
}

/// MP4/MOV (any non-HEIF `ftyp`) or WebM/Matroska.
fn is_video(bytes: &[u8]) -> bool {
    ftyp_brand(bytes).is_some_and(|b| !HEIF_BRANDS.contains(&b)) || bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
}

fn prune_post_dir(dir: &Path, cutoff_ms: i64) -> Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(dir).context("listing media")? {
        let entry = entry.context("listing media")?;
        if !entry.file_type().context("reading media")?.is_file() {
            continue;
        }
        let meta = entry.metadata().context("reading media")?;
        if mtime_ms(&meta)? < cutoff_ms {
            // remove_file on a path swapped for a symlink meanwhile removes the link, never its target.
            fs::remove_file(entry.path()).context("removing old media")?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn mtime_ms(meta: &Metadata) -> Result<i64> {
    let modified = meta.modified().context("reading media mtime")?;
    // A pre-1970 mtime is as old as it gets.
    Ok(modified.duration_since(UNIX_EPOCH).map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)).unwrap_or(0))
}

/// Creates `dir` 0700 if missing and re-tightens it if present. A symlink in
/// its place is refused, so writes can't be redirected outside `media/`.
fn ensure_private_dir(dir: &Path, with_parents: bool) -> Result<()> {
    match lstat(dir)? {
        Some(m) if m.is_dir() => {}
        Some(_) => return Err(anyhow!("a media folder entry is not a directory").into()),
        None => DirBuilder::new().recursive(with_parents).mode(0o700).create(dir).context("creating media folder")?,
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).context("securing media folder")?;
    Ok(())
}

/// Writes to `tmp` then renames, so a crash never leaves a half image under
/// the final name. `create_new` refuses an existing path, symlinks included.
fn write_private(tmp: &Path, dest: &Path, bytes: &[u8]) -> Result<()> {
    match fs::remove_file(tmp) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(anyhow!(e).context("clearing a partial image").into()),
        _ => {}
    }
    let mut file =
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(tmp).context("creating a media file")?;
    // `mode` is filtered by the umask; set it explicitly.
    file.set_permissions(fs::Permissions::from_mode(0o600)).context("securing a media file")?;
    file.write_all(bytes).context("writing a media file")?;
    drop(file);
    fs::rename(tmp, dest).context("saving a media file")?;
    Ok(())
}

fn lstat(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow!(e).context("reading media").into()),
    }
}

fn is_real_dir(path: &Path) -> Result<bool> {
    Ok(lstat(path)?.is_some_and(|m| m.is_dir()))
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
