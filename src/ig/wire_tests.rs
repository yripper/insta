//! Fixtures mirror the captured shapes (docs/endpoints.md) with fake ids and text.

use serde_json::json;

use super::*;

const ME: &str = "F000";
const PEER: &str = "F001";

fn msg(id: &str, sender: &str, ts_ms: i64, content_type: &str, content: Value, text: &str) -> Value {
    json!({"node": {"id": id, "message_id": id, "sender_fbid": sender, "timestamp_ms": ts_ms.to_string(),
        "content_type": content_type, "text_body": text, "content": content}, "cursor": "c"})
}

fn text(id: &str, sender: &str, ts_ms: i64, body: &str) -> Value {
    msg(id, sender, ts_ms, "TEXT", json!({"__typename": "SlideMessageText", "text_body": body}), body)
}

fn thread(id: &str, group: bool, previews: Vec<Value>, my_watermark_ms: i64) -> Value {
    json!({"node": {"as_ig_direct_thread": {
        "id": id, "thread_key": format!("K{id}"), "is_group": group, "is_muted": false, "marked_as_unread": false,
        "last_activity_timestamp_ms": "2000",
        "users": [{"id": "U001", "username": "peer", "full_name": "Peer One"}],
        "viewer": {"id": "U000", "interop_messaging_user_fbid": ME},
        "slide_read_receipts": [{"participant_fbid": ME, "watermark_timestamp_ms": my_watermark_ms.to_string()},
                                 {"participant_fbid": PEER, "watermark_timestamp_ms": "0"}],
        "slide_messages": {"edges": previews}
    }}})
}

fn inbox(threads: Vec<Value>, next: bool) -> Value {
    json!({"data": {"get_slide_mailbox_for_iris_subscription": {"id": "MB1",
        "threads_by_folder": {"edges": threads, "page_info": {"end_cursor": "CUR1", "has_next_page": next}}}}})
}

