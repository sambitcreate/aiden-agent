//! rust-only: `main/services/media-limit.test.ts` and `media-limit-persistence.ts` as of main
//! `c4eed4f557` (#1147); this checkout's TypeScript does not have them yet.

use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::media::limits::{
    MediaCapScope, MediaLimitPersistence, MediaLimitStore, MediaRejection, MediaRoute, RouteMediaBound,
    classify_media_rejection, learned_keep_bytes, learned_keep_images,
};
use aiden_agent_runtime::media::persistence::MediaLimitFile;
use aiden_agent_runtime::media::{
    InlineMediaMeasurement, SCREENSHOT_TRIM_LIMITS, measure_inline_media, trim_request_media,
};
use aiden_agent_testkit::{clock, error_reply, text_reply};
use aiden_pi_ai::{Content, ImageContent, MessageContent, UserMessage};

const MIB: usize = 1024 * 1024;

fn classify(text: &str) -> Option<MediaRejection> {
    classify_media_rejection(&error_reply("", text))
}

fn count(max_images: usize) -> MediaRejection {
    MediaRejection::ImageCount { max_images: Some(max_images), scope: MediaCapScope::Request }
}

const UNNAMED_COUNT: MediaRejection = MediaRejection::ImageCount { max_images: None, scope: MediaCapScope::Request };

fn sent(image_count: usize, mib: usize) -> InlineMediaMeasurement {
    InlineMediaMeasurement { image_count, total_bytes: mib * MIB }
}

fn route(provider: &str, model: &str, base_url: &str) -> MediaRoute {
    MediaRoute { provider: provider.to_owned(), model: model.to_owned(), base_url: base_url.to_owned() }
}

fn openai(base_url: &str) -> MediaRoute {
    route("openai", "gpt-4o", base_url)
}

fn store() -> MediaLimitStore {
    MediaLimitStore::new(clock())
}

fn image_message(data: String) -> AgentMessage {
    AgentMessage::User(UserMessage {
        content: MessageContent::Blocks(vec![
            Content::text("Look."),
            Content::Image(ImageContent { data, mime_type: "image/png".to_owned() }),
        ]),
        timestamp: 1.0,
    })
}

/// rust-only: classifyMediaRejection extracts explicit inclusive and exclusive image count caps
#[test]
fn explicit_image_caps_are_read_from_the_error() {
    for (text, cap) in [
        ("Request may contain at most 5 images.", 5),
        ("messages: maximum of 20 image blocks per request", 20),
        ("Too many images: limit is 4", 4),
        ("Request must contain fewer than 10 images.", 9),
        ("Provider supports up to 3 visual inputs per turn.", 3),
    ] {
        assert_eq!(classify(text), Some(count(cap)), "{text}");
    }
}

/// rust-only: classifyMediaRejection distinguishes per-message caps and never learns a zero bound
#[test]
fn per_message_caps_are_marked_and_zero_is_no_cap() {
    assert_eq!(
        classify("Each request may contain at most 1 image per message."),
        Some(MediaRejection::ImageCount { max_images: Some(1), scope: MediaCapScope::Message })
    );
    assert_eq!(classify("Request may contain at most 0 images."), Some(UNNAMED_COUNT));
    assert_eq!(classify("Request must contain fewer than 1 image."), Some(UNNAMED_COUNT));
}

/// rust-only: classifyMediaRejection detects generic image-count rejections and HTTP 413 payload errors
#[test]
fn unnamed_counts_and_payload_errors_are_recognized() {
    for text in ["Bad request: too many images in prompt", "image count exceeded for this model"] {
        assert_eq!(classify(text), Some(UNNAMED_COUNT), "{text}");
    }
    for text in
        ["Anthropic API error (413): request_too_large", "413 Payload Too Large", "decoded body exceeds 10485760 bytes"]
    {
        assert_eq!(classify(text), Some(MediaRejection::PayloadTooLarge), "{text}");
    }
}

/// rust-only: classifyMediaRejection ignores non-error messages, rate limits, context overflows,
/// and unrelated errors
#[test]
fn rate_limits_and_token_overflows_are_never_media() {
    let mut finished = text_reply("Done.");
    finished.error_message = Some("413 Payload Too Large".to_owned());
    assert_eq!(classify_media_rejection(&finished), None);
    for text in [
        "429 Too Many Requests: rate limit exceeded",
        "prompt is too long: 210000 tokens > 200000 maximum",
        "Anthropic API error (413): prompt is too long: 210000 tokens > 200000 maximum",
        "500 Internal server error",
    ] {
        assert_eq!(classify(text), None, "{text}");
    }
}

