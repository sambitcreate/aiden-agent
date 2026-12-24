//! rust-only: the media-recovery cases of `main/services/pi-compaction-core.test.ts` as of main
//! `c4eed4f557` (#1147); this checkout's TypeScript does not have them yet.

use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::media::limits::{MediaLimitStore, MediaRoute};
use aiden_agent_runtime::media::{SCREENSHOT_TRIM_LIMITS, ScreenshotTrimLimits};
use aiden_agent_runtime::session::SessionPort as _;
use aiden_agent_runtime::{CompactionPort as _, MemorySession};
use aiden_agent_testkit::{FauxModel, clock, memory_session};
use aiden_compaction::{CompactionSettings, Coordinator, DEFAULT_COMPACTION_SETTINGS};
use aiden_pi_ai::{AssistantMessage, Model};

use crate::support::{append, coordinator, failed, model, said, summary, user_with_image};

const MIB: usize = 1024 * 1024;
const CHAT: &str = "chat-media-1";
const TIGHT: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 200.0, keep_recent_tokens: 100.0 };

struct Fixture {
    session: Arc<MemorySession>,
    faux: FauxModel,
    model: Model,
    limits: MediaLimitStore,
    coordinator: Coordinator,
}

fn fixture(settings: CompactionSettings) -> Fixture {
    let model = model(8_000.0, 1_000.0);
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    let session = memory_session("media-recovery");
    let limits = MediaLimitStore::new(clock());
    let coordinator = coordinator(&session, &faux, &model, settings).with_media_limits(limits.clone(), CHAT);
    Fixture { session, faux, model, limits, coordinator }
}

impl Fixture {
    async fn send_mockups(&self, count: usize, detail: &str) {
        let mockups = (0..count).map(|index| {
            user_with_image(&format!("mockup {index} {detail}"), &format!("img-{index}"), 100.0 + index as f64)
        });
        append(&self.session, mockups).await;
    }

    async fn fail(&self, error: &str) -> AssistantMessage {
        let failed = failed(&self.model, error, 200.0);
        append(&self.session, [AgentMessage::Assistant(failed.clone())]).await;
        failed
    }

    fn limits_for(&self, chat: &str) -> ScreenshotTrimLimits {
        self.limits.limits_for(chat, &MediaRoute::for_model(&self.model))
    }
}

fn then(messages: Option<Vec<AgentMessage>>, failed: &AssistantMessage) -> Vec<AgentMessage> {
    messages.unwrap_or_default().into_iter().chain([AgentMessage::Assistant(failed.clone())]).collect()
}

/// rust-only: staged media recovery learns explicit and fallback image caps and retries without
/// compaction
#[tokio::test(start_paused = true)]
async fn an_image_cap_is_learned_and_the_request_retried_without_compaction() {
    let fixture = fixture(DEFAULT_COMPACTION_SETTINGS);
    fixture.send_mockups(6, "").await;
    let refused = fixture.fail("Request may contain at most 4 images.").await;

    let first = fixture.coordinator.check(&refused, &[]).await.unwrap();
    assert!(first.should_retry && first.media_recovery && !first.compacted);
    assert_eq!(first.retry_delay_ms, Some(0.0));
    assert_eq!(first.messages.as_ref().map(Vec::len), Some(6), "the failed reply is left out of the retry");
    let learned = fixture.limits_for(CHAT);
    assert_eq!((learned.max_images, learned.keep_images), (4, 3));
    assert_eq!(fixture.limits_for("chat-other").max_images, 4, "a named cap belongs to the route");

    // A refusal without a number halves what was sent, for this chat only.
    let again = failed(&fixture.model, "Too many images in request", 201.0);
    let second = fixture.coordinator.check(&again, &then(first.messages, &again)).await.unwrap();
    assert!(second.should_retry && second.media_recovery && !second.compacted);
    assert_eq!(fixture.limits_for(CHAT).max_images, 2);
    assert_eq!(fixture.limits_for("chat-other").max_images, 4);
    assert_eq!(fixture.faux.completions().len(), 0, "no summary is asked for");
}

