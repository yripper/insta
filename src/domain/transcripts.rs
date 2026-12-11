//! What `transcribe_posts` and `list_transcripts` return, built from stored
//! posts, plus the pure helpers behind them (search snippets, billed minutes).
//! Captions and transcripts are other people's words: never log them.

use serde::Serialize;

use super::actions::{post_date, post_link};
use crate::store::StoredPost;

/// Most posts one `transcribe_posts` call takes, to keep OpenAI costs bounded.
pub const TRANSCRIBE_BATCH: usize = 20;
/// Most entries one `list_transcripts` call returns.
pub const TRANSCRIPTS_MAX: usize = 100;
const SNIPPET_CHARS: usize = 200;
/// Characters kept before the match, so the snippet shows its context.
const SNIPPET_LEAD: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Author {
    pub username: String,
    pub full_name: String,
}

#[derive(Debug, Serialize)]
pub struct ItemTranscript {
    /// 1-based place of the video in the post (carousel order).
    pub index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    pub transcript: String,
}

/// One post's transcripts. Caption and transcripts are other people's text.
#[derive(Debug, Serialize)]
pub struct PostTranscript {
    /// The link or code as passed in.
    pub post: String,
    pub code: String,
    pub link: String,
    pub author: Author,
    pub date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Saved earlier: nothing was fetched or paid for this time.
    pub from_store: bool,
    /// The post has no video, so there is nothing to transcribe.
    pub no_audio: bool,
    pub items: Vec<ItemTranscript>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum PostOutcome {
    Done(PostTranscript),
    Failed { post: String, error: String },
}

#[derive(Debug, Serialize)]
pub struct TranscribeReport {
    /// In input order.
    pub results: Vec<PostOutcome>,
    /// Minutes of audio OpenAI transcribed in this call (1 decimal).
    pub billed_minutes: f64,
    /// Posts fetched and saved in this call (photo-only ones included).
    pub transcribed: usize,
    pub from_store: usize,
    pub failed: usize,
}

/// A saved post in a `list_transcripts` listing.
#[derive(Debug, Serialize)]
pub struct TranscriptSummary {
    pub code: String,
    pub link: String,
    pub author: Author,
    pub date: String,
    pub transcribed_at: String,
    pub no_audio: bool,
    /// About 200 characters around the first match, or the start of the text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TranscriptList {
    /// Newest transcribed first.
    pub transcripts: Vec<TranscriptSummary>,
}

fn author(s: &StoredPost) -> Author {
    Author { username: s.author_username.clone(), full_name: s.author_name.clone() }
}

pub fn post_transcript(post: &str, s: StoredPost, from_store: bool) -> PostTranscript {
    PostTranscript {
        post: post.to_string(),
        link: post_link(&s.code),
        author: author(&s),
        date: post_date(s.taken_at),
        no_audio: !s.has_audio,
        from_store,
        items: s
            .items
            .into_iter()
            .map(|i| ItemTranscript {
                index: i.index,
                duration_secs: i.duration_ms.map(|ms| (ms + 500) / 1000),
                transcript: i.transcript,
            })
            .collect(),
        caption: s.caption,
        code: s.code,
    }
}

pub fn transcript_summary(s: &StoredPost, query: Option<&str>) -> TranscriptSummary {
    TranscriptSummary {
        code: s.code.clone(),
        link: post_link(&s.code),
        author: author(s),
        date: post_date(s.taken_at),
        transcribed_at: post_date(s.transcribed_at),
        no_audio: !s.has_audio,
        snippet: snippet(s, query),
    }
}

/// Around the first match of `query` in the transcripts, then the caption;
/// without a match there (none asked, or only the username matched), the
/// start of the first non-empty one.
pub fn snippet(s: &StoredPost, query: Option<&str>) -> Option<String> {
    let texts: Vec<&str> =
        s.items.iter().map(|i| i.transcript.as_str()).chain(s.caption.as_deref()).filter(|t| !t.is_empty()).collect();
    let hit = query.and_then(|q| texts.iter().find_map(|t| find_ascii_ci(t, q).map(|at| (*t, at))));
    let (text, at) = hit.or_else(|| texts.first().map(|t| (*t, 0)))?;
    Some(window(text, at))
}

/// Byte offset of `needle` in `haystack`, folding ASCII case only (as SQLite's
/// LIKE does). ASCII folding keeps byte lengths, so the offset is valid in
/// the original text.
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack.to_ascii_lowercase().find(&needle.to_ascii_lowercase())
}

/// `SNIPPET_CHARS` characters starting a little before byte `at`, with an
/// ellipsis on each cut side. Counts chars, so multibyte text never splits.
fn window(text: &str, at: usize) -> String {
    let at_char = text[..at].chars().count();
    let start = at_char.saturating_sub(SNIPPET_LEAD);
    let total = text.chars().count();
    let body: String = text.chars().skip(start).take(SNIPPET_CHARS).collect();
    let head = if start > 0 { "…" } else { "" };
    let tail = if start + SNIPPET_CHARS < total { "…" } else { "" };
    format!("{head}{body}{tail}")
}

/// Milliseconds as minutes, rounded to one decimal.
pub fn billed_minutes(ms: u64) -> f64 {
    (ms as f64 / 6_000.0).round() / 10.0
}

#[cfg(test)]
#[path = "transcripts_tests.rs"]
mod tests;
