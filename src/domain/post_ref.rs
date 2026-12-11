//! Which Instagram post the user means: a bare post code or an
//! instagram.com/p|reel|reels|tv/<code>/ link. Pure, no network.

use std::fmt;

use super::errors::{Error, Result};

const MAX_CODE_LEN: usize = 64;

/// instagram.com paths whose next segment is a post code.
const POST_PATHS: &[&str] = &["p", "reel", "reels", "tv"];

/// A validated post code. The alphabet is closed (`[A-Za-z0-9_-]{1,64}`), so
/// a code is always safe to use as a single path component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PostCode(String);

impl PostCode {
    pub fn new(code: &str) -> Result<PostCode> {
        let ok = !code.is_empty()
            && code.len() <= MAX_CODE_LEN
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if ok {
            Ok(PostCode(code.to_owned()))
        } else {
            Err(Error::Invalid(format!("'{code}' is not an Instagram post code")))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `/p/` opens reels too, so one canonical form serves every post type.
    pub fn link(&self) -> String {
        format!("https://www.instagram.com/p/{}/", self.0)
    }
}

impl fmt::Display for PostCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The post code in a bare code or a post/reel/tv link (with or without
/// scheme or www, any query string or fragment). Other hosts, stories,
/// profiles and chat links are refused.
pub fn parse_post_ref(input: &str) -> Result<PostCode> {
    let s = input.trim();
    let code = match url_rest(s) {
        None => Some(s),
        Some(rest) => link_code(rest),
    };
    code.and_then(|c| PostCode::new(c).ok()).ok_or_else(|| {
        Error::Invalid(format!(
            "'{s}' is not an Instagram post. Pass a link like instagram.com/p/<code>/ or instagram.com/reel/<code>/, or the post code itself."
        ))
    })
}

/// What follows the scheme when `s` looks like a URL; `None` for a bare code.
/// Anything with a `/` counts as a URL so it can never reach the code check
/// as a path.
fn url_rest(s: &str) -> Option<&str> {
    match s.split_once("://") {
        Some((scheme, rest)) => {
            Some(if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") { rest } else { "" })
        }
        None => s.contains('/').then_some(s),
    }
}

/// The code in `host/kind/code[/]`, matching the host exactly: a substring
/// check would let `example.com/instagram.com/p/…` through.
fn link_code(rest: &str) -> Option<&str> {
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    if host != "instagram.com" && host != "www.instagram.com" {
        return None;
    }
    // Share links carry tracking params; the path alone names the post.
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut segments = path.split('/').filter(|p| !p.is_empty());
    match (segments.next(), segments.next(), segments.next()) {
        (Some(kind), Some(code), None) if POST_PATHS.contains(&kind) => Some(code),
        _ => None,
    }
}

#[cfg(test)]
#[path = "post_ref_tests.rs"]
mod tests;