/// rust-only: MediaLimitStore shares explicit count caps by route with 25% headroom
#[test]
fn an_explicit_cap_is_shared_by_every_chat_on_its_route() {
    let store = store();
    let tightened = store.record_rejection(
        "chat-1",
        &route("anthropic", "claude-sonnet", "https://api.anthropic.com/"),
        count(5),
        sent(7, 7),
    );
    assert_eq!((tightened.max_images, tightened.keep_images), (5, 3));
    assert_eq!(learned_keep_images(5), 3);
    assert!(!tightened.allow_drop_all, "a count cap never drops every image");

    // A trailing slash does not make another route; another base URL does.
    let same = store.limits_for("chat-2", &route("anthropic", "claude-sonnet", "https://api.anthropic.com"));
    assert_eq!(same, tightened);
    let other = store.limits_for("chat-2", &route("anthropic", "claude-sonnet", "https://gateway.example.com/v1"));
    assert_eq!(other, SCREENSHOT_TRIM_LIMITS);
}

/// rust-only: explicit count caps require a matching sent count, ratchet on repeats, and can be
/// re-learned
#[test]
fn explicit_caps_need_a_matching_count_and_tighten_when_repeated() {
    let route = openai("https://a.test");
    let mismatched = store();
    // "At most 5 images" about a request with two is not that request's total.
    mismatched.record_rejection("chat-1", &route, count(5), sent(2, 2));
    assert_eq!(mismatched.limits_for("chat-2", &route), SCREENSHOT_TRIM_LIMITS);
    assert_eq!(mismatched.limits_for("chat-1", &route).max_images, 1, "half of what was sent");

    let store = store();
    let caps = [(count(5), sent(6, 6)), (count(5), sent(6, 6)), (count(2), sent(4, 4))]
        .map(|(rejection, media)| store.record_rejection("chat-1", &route, rejection, media).max_images);
    assert_eq!(caps, [5, 4, 2], "a repeated cap still refused, so it tightens; a lower one is learned");
    assert_eq!(store.limits_for("chat-2", &route).max_images, 2);
}

/// rust-only: per-message count caps do not become route-wide request totals; learned zero caps
/// are rejected and never disable images process-wide
#[test]
fn per_message_and_zero_caps_stay_a_guess_for_one_chat() {
    for text in ["Request may contain at most 1 image per message.", "Request may contain at most 0 images."] {
        let store = store();
        let route = openai("https://b.test");
        let tuned = store.record_rejection("chat-1", &route, classify(text).unwrap(), sent(6, 6));
        assert_eq!(tuned.max_images, 3, "{text}");
        assert_eq!(store.limits_for("chat-2", &route), SCREENSHOT_TRIM_LIMITS, "{text}");
    }
}

/// rust-only: MediaLimitStore scopes fallback halved count caps to (session, route) and shares
/// route byte caps
#[test]
fn halved_counts_belong_to_a_chat_and_byte_caps_to_the_route() {
    let store = store();
    let route = openai("https://api.openai.com/v1");
    let counted = store.record_rejection("chat-1", &route, UNNAMED_COUNT, sent(6, 6));
    assert_eq!((counted.max_images, counted.keep_images), (3, 2));
    assert_eq!(store.limits_for("chat-2", &route), SCREENSHOT_TRIM_LIMITS);

    let sized = store.record_rejection("chat-1", &route, MediaRejection::PayloadTooLarge, sent(4, 8));
    assert_eq!((sized.max_bytes, sized.keep_bytes), (4 * MIB, 3 * MIB));
    assert_eq!(learned_keep_bytes(4 * MIB), 3 * MIB);
    assert!(!sized.allow_drop_all, "a 413 on several images keeps the newest");
    assert_eq!(store.limits_for("chat-2", &route).max_bytes, 4 * MIB);

    store.record_rejection("chat-1", &route, count(4), sent(6, 6));
    store.clear_session("chat-1");
    let cleared = store.limits_for("chat-1", &route);
    assert_eq!((cleared.max_images, cleared.keep_images, cleared.max_bytes), (4, 3, 4 * MIB), "route caps stay");
}

/// rust-only: a single-image 413 enables dropping only an oversized last image, and
/// restoreRouteBytes clears it
#[test]
fn a_single_image_413_may_drop_that_image_until_the_byte_cap_is_restored() {
    let store = store();
    let route = openai("https://c.test");
    store.record_rejection("chat-1", &route, count(4), sent(6, 6));
    let sized = store.record_rejection("chat-1", &route, MediaRejection::PayloadTooLarge, sent(1, 4));
    assert_eq!((sized.max_bytes, sized.allow_drop_all), (2 * MIB, true));
    store.restore_route_bytes(&route);
    let restored = store.limits_for("chat-1", &route);
    assert_eq!((restored.max_bytes, restored.allow_drop_all), (SCREENSHOT_TRIM_LIMITS.max_bytes, false));
    assert_eq!(restored.max_images, 4, "the count cap stays");
}