#[test]
fn dtsg_is_extracted_from_both_markers() {
    assert_eq!(extract_dtsg(r#"x"DTSGInitialData",[],{"token":"AbC:1"}y"#).as_deref(), Some("AbC:1"));
    assert_eq!(extract_dtsg(r#"{"dtsg":{"token":"Zz"}}"#).as_deref(), Some("Zz"));
    assert_eq!(extract_dtsg("<html>login</html>"), None);
    assert_eq!(extract_dtsg(r#""DTSGInitialData",[],{"token":""}"#), None);
}

#[test]
fn inbox_parses_threads_viewer_and_cursor() {
    let body = inbox(
        vec![
            thread("TH001", false, vec![text("I2", PEER, 1500, "hi"), text("I1", ME, 1000, "yo")], 1200),
            thread("TH002", false, vec![text("I4", ME, 1900, "ok"), text("I3", PEER, 1800, "q")], 1800),
            thread("TH003", true, vec![], 0),
        ],
        true,
    );
    let p = parse_inbox(&body).unwrap();
    assert_eq!(p.viewer, Some(Viewer { interop_fbid: ME.into(), mailbox_id: "MB1".into() }));
    assert_eq!(p.first_thread_key.as_deref(), Some("KTH001"));
    assert_eq!(p.page.next_cursor.as_deref(), Some("CUR1"));
    let [a, b, g] = &p.page.threads[..] else { panic!("3 threads") };
    assert!(a.unread && !a.last_item_from_me, "incoming 1500 > my watermark 1200");
    assert_eq!(a.peer.as_ref().unwrap().username, "peer");
    assert_eq!(a.last_activity_ts, 2_000_000);
    assert!(!b.unread && b.last_item_from_me, "I replied last and saw their message");
    assert!(g.is_group && g.peer.is_none());
}

#[test]
fn inbox_without_next_page_has_no_cursor_and_pagination_root_works() {
    let mut body = inbox(vec![], false);
    let mb = body["data"]["get_slide_mailbox_for_iris_subscription"].take();
    body["data"] = json!({"fetch__SlideMailbox": mb});
    let p = parse_inbox(&body).unwrap();
    assert!(p.page.threads.is_empty() && p.page.next_cursor.is_none() && p.viewer.is_none());
}

#[test]
fn marked_as_unread_counts_as_unread() {
    let mut t = thread("TH001", false, vec![text("I1", ME, 1000, "x")], 1000);
    t["node"]["as_ig_direct_thread"]["marked_as_unread"] = json!(true);
    assert!(parse_inbox(&inbox(vec![t], false)).unwrap().page.threads[0].unread);
}

fn page(edges: Vec<Value>, next: bool) -> Value {
    json!({"data": {"fetch__SlideThread": {"as_ig_direct_thread": {"id": "TH001",
        "slide_messages": {"edges": edges, "page_info": {"end_cursor": "OLD1", "has_next_page": next}}}}}})
}

#[test]
fn messages_map_kinds_links_and_voice() {
    let edges = vec![
        text("I1", ME, 5000, "hola"),
        msg(
            "I2",
            PEER,
            4000,
            "AUDIOS",
            json!({"__typename": "SlideMessageAudiosContent",
            "audio_attachments": [{"attachment_cdn_url": "https://cdn.fbsbx.com/v.mp4?oe=1", "playable_duration_ms": 12000}]}),
            "",
        ),
        msg(
            "I3",
            PEER,
            3000,
            "MESSAGE_INLINE_SHARE",
            json!({"__typename": "SlideMessageXMAContent", "xma_text_body": "",
            "xma": {"__typename": "SlideMessagePortraitXMA", "target_url": "/reel/ABC/?id=1_2&is_sponsored=false"}}),
            "",
        ),
        msg(
            "I4",
            PEER,
            2900,
            "MESSAGE_INLINE_SHARE",
            json!({"__typename": "SlideMessageXMAContent",
            "xma": {"__typename": "SlideMessageStandardXMA", "target_url": "https://www.instagram.com/p/XYZ/", "caption_body_text": "cap"}}),
            "",
        ),
        msg(
            "I5",
            PEER,
            2800,
            "MONTAGE_SHARE_XMA",
            json!({"__typename": "SlideMessageXMAContent",
            "xma": {"__typename": "SlideMessageExpiredPlaceholderXMA"}}),
            "jaja buena",
        ),
        msg(
            "I6",
            PEER,
            2700,
            "INSTAGRAM_MESSAGING_ANIMATED_IMAGE",
            json!({"__typename": "SlideMessageAnimatedMediaContent"}),
            "",
        ),
        msg(
            "I7",
            PEER,
            2600,
            "REACTION_LOG_XMAT",
            json!({"__typename": "SlideMessageAdminText", "is_reaction_action_log": true,
            "text_fragments": [{"plaintext": "Peer reacted"}]}),
            "",
        ),
        msg("I8", PEER, 2500, "IMAGES", json!({"__typename": "SlideMessageImageContent"}), ""),
        msg("I9", PEER, 2400, "SOMETHING_NEW", json!({"__typename": "SlideMessageFutureThing"}), ""),
        msg(
            "I10",
            PEER,
            2300,
            "MESSAGE_INLINE_SHARE",
            json!({"__typename": "SlideMessageXMAContent",
            "xma": {"__typename": "SlideMessagePlaceholderXMA", "title_text": "Unavailable"}}),
            "",
        ),
    ];
    let p = parse_messages(&page(edges, true), ME).unwrap();
    assert_eq!(p.older_cursor.as_deref(), Some("OLD1"));
    let k: Vec<&MessageKind> = p.messages.iter().map(|m| &m.kind).collect();
    assert_eq!(
        k,
        vec![
            &MessageKind::Text,
            &MessageKind::Voice,
            &MessageKind::Reel,
            &MessageKind::Post,
            &MessageKind::Story,
            &MessageKind::Gif,
            &MessageKind::Like,
            &MessageKind::Image,
            &MessageKind::Other("something_new".into()),
            &MessageKind::Other("unavailable_share".into()),
        ]
    );
    let m = &p.messages;
    assert!(m[0].from_me && !m[1].from_me);
    assert_eq!(m[1].sender_id, PEER, "no sender object: falls back to the fbid");
    assert_eq!(m[0].ts, 5_000_000);
    assert_eq!(m[1].media_url.as_deref(), Some("https://cdn.fbsbx.com/v.mp4?oe=1"));
    assert_eq!(m[1].duration_ms, Some(12_000));
    assert_eq!(m[2].link.as_deref(), Some("https://www.instagram.com/reel/ABC/"));
    assert_eq!(m[3].text.as_deref(), Some("cap"));
    assert_eq!(m[4].text.as_deref(), Some("jaja buena"), "story reply keeps the reply text");
    assert_eq!(m[6].text.as_deref(), Some("Peer reacted"));
}

#[test]
fn unknown_viewer_never_marks_from_me() {
    let p = parse_messages(&page(vec![text("I1", "", 1, "x")], false), "").unwrap();
    assert!(!p.messages[0].from_me);
    assert!(p.older_cursor.is_none());
}

#[test]
fn missing_thread_is_not_found() {
    assert_eq!(parse_messages(&json!({"data": {"fetch__SlideThread": null}}), ME).unwrap_err(), IgError::NotFound);
}

#[test]
fn sent_parses_message_id_and_ts() {
    let body = json!({"data": {"xig_direct_text_send_with_slide_messaging_response": {"message_id": "mid.$X", "id": "mid.$X", "timestamp_ms": "7000"}}});
    assert_eq!(parse_sent(&body).unwrap(), SentMessage { item_id: "mid.$X".into(), ts: 7_000_000 });
    assert!(matches!(parse_sent(&json!({"data": {}})), Err(IgError::Decode(_))));
}

#[test]
fn graphql_errors_are_classified() {
    assert_eq!(graphql_error(&json!({"message": "checkpoint_required", "status": "fail"})), Some(IgError::Challenge));
    assert_eq!(graphql_error(&json!({"message": "challenge_required"})), Some(IgError::Challenge));
    assert_eq!(graphql_error(&json!({"message": "feedback_required"})), Some(IgError::Challenge));
    assert_eq!(graphql_error(&json!({"message": "login_required"})), Some(IgError::NeedsLogin));
    assert_eq!(
        graphql_error(&json!({"errors": [{"message": "Please wait a few minutes before you try again."}]})),
        Some(IgError::RateLimited { retry_after_secs: None })
    );
    assert!(matches!(
        graphql_error(&json!({"errors": [{"message": "missing_required_variable_value"}], "data": null})),
        Some(IgError::Http(_))
    ));
    assert_eq!(graphql_error(&json!({"errors": [{"message": "partial"}], "data": {"x": 1}})), None);
    assert_eq!(graphql_error(&json!({"data": {"x": 1}})), None);
}

#[test]
fn viewer_username_from_thread_detail() {
    let body = json!({"data": {"get_slide_thread_nullable": {"as_ig_direct_thread": {"viewer": {"username": "me"}}}}});
    assert_eq!(parse_viewer_username(&body).as_deref(), Some("me"));
    assert_eq!(parse_viewer_username(&json!({"data": {}})), None);
}

#[test]
fn sender_id_prefers_the_instagram_id() {
    let mut e = text("I1", PEER, 1, "x");
    e["node"]["sender"] = json!({"igid": "U001", "id": "F001"});
    let p = parse_messages(&page(vec![e], false), ME).unwrap();
    assert_eq!(p.messages[0].sender_id, "U001");
    assert!(!p.messages[0].from_me);
}

#[test]
fn async_token_and_profile_id_come_from_page_html() {
    let html = r#"["DTSGInitialData",[],{"token":"DT1","async_get_token":"AG1:2"}] ... "profile_id":"1001","x""#;
    assert_eq!(extract_async_token(html).as_deref(), Some("AG1:2"));
    assert_eq!(extract_profile_id(html).as_deref(), Some("1001"));
    assert_eq!(extract_async_token("<html></html>"), None);
    assert_eq!(extract_profile_id(r#""profile_id":"""#), None);
    assert_eq!(extract_profile_id(r#""profile_id":"U1""#), None, "user ids are digits");
}

#[test]
fn threads_carry_their_web_id() {
    let p = parse_inbox(&inbox(vec![thread("TH001", false, vec![], 0)], false)).unwrap();
    assert_eq!(p.page.threads[0].web_id.as_deref(), Some("KTH001"));
}

#[test]
fn thread_detail_parses_one_thread_or_none() {
    let t = thread("TH001", false, vec![text("I1", ME, 1000, "yo")], 1000)["node"].clone();
    let body = json!({"data": {"get_slide_thread_nullable": t}});
    let got = parse_thread_detail(&body).unwrap().unwrap();
    assert_eq!(got.id, "TH001");
    assert_eq!(got.web_id.as_deref(), Some("KTH001"));
    assert!(got.last_item_from_me, "the viewer comes from the thread itself");
    assert_eq!(parse_thread_detail(&json!({"data": {"get_slide_thread_nullable": null}})).unwrap(), None);
    assert!(parse_thread_detail(&json!({"data": {}})).is_err());
}

#[test]
fn user_hits_take_pk_numbers_or_strings_and_skip_other_entries() {
    let payload = json!({"ranked_recipients": [
        {"user": {"pk": 1001, "pk_id": "1001", "username": "ana", "full_name": "Ana Example", "is_private": true,
                  "is_verified": false, "friendship_status": {"following": true, "followed_by": false}}},
        {"user": {"pk_id": "1002", "username": "bo"}},
        {"thread": {"thread_id": "X"}},
        {"user": {"pk": 1003, "username": ""}}
    ]});
    let hits = parse_user_hits(&payload);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, "1001");
    assert!(hits[0].is_private && hits[0].following && !hits[0].followed_by);
    assert_eq!(hits[1].id, "1002");
    assert_eq!(hits[1].full_name, "");
    assert!(parse_user_hits(&json!({})).is_empty());
}

#[test]
fn profile_maps_counts_bio_and_friendship() {
    let body = json!({"data": {"user": {"pk": "1001", "id": "1001", "username": "ana", "full_name": "Ana Example",
        "biography": "fake bio", "external_url": "", "category": "Artist", "follower_count": 120,
        "following_count": 80, "media_count": 7, "is_private": false, "is_verified": true,
        "friendship_status": {"following": false, "followed_by": true}}}});
    let p = parse_profile(&body).unwrap();
    assert_eq!((p.id.as_str(), p.username.as_str(), p.biography.as_str()), ("1001", "ana", "fake bio"));
    assert_eq!((p.follower_count, p.following_count, p.media_count), (Some(120), Some(80), Some(7)));
    assert_eq!(p.external_url, None, "empty url is none");
    assert_eq!(p.category.as_deref(), Some("Artist"));
    assert!(p.is_verified && p.followed_by && !p.following);
    assert_eq!(parse_profile(&json!({"data": {"user": null}})), None);
}

#[test]
fn self_chat_is_a_one_to_one_with_no_users() {
    let mut own = thread("TH002", false, vec![], 0);
    own["node"]["as_ig_direct_thread"]["users"] = json!([]);
    let mut group = thread("TH003", true, vec![], 0);
    group["node"]["as_ig_direct_thread"]["users"] = json!([]);
    let p = parse_inbox(&inbox(vec![thread("TH001", false, vec![], 0), own, group], false)).unwrap();
    let flags: Vec<(bool, bool)> = p.page.threads.iter().map(|t| (t.is_self, t.peer.is_some())).collect();
    assert_eq!(flags, vec![(false, true), (true, false), (false, false)], "1:1, self-chat, group");
}

const CDN: &str = "https://scontent.cdninstagram.com/v";

fn candidates() -> Value {
    // Deliberately not largest-first.
    json!({"candidates": [
        {"url": format!("{CDN}/small.jpg?oe=1"), "width": 320, "height": 320},
        {"url": format!("{CDN}/big.jpg?oe=1"), "width": 1080, "height": 1350},
        {"url": format!("{CDN}/mid.jpg?oe=1"), "width": 640, "height": 800}
    ]})
}

fn manifest(audio: bool) -> String {
    let audio_set = if audio {
        r#"<AdaptationSet id="1" contentType="audio" subsegmentAlignment="true"><Representation id="A1" mimeType="audio/mp4" codecs="mp4a.40.5" bandwidth="50000"><BaseURL>https://scontent.cdninstagram.com/v/fake-audio.mp4?oe=1&amp;_nc_ht=x&amp;efg=y</BaseURL></Representation></AdaptationSet>"#
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" minBufferTime="PT1.5S" type="static" mediaPresentationDuration="PT60.672291S"><Period id="0" duration="PT60.672291S"><AdaptationSet id="0" contentType="video" maxWidth="720"><Representation id="V1" mimeType="video/mp4" codecs="avc1.4d401f"><BaseURL>https://scontent.cdninstagram.com/v/fake-video.mp4?oe=1&amp;a=1</BaseURL></Representation></AdaptationSet>{audio_set}</Period></MPD>"#
    )
}

fn media(code: &str, media_type: u64) -> Value {
    json!({"pk": "1000000000000000001", "id": "1000000000000000001_1001", "code": code, "taken_at": 1700000000,
        "media_type": media_type, "product_type": "feed", "caption": {"text": "fake caption", "pk": "1"},
        "user": {"pk": "1001", "id": "1001", "username": "ana", "full_name": "Ana Example"},
        "like_count": 12, "comment_count": 3, "view_count": null, "image_versions2": candidates(),
        "video_versions": null, "video_dash_manifest": null, "timeline_pinned_user_ids": []})
}

fn reel(code: &str, audio: bool) -> Value {
    let mut m = media(code, 2);
    m["product_type"] = json!("clips");
    m["has_audio"] = json!(true);
    m["video_versions"] = json!([
        {"type": 101, "url": format!("{CDN}/fake.mp4?oe=1"), "width": 720, "height": 1280},
        {"type": 102, "url": format!("{CDN}/fake-2.mp4?oe=1"), "width": 480, "height": 854}
    ]);
    m["video_dash_manifest"] = json!(manifest(audio));
    m
}

#[test]
fn photo_post_maps_author_caption_counts_and_largest_image() {
    let p = parse_post(&media("P001", 1)).unwrap();
    assert_eq!(
        (p.pk.as_str(), p.code.as_str(), p.kind, p.taken_at),
        ("1000000000000000001", "P001", PostKind::Photo, 1700000000)
    );
    assert_eq!(p.author, User { id: "1001".into(), username: "ana".into(), full_name: "Ana Example".into() });
    assert_eq!(p.caption.as_deref(), Some("fake caption"));
    assert_eq!((p.like_count, p.comment_count), (Some(12), Some(3)));
    assert!(!p.pinned);
    assert_eq!(p.items.len(), 1);
    let item = &p.items[0];
    assert!(!item.is_video);
    assert_eq!(item.image_url.as_deref(), Some("https://scontent.cdninstagram.com/v/big.jpg?oe=1"), "most pixels wins");
    assert_eq!((item.video_url.as_deref(), item.audio_url.as_deref(), item.duration_ms), (None, None, None));
}

#[test]
fn reel_takes_video_audio_track_and_duration() {
    let p = parse_post(&reel("P002", true)).unwrap();
    assert_eq!(p.kind, PostKind::Video);
    let item = &p.items[0];
    assert!(item.is_video);
    assert_eq!(item.video_url.as_deref(), Some("https://scontent.cdninstagram.com/v/fake.mp4?oe=1"));
    assert_eq!(
        item.audio_url.as_deref(),
        Some("https://scontent.cdninstagram.com/v/fake-audio.mp4?oe=1&_nc_ht=x&efg=y"),
        "the audio set's BaseURL, unescaped, not the video's"
    );
    assert_eq!(item.duration_ms, Some(60_672));
    assert!(item.image_url.is_some(), "the cover");
}

#[test]
fn manifest_without_audio_set_has_no_audio_url() {
    let p = parse_post(&reel("P003", false)).unwrap();
    assert_eq!(p.items[0].audio_url, None);
    assert_eq!(p.items[0].duration_ms, Some(60_672));
    assert!(p.items[0].video_url.is_some());
}

#[test]
fn carousel_has_one_item_per_child_photo_or_video() {
    let mut m = media("P004", 8);
    m["product_type"] = json!("carousel_container");
    m["carousel_media_count"] = json!(2);
    m["carousel_media"] = json!([
        {"id": "C1", "pk": "C1", "media_type": 1, "image_versions2": candidates(), "video_versions": null,
         "video_dash_manifest": null},
        {"id": "C2", "pk": "C2", "media_type": 2, "image_versions2": candidates(),
         "video_versions": [{"type": 101, "url": format!("{CDN}/child.mp4?oe=1"), "width": 720, "height": 1280}],
         "video_dash_manifest": manifest(true)}
    ]);
    let p = parse_post(&m).unwrap();
    assert_eq!(p.kind, PostKind::Carousel);
    assert_eq!(p.items.len(), 2);
    assert!(!p.items[0].is_video && p.items[0].video_url.is_none());
    assert!(p.items[1].is_video);
    assert_eq!(p.items[1].video_url.as_deref(), Some("https://scontent.cdninstagram.com/v/child.mp4?oe=1"));
    assert!(p.items[1].audio_url.is_some());
}

#[test]
fn posts_need_pk_code_and_known_type_and_tolerate_nulls() {
    assert!(parse_post(&media("P001", 5)).is_none());
    let mut no_code = media("P001", 1);
    no_code["code"] = json!("");
    assert!(parse_post(&no_code).is_none());
    let mut bare = media("P001", 1);
    bare["caption"] = Value::Null;
    bare["like_count"] = Value::Null;
    bare["pk"] = json!(1000000000000000001_u64);
    let p = parse_post(&bare).unwrap();
    assert_eq!(p.pk, "1000000000000000001", "a numeric pk works too");
    assert_eq!((p.caption, p.like_count), (None, None));
}

#[test]
fn post_query_reads_the_first_item_or_none() {
    let body = json!({"data": {"xdt_api__v1__media__shortcode__web_info": {"items": [media("P001", 1)]}}});
    assert_eq!(parse_post_query(&body).unwrap().unwrap().code, "P001");
    let empty = json!({"data": {"xdt_api__v1__media__shortcode__web_info": {"items": []}}});
    assert_eq!(parse_post_query(&empty).unwrap(), None);
    assert!(parse_post_query(&json!({"data": {}})).is_err());
}

#[test]
fn post_page_keeps_order_pins_and_cursor() {
    let mut pinned = media("P001", 1);
    pinned["timeline_pinned_user_ids"] = json!(["1001"]);
    let body = |next: bool| {
        json!({"data": {"xdt_api__v1__feed__user_timeline_graphql_connection": {
            "edges": [{"node": pinned.clone()}, {"node": reel("P002", true)}, {"node": {"pk": "x"}}],
            "page_info": {"end_cursor": "CUR2", "has_next_page": next, "has_previous_page": false, "start_cursor": "S"}
        }, "xdt_viewer": {}}})
    };
    let page = parse_post_page(&body(true)).unwrap();
    let got: Vec<(&str, bool)> = page.posts.iter().map(|p| (p.code.as_str(), p.pinned)).collect();
    assert_eq!(got, vec![("P001", true), ("P002", false)], "order kept, broken node skipped");
    assert_eq!(page.next_cursor.as_deref(), Some("CUR2"));
    assert_eq!(parse_post_page(&body(false)).unwrap().next_cursor, None);
    assert!(parse_post_page(&json!({"data": {}})).is_err());
}

#[test]
fn iso8601_durations() {
    assert_eq!(iso8601_duration_ms("PT60.672291S"), Some(60_672));
    assert_eq!(iso8601_duration_ms("PT1M2.5S"), Some(62_500));
    assert_eq!(iso8601_duration_ms("PT60S"), Some(60_000));
    assert_eq!(iso8601_duration_ms("PT1H"), Some(3_600_000));
    assert_eq!(iso8601_duration_ms("PT1H0M0.001S"), Some(3_600_001));
    assert_eq!(iso8601_duration_ms("P1DT1S"), Some(86_401_000));
    for bad in ["", "P", "PT", "60S", "PT1.5.5S", "P1M", "PT1X", "PT.5S", "PT5"] {
        assert_eq!(iso8601_duration_ms(bad), None, "{bad}");
    }
}

#[test]
fn xml_entities_are_unescaped_once() {
    assert_eq!(xml_unescape("a&amp;b&lt;c&gt;d&quot;e&apos;f"), "a&b<c>d\"e'f");
    assert_eq!(xml_unescape("&amp;lt;"), "&lt;", "no double unescape");
    assert_eq!(xml_unescape("plain"), "plain");
}

#[test]
fn mpd_helpers_match_whole_names_only() {
    let mpd = r#"<MPD mediaPresentationDuration="PT2S"><AdaptationSetX contentType="audio"><BaseURL>wrong</BaseURL></AdaptationSetX><AdaptationSet xcontentType="audio" contentType="video"><BaseURL>video</BaseURL></AdaptationSet><AdaptationSet contentType="audio"><Representation><BaseURL> right </BaseURL></Representation></AdaptationSet></MPD>"#;
    assert_eq!(mpd_audio_url(mpd).as_deref(), Some("right"));
    assert_eq!(mpd_duration_ms(mpd), Some(2_000));
    assert_eq!(mpd_audio_url(""), None);
    assert_eq!(mpd_duration_ms("<MPD>"), None);
}

#[test]
fn field_exception_is_detected_with_or_without_data() {
    assert!(is_field_exception(&json!({"errors": [{"message": "field_exception"}], "data": null})));
    assert!(is_field_exception(&json!({"errors": [{"message": "x: field_exception"}], "data": {"y": null}})));
    assert!(!is_field_exception(&json!({"errors": [{"message": "missing_required_variable_value"}]})));
    assert!(!is_field_exception(&json!({"data": {}})));
}