/// rust-only: HTTP 413 with inline images halves the route byte budget, restores it when a
/// text-only retry still 413s, and falls back to compaction
#[tokio::test(start_paused = true)]
async fn a_413_drops_images_first_then_restores_the_budget_and_compacts() {
    let fixture = fixture(TIGHT);
    fixture.faux.set_summaries(vec![summary("413 fallback")]);
    let blob = "a".repeat(2 * MIB);
    for index in 0..3 {
        let at = 100.0 + f64::from(index) * 2.0;
        let turn = format!("turn {index} {}", "detail ".repeat(40));
        let answer = format!("reply {index} {}", "context ".repeat(40));
        append(&fixture.session, [user_with_image(&turn, &blob, at), said(&fixture.model, &answer, at + 1.0)]).await;
    }
    let refused = fixture.fail("Anthropic API error (413): request_too_large").await;

    // Six MiB were sent, so the cap is three and one image stays.
    let first = fixture.coordinator.check(&refused, &[]).await.unwrap();
    assert!(first.should_retry && first.media_recovery && !first.compacted);
    assert_eq!(fixture.limits_for(CHAT).max_bytes, 3 * MIB);

    // One image was still too large, so the last one goes too.
    let refused = failed(&fixture.model, "413 Payload Too Large", 201.0);
    let second = fixture.coordinator.check(&refused, &then(first.messages, &refused)).await.unwrap();
    assert!(second.should_retry && second.media_recovery && !second.compacted);
    assert_eq!(fixture.limits_for(CHAT).max_bytes, MIB);
    assert_eq!(fixture.faux.completions().len(), 0);

    // No image is left, so the text was the cause: the budget comes back and the chat compacts.
    let refused = failed(&fixture.model, "413 Payload Too Large", 202.0);
    let third = fixture.coordinator.check(&refused, &then(second.messages, &refused)).await.unwrap();
    assert!(third.compacted && third.should_retry && !third.media_recovery, "{:?}", third.error_message);
    assert_eq!(fixture.faux.completions().len(), 1);
    assert_eq!(fixture.limits_for(CHAT), SCREENSHOT_TRIM_LIMITS);
}

/// rust-only: at most three requests in a row are retried with fewer images, even when a fourth
/// cut is possible
#[tokio::test(start_paused = true)]
async fn media_recovery_stops_after_three_retries_in_a_row() {
    let fixture = fixture(CompactionSettings { enabled: false, ..DEFAULT_COMPACTION_SETTINGS });
    fixture.send_mockups(8, "").await;
    let mut messages = fixture.session.build_context().await.unwrap().messages;
    let mut recovered = Vec::new();
    // Eight images become five, three and then one, which a fourth cut could still drop.
    for error in [
        "Request may contain at most 7 images.",
        "Request may contain at most 4 images.",
        "413 Payload Too Large",
        "413 Payload Too Large",
    ] {
        let refused = failed(&fixture.model, error, 200.0);
        let live = then(Some(messages.clone()), &refused);
        let check = fixture.coordinator.check(&refused, &live).await.unwrap();
        recovered.push(check.media_recovery);
        messages = check.messages.unwrap_or(messages);
    }
    assert_eq!(recovered, [true, true, true, false]);
}

/// rust-only: learned fallback media bounds survive threshold compaction
#[tokio::test(start_paused = true)]
async fn learned_bounds_survive_a_compaction() {
    let fixture = fixture(TIGHT);
    fixture.faux.set_summaries(vec![summary("media summary")]);
    fixture.send_mockups(4, &"detail ".repeat(60)).await;
    let refused = failed(&fixture.model, "Too many images in request", 200.0);
    let recovered = fixture.coordinator.check(&refused, &[]).await.unwrap();
    assert!(recovered.should_retry && recovered.media_recovery);
    assert_eq!(fixture.limits_for(CHAT).max_images, 2);

    assert!(fixture.coordinator.compact_now(None).await.unwrap().compacted);
    assert_eq!(fixture.limits_for(CHAT).max_images, 2, "the same refusal is not learned again");
}

/// rust-only: media recovery still retries when compaction is disabled
#[tokio::test(start_paused = true)]
async fn media_recovery_works_with_compaction_off() {
    let fixture = fixture(CompactionSettings { enabled: false, ..DEFAULT_COMPACTION_SETTINGS });
    fixture.send_mockups(6, "").await;
    let refused = fixture.fail("Request may contain at most 4 images.").await;
    let recovered = fixture.coordinator.check(&refused, &[]).await.unwrap();
    assert!(recovered.should_retry && recovered.media_recovery && !recovered.compacted);
    assert_eq!(fixture.limits_for(CHAT).max_images, 4);
}

/// rust-only: a token/context overflow 413 compacts instead of stripping images as a payload 413
#[tokio::test(start_paused = true)]
async fn a_token_overflow_compacts_and_never_costs_images() {
    let fixture = fixture(TIGHT);
    fixture.faux.set_summaries(vec![summary("context 413 summary")]);
    append(
        &fixture.session,
        [
            user_with_image(&format!("Look at this {}", "detail ".repeat(200)), "img-0", 1.0),
            said(&fixture.model, &"seen ".repeat(200), 2.0),
            user_with_image("And this", "img-1", 3.0),
        ],
    )
    .await;
    let overflow = fixture.fail("Anthropic API error (413): prompt is too long: 210000 tokens > 200000 maximum").await;
    let check = fixture.coordinator.check(&overflow, &[]).await.unwrap();
    assert!(check.compacted && !check.media_recovery, "{:?}", check.error_message);
    assert_eq!(fixture.limits_for(CHAT), SCREENSHOT_TRIM_LIMITS);
}