/// rust-only: learned payload cap keeps the newest image when it alone fits, and count-only caps
/// never drop the newest
#[test]
fn learned_caps_keep_the_newest_image_that_can_be_sent() {
    let route = openai("https://d.test");
    let sized = store().record_rejection("chat-1", &route, MediaRejection::PayloadTooLarge, sent(2, 10));
    assert_eq!((sized.max_bytes, sized.allow_drop_all), (5 * MIB, false));
    let newest = image_message("y".repeat(5 * MIB));
    let kept = trim_request_media(vec![image_message("x".repeat(5 * MIB)), newest.clone()], sized);
    assert!(kept[1] == newest, "the newest image fits the learned cap");
    assert_eq!(measure_inline_media(&kept).image_count, 1);

    let counted = store().record_rejection("chat-1", &route, UNNAMED_COUNT, sent(9, 9));
    assert!(!counted.allow_drop_all);
    let large = image_message("n".repeat(8 * MIB + MIB / 2));
    let kept = trim_request_media(vec![image_message("o".repeat(8 * MIB + MIB / 2)), large.clone()], counted);
    assert!(kept[1] == large, "the newest large attachment stays");
    assert_eq!(measure_inline_media(&kept).image_count, 1);
}

/// rust-only: a tentative limit nobody accepted leaves no trace (`snapshot` / `restore`)
#[test]
fn a_refused_tentative_limit_changes_nothing() {
    let store = store();
    let route = openai("https://e.test");
    assert_eq!(store.record_rejection_if("chat-1", &route, count(4), sent(6, 6), |_| false), None);
    assert_eq!(store.limits_for("chat-1", &route), SCREENSHOT_TRIM_LIMITS);
}

/// rust-only: learned route caps persist across restart with the DataStore adapter
#[test]
fn route_caps_outlive_a_restart_and_chat_guesses_do_not() {
    let root = tempfile::tempdir().unwrap();
    let route = route("anthropic", "claude-sonnet", "https://api.anthropic.com");
    let first = store();
    first.attach_persistence(Arc::new(MediaLimitFile::new(root.path())));
    first.record_rejection("chat-1", &route, count(4), sent(6, 6));
    first.record_rejection("chat-1", &route, MediaRejection::PayloadTooLarge, sent(1, 4));
    let other = openai("https://guess.test");
    first.record_rejection("chat-1", &other, UNNAMED_COUNT, sent(6, 6));
    first.flush();

    let second = store();
    second.attach_persistence(Arc::new(MediaLimitFile::new(root.path())));
    let restored = second.limits_for("different-chat", &route);
    assert_eq!((restored.max_images, restored.max_bytes, restored.allow_drop_all), (4, 2 * MIB, true));
    assert_eq!(second.limits_for("chat-1", &other), SCREENSHOT_TRIM_LIMITS);
    assert_eq!(second.limits_for("chat-2", &openai("https://api.openai.com")), SCREENSHOT_TRIM_LIMITS);
}

struct Saved(Vec<RouteMediaBound>);

impl MediaLimitPersistence for Saved {
    fn load(&self) -> Result<Vec<RouteMediaBound>, String> {
        Ok(self.0.clone())
    }

    fn save(&self, _: &[RouteMediaBound]) -> Result<(), String> {
        Err("disk full".to_owned())
    }
}

/// rust-only: corrupt persisted bounds (zero count, zero bytes) are ignored on load, and a save
/// that fails keeps the learned limit for this session
#[test]
fn zero_bounds_are_ignored_on_load_and_a_failed_save_is_harmless() {
    let zero_count = route("anthropic", "claude-sonnet", "https://api.anthropic.com");
    let zero_bytes = route("other", "m", "https://other.test");
    let bound = |route: &MediaRoute, max_images, max_bytes| RouteMediaBound {
        route: route.clone(),
        max_images,
        max_bytes,
        allow_drop_all_bytes: false,
        updated_at: 1.0,
    };
    let store = store();
    store.attach_persistence(Arc::new(Saved(vec![
        bound(&zero_count, Some(0), None),
        bound(&zero_bytes, None, Some(0)),
    ])));
    assert_eq!(store.limits_for("chat", &zero_count), SCREENSHOT_TRIM_LIMITS);
    assert_eq!(store.limits_for("chat", &zero_bytes), SCREENSHOT_TRIM_LIMITS);
    store.record_rejection("chat", &zero_count, count(4), sent(6, 6));
    store.flush();
    assert_eq!(store.limits_for("chat", &zero_count).max_images, 4);
}

/// rust-only: the file Electron writes is read as it is, a broken one reads as empty
#[test]
fn the_shared_file_reads_electron_routes_and_survives_corruption() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("media-limits.json");
    std::fs::write(
        &path,
        r#"{"version":1,"routes":[
            {"provider":"openai","model":"gpt-4o","baseUrl":"https://a.test/","maxImages":4,"updatedAt":5},
            {"provider":"openai","model":"bad","maxImages":"4","updatedAt":5},
            {"provider":"local","model":"m","maxBytes":1048576,"allowDropAllBytes":true,"updatedAt":6}]}"#,
    )
    .unwrap();
    let store = store();
    store.attach_persistence(Arc::new(MediaLimitFile::new(root.path())));
    assert_eq!(store.limits_for("chat", &openai("https://a.test")).max_images, 4);
    assert_eq!(store.limits_for("chat", &route("openai", "bad", "")), SCREENSHOT_TRIM_LIMITS);
    let local = store.limits_for("chat", &route("local", "m", ""));
    assert_eq!((local.max_bytes, local.allow_drop_all), (MIB, true));

    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(MediaLimitFile::new(root.path()).load().unwrap_or_default(), []);
}
