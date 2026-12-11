use super::*;
use crate::store::StoredTranscriptItem;

fn saved(caption: Option<&str>, transcripts: &[&str]) -> StoredPost {
    StoredPost {
        code: "P001".into(),
        author_username: "ana".into(),
        author_name: "Ana Example".into(),
        taken_at: 1_700_000_000,
        caption: caption.map(str::to_string),
        has_audio: !transcripts.is_empty(),
        transcribed_at: 1_800_000_000,
        items: transcripts
            .iter()
            .enumerate()
            .map(|(i, t)| StoredTranscriptItem {
                index: i as u32 + 1,
                duration_ms: Some(1_500),
                transcript: t.to_string(),
            })
            .collect(),
    }
}

#[test]
fn snippet_centers_on_the_first_match_with_ellipses() {
    let text = format!("{}hello world{}", "a".repeat(300), "b".repeat(300));
    let s = snippet(&saved(None, &[&text]), Some("HELLO")).unwrap();
    assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
    assert_eq!(s.chars().count(), SNIPPET_CHARS + 2);
    assert!(s.contains("hello world"));
    assert_eq!(s.find("hello").unwrap(), '…'.len_utf8() + SNIPPET_LEAD, "a little context before the match");
}

#[test]
fn snippet_cuts_multibyte_text_on_char_boundaries() {
    let text = format!("{}hello{}", "é".repeat(150), "ñ".repeat(150));
    let s = snippet(&saved(None, &[&text]), Some("hello")).unwrap();
    assert_eq!(s.chars().count(), SNIPPET_CHARS + 2);
    assert!(s.starts_with("…éé") && s.ends_with("ññ…"), "{s}");
}

#[test]
fn snippet_looks_through_items_then_caption_and_falls_back_to_the_start() {
    let p = saved(Some("caption with needle"), &["first", "second needle"]);
    assert_eq!(snippet(&p, Some("needle")).unwrap(), "second needle");
    assert_eq!(snippet(&p, Some("caption")).unwrap(), "caption with needle");
    assert_eq!(snippet(&p, Some("ana")).unwrap(), "first", "a username match shows the start");
    assert_eq!(snippet(&p, None).unwrap(), "first");
    assert_eq!(snippet(&saved(Some("only caption"), &[]), None).unwrap(), "only caption");
    assert_eq!(snippet(&saved(None, &[]), None), None);
    assert_eq!(snippet(&saved(Some(""), &[""]), Some("x")), None, "empty texts give no snippet");
    let short = snippet(&saved(None, &["short text"]), Some("text")).unwrap();
    assert_eq!(short, "short text", "nothing cut, no ellipsis");
}

#[test]
fn billed_minutes_round_to_one_decimal() {
    assert_eq!(billed_minutes(0), 0.0);
    assert_eq!(billed_minutes(60_000), 1.0);
    assert_eq!(billed_minutes(90_000), 1.5);
    assert_eq!(billed_minutes(61_400 + 30_100), 1.5);
    assert_eq!(billed_minutes(2_999), 0.0);
    assert_eq!(billed_minutes(3_000), 0.1);
}

#[test]
fn reports_are_built_from_the_saved_post() {
    let t = post_transcript("instagram.com/reel/P001/", saved(Some("fake caption"), &["hello world"]), true);
    assert_eq!((t.post.as_str(), t.code.as_str()), ("instagram.com/reel/P001/", "P001"));
    assert_eq!(t.link, "https://www.instagram.com/p/P001/");
    assert_eq!(t.author, Author { username: "ana".into(), full_name: "Ana Example".into() });
    assert_eq!(t.date, "2023-11-14T22:13:20Z");
    assert!(t.from_store && !t.no_audio);
    assert_eq!((t.items[0].index, t.items[0].duration_secs), (1, Some(2)));
    let l = transcript_summary(&saved(None, &[]), None);
    assert!(l.no_audio);
    assert_eq!(l.transcribed_at, "2027-01-15T08:00:00Z");
}
