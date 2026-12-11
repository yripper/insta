use super::*;

fn code(input: &str) -> String {
    parse_post_ref(input).map(|c| c.as_str().to_owned()).unwrap_or_else(|e| panic!("{input:?}: {e}"))
}

fn refused(input: &str) -> String {
    match parse_post_ref(input) {
        Ok(c) => panic!("{input:?} parsed as {c}"),
        Err(e) => {
            assert_eq!(e.kind(), "invalid", "{input:?}");
            e.to_string()
        }
    }
}

#[test]
fn post_code_accepts_the_allowed_alphabet_up_to_64_chars() {
    assert_eq!(PostCode::new("P001").unwrap().as_str(), "P001");
    assert_eq!(PostCode::new("a-B_9").unwrap().as_str(), "a-B_9");
    let max = "x".repeat(64);
    assert_eq!(PostCode::new(&max).unwrap().as_str(), max);
}

#[test]
fn post_code_refuses_empty_long_traversal_and_odd_chars() {
    for bad in
        ["", "..", ".", "../P001", "P0/01", "P0\\01", "P0 01", "P001.", "P0%2F", "Pñ01", "P001\0", &"x".repeat(65)]
    {
        assert!(PostCode::new(bad).is_err(), "{bad:?}");
    }
    let e = PostCode::new("../P001").unwrap_err();
    assert_eq!(e.kind(), "invalid");
    assert!(e.to_string().contains("not an Instagram post code"));
}

#[test]
fn post_code_link_and_display() {
    let c = PostCode::new("P001").unwrap();
    assert_eq!(c.to_string(), "P001");
    assert_eq!(c.link(), "https://www.instagram.com/p/P001/");
}

#[test]
fn bare_codes_are_trimmed_and_keep_their_case() {
    assert_eq!(code("P001"), "P001");
    assert_eq!(code("  p001\n"), "p001");
}

#[test]
fn post_reel_reels_and_tv_links_give_the_code() {
    for input in [
        "https://www.instagram.com/p/P001/",
        "https://www.instagram.com/p/P001",
        "https://instagram.com/p/P001/",
        "http://www.instagram.com/p/P001/",
        "https://www.instagram.com/reel/P001/",
        "https://www.instagram.com/reels/P001/",
        "https://www.instagram.com/tv/P001/",
        "https://www.instagram.com/p/P001/?igsh=abc123&img_index=2",
        "https://www.instagram.com/reel/P001?utm_source=ig_web_copy_link",
        "https://www.instagram.com/p/P001/#comments",
        "https://www.instagram.com/p/P001#x?y",
        "https://www.instagram.com/p/P001//",
    ] {
        assert_eq!(code(input), "P001", "{input}");
    }
}

#[test]
fn hosts_and_schemes_are_case_insensitive() {
    assert_eq!(code("HTTPS://WWW.INSTAGRAM.COM/p/P001/"), "P001");
    assert_eq!(code("https://Instagram.Com/reel/P001/"), "P001");
}

#[test]
fn links_without_a_scheme_work() {
    assert_eq!(code("instagram.com/p/P001/"), "P001");
    assert_eq!(code("www.instagram.com/reel/P001?igsh=x"), "P001");
    assert_eq!(code("Instagram.com/tv/P001"), "P001");
}

#[test]
fn empty_input_is_refused() {
    refused("");
    refused("   ");
}

#[test]
fn other_hosts_are_refused() {
    for input in [
        "https://example.com/p/P001/",
        "https://instagram.com.example.com/p/P001/",
        "https://example.com/instagram.com/p/P001/",
        "https://instagram.com@example.com/p/P001/",
        "https://www.instagram.com:8443/p/P001/",
        "https://m.instagram.com/p/P001/",
        "example.com/p/P001",
        "ftp://www.instagram.com/p/P001/",
        "//www.instagram.com/p/P001/",
    ] {
        refused(input);
    }
}

#[test]
fn story_profile_chat_and_incomplete_links_are_refused() {
    for input in [
        "https://www.instagram.com/stories/U001/123/",
        "https://www.instagram.com/U001/",
        "instagram.com/U001",
        "https://www.instagram.com/direct/t/TH001/",
        "https://www.instagram.com/p/",
        "https://www.instagram.com/p//",
        "https://www.instagram.com/",
        "https://www.instagram.com",
        "https://www.instagram.com/p/P001/extra/",
        "https://www.instagram.com/U001/p/P001/",
        "https://www.instagram.com/explore/P001/",
    ] {
        refused(input);
    }
}

#[test]
fn traversal_and_invalid_chars_are_refused() {
    for input in [
        "..",
        "../P001",
        "P001/../..",
        "https://www.instagram.com/p/../",
        "https://www.instagram.com/p/%2E%2E/",
        "https://www.instagram.com/p/P0.01/",
        "P0 01",
        "P001!",
    ] {
        refused(input);
    }
}

#[test]
fn the_error_says_what_to_pass() {
    let msg = refused("https://example.com/p/P001/");
    assert!(msg.contains("instagram.com/p/<code>/"), "{msg}");
}
