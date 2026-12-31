//! port-of: main/services/screenshot-trimming.test.ts

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_agent_runtime::media::{
    InlineMediaMeasurement, OLDER_BROWSER_SCREENSHOT_NOTE, OLDER_COMPUTER_SCREENSHOT_NOTE, OLDER_TOOL_IMAGE_NOTE,
    OLDER_USER_IMAGE_NOTE, PICTURES_REFUSED, SCREENSHOT_TRIM_LIMITS, ScreenshotTrimLimits, measure_inline_media,
    trim_request_media, trim_request_screenshots,
};
use aiden_agent_testkit::{error_reply, text_reply, tool_reply};
use aiden_json::json;
use aiden_pi_ai::{AssistantMessage, Content, ImageContent, MessageContent, UserMessage};

const MIB: usize = 1024 * 1024;

fn image(data: &str) -> Content {
    Content::Image(ImageContent { data: data.to_owned(), mime_type: "image/png".to_owned() })
}

fn screenshot(id: &str, tool_name: &str, data: &str) -> AgentMessage {
    AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: id.to_owned(),
        tool_name: tool_name.to_owned(),
        content: vec![Content::text(format!("{id} done")), image(data)],
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp: 0.0,
    })
}

fn user(content: MessageContent) -> AgentMessage {
    AgentMessage::User(UserMessage { content, timestamp: 0.0 })
}

fn results(messages: &[AgentMessage]) -> impl Iterator<Item = &AgentToolResultMessage> {
    messages.iter().filter_map(|message| match message {
        AgentMessage::ToolResult(result) => Some(result),
        _ => None,
    })
}

/// Each screenshot's data, in the order the request carries them.
fn carried(messages: &[AgentMessage]) -> Vec<&str> {
    results(messages)
        .flat_map(|result| &result.content)
        .filter_map(|part| match part {
            Content::Image(image) => Some(image.data.as_str()),
            _ => None,
        })
        .collect()
}

/// `tool: text` of each note a cut left behind.
fn notes(messages: &[AgentMessage]) -> Vec<(&str, &str)> {
    results(messages)
        .flat_map(|result| result.content.iter().map(move |part| (result.tool_name.as_str(), part)))
        .filter_map(|(tool, part)| match part {
            Content::Text(text) if text.text.starts_with("An older") => Some((tool, text.text.as_str())),
            _ => None,
        })
        .collect()
}

struct Run {
    requests: Vec<Vec<AgentMessage>>,
    edited: Vec<usize>,
    transcript: Vec<AgentMessage>,
}

/// Feeds screenshots one step at a time, as a tool loop does, and notes the steps whose request
/// edited an earlier message.
fn run(datas: &[String], tool_name: &str) -> Run {
    let mut transcript = vec![user(MessageContent::Text("Watch the screen.".to_owned()))];
    let mut requests: Vec<Vec<AgentMessage>> = Vec::new();
    let mut edited = Vec::new();
    for (index, data) in datas.iter().enumerate() {
        transcript.push(screenshot(&format!("shot-{index}"), tool_name, data));
        let request = trim_request_screenshots(&transcript);
        if requests.last().is_some_and(|previous| previous[..] != request[..previous.len()]) {
            edited.push(index + 1);
        }
        requests.push(request);
    }
    Run { requests, edited, transcript }
}

/// ts: screenshots are cut only at the count limit, and each cut keeps the newest three
#[test]
fn screenshots_are_cut_only_at_the_count_limit_and_each_cut_keeps_the_newest_three() {
    let datas: Vec<String> = (1..=24).map(|index| format!("png-{index}")).collect();
    let Run { requests, edited, transcript } = run(&datas, "computer_use");
    // Kept screenshots grow to eight; the ninth cuts them to three, so the next cut lands six later.
    assert_eq!(edited, [9, 15, 21], "earlier messages change only at a cut");
    for step in edited {
        assert_eq!(carried(&requests[step - 1]), datas[step - 3..step], "step {step} keeps the newest three");
    }
    for step in 1..=8 {
        assert_eq!(carried(&requests[step - 1]), datas[..step], "step {step} carries every screenshot");
    }
    assert_eq!(carried(&requests[13]), datas[6..14], "between cuts the kept ones only grow");

    // A cut screenshot always becomes the same note, with the result's own text kept.
    let last = requests.last().unwrap();
    assert_eq!(
        results(last).next().unwrap().content,
        [Content::text("shot-0 done"), Content::text(OLDER_COMPUTER_SCREENSHOT_NOTE)]
    );
    assert_eq!(&trim_request_screenshots(&transcript), last, "the same history renders the same request");
    assert_eq!(carried(&transcript).len(), 24, "the transcript keeps every screenshot");
}

/// ts: screenshots are cut at the byte limit too, down to what fits in the smaller budget
#[test]
fn screenshots_are_cut_at_the_byte_limit_too_down_to_what_fits_in_the_smaller_budget() {
    // Three MiB each: the sixth passes 15 MiB and the cut keeps the newest two (three would pass
    // 8 MiB). Three more fit, and the tenth passes 15 MiB again.
    let datas: Vec<String> = (0..10).map(|index| index.to_string().repeat(3 * MIB)).collect();
    let Run { requests, edited, .. } = run(&datas, "browser_snapshot");
    assert_eq!(edited, [6, 10]);
    for step in edited {
        let kept = carried(&requests[step - 1]);
        assert!(kept == datas[step - 2..step], "step {step} keeps the newest two");
        assert!(kept.iter().map(|data| data.len()).sum::<usize>() <= SCREENSHOT_TRIM_LIMITS.keep_bytes);
        assert!(kept.len() <= SCREENSHOT_TRIM_LIMITS.keep_images);
    }
    assert_eq!(notes(&requests[9]), vec![("browser_snapshot", OLDER_BROWSER_SCREENSHOT_NOTE); 8]);
}

/// ts: the newest screenshot stays even when it alone passes both limits
#[test]
fn the_newest_screenshot_stays_even_when_it_alone_passes_both_limits() {
    let huge = "x".repeat(20 * MIB);
    let Run { requests, edited, .. } = run(&["small-1".into(), "small-2".into(), huge.clone()], "computer_use");
    assert_eq!(edited, [3]);
    assert!(carried(&requests[2]) == [huge.as_str()]);
}

fn all_images(messages: &[AgentMessage]) -> Vec<&str> {
    messages
        .iter()
        .flat_map(|message| match message {
            AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => blocks.as_slice(),
            AgentMessage::ToolResult(result) => result.content.as_slice(),
            _ => &[],
        })
        .filter_map(|part| match part {
            Content::Image(image) => Some(image.data.as_str()),
            _ => None,
        })
        .collect()
}

/// ts: all inline images (user attachments, screenshot tools, and other tools) share one rolling budget with distinct notes
/// rust-only: all inline images (user attachments, screenshot tools, and other tools) share one
/// rolling budget with distinct notes (main `c4eed4f557` replaced this checkout's case). The person's
/// picture is of a message answered before: until then main cuts it too (screenshot-trimming.ts:98-120),
/// which is wrong (ELECTRON-DEFECTS.md)
#[test]
fn all_inline_images_share_one_rolling_budget_with_distinct_notes() {
    let mut transcript = vec![pictures("Look.", &["person"]), reply(text_reply("I see.")), pictures("Go on.", &[])];
    let tools = ["computer_use", "browser_snapshot", "computer", "canvas_read"];
    for index in 0..8 {
        transcript.push(screenshot(&format!("shot-{index}"), tools[index % 4], &format!("png-{index}")));
    }
    // One user image and eight tool images pass the limit of eight and are cut to the newest three.
    let request = trim_request_screenshots(&transcript);
    assert_eq!(all_images(&request), ["png-5", "png-6", "png-7"]);
    assert_eq!(
        request[0],
        user(MessageContent::Blocks(vec![Content::text("Look."), Content::text(OLDER_USER_IMAGE_NOTE)]))
    );
    assert_eq!(
        notes(&request),
        [
            ("computer_use", OLDER_COMPUTER_SCREENSHOT_NOTE),
            ("browser_snapshot", OLDER_BROWSER_SCREENSHOT_NOTE),
            ("computer", OLDER_COMPUTER_SCREENSHOT_NOTE),
            ("canvas_read", OLDER_TOOL_IMAGE_NOTE),
            ("computer_use", OLDER_COMPUTER_SCREENSHOT_NOTE),
        ]
    );
    assert_eq!(measure_inline_media(&transcript), InlineMediaMeasurement { image_count: 9, total_bytes: 6 + 8 * 5 });
    assert_eq!(measure_inline_media(&request), InlineMediaMeasurement { image_count: 3, total_bytes: 3 * 5 });
}

fn learned(max_bytes: usize) -> ScreenshotTrimLimits {
    ScreenshotTrimLimits {
        max_images: 8,
        max_bytes,
        keep_images: 3,
        keep_bytes: max_bytes / 4 * 3,
        allow_drop_all: true,
    }
}

/// ts: learned limits with allowDropAll can drop even a single oversized image
/// rust-only: learned limits with allowDropAll can drop even a single oversized image. Not while the
/// person waits for an answer about it: main drops that too, so the model answers about nothing
/// (ELECTRON-DEFECTS.md)
#[test]
fn learned_limits_that_allow_it_drop_even_a_single_oversized_image() {
    let huge = "x".repeat(4 * MIB);
    let shot = vec![user(MessageContent::Text("Watch.".to_owned())), screenshot("shot", "computer_use", &huge)];
    assert_eq!(measure_inline_media(&trim_request_media(shot, learned(2 * MIB))), InlineMediaMeasurement::default());

    let mut transcript = vec![pictures("Inspect.", &[huge.as_str()])];
    assert!(trim_request_media(transcript.clone(), learned(2 * MIB)) == transcript);
    transcript.push(pictures("Never mind.", &[]));
    let trimmed = trim_request_media(transcript, learned(2 * MIB));
    assert_eq!(measure_inline_media(&trimmed), InlineMediaMeasurement::default(), "the chat goes on without it");
}

fn pictures(text: &str, datas: &[&str]) -> AgentMessage {
    let mut blocks = vec![Content::text(text)];
    blocks.extend(datas.iter().copied().map(image));
    user(MessageContent::Blocks(blocks))
}

fn reply(message: AssistantMessage) -> AgentMessage {
    AgentMessage::Assistant(message)
}

fn cut(mut transcript: Vec<AgentMessage>, next: AgentMessage) -> (Vec<AgentMessage>, Vec<String>) {
    transcript.push(next);
    let sent = all_images(&trim_request_screenshots(&transcript)).into_iter().map(str::to_owned).collect();
    (transcript, sent)
}

/// rust-only: of five new pictures after four old ones main sends three (ELECTRON-DEFECTS.md). Here the
/// newest message keeps all of them until it is answered, and no cut brings an image back
#[test]
fn the_pictures_of_an_unanswered_message_are_never_cut() {
    let old = vec![pictures("Old.", &["o1", "o2", "o3", "o4"]), reply(text_reply("Four."))];
    let new = ["n1", "n2", "n3", "n4", "n5"];
    let (chat, sent) = cut(old, pictures("New.", &new));
    assert_eq!(sent, new);

    // Not for the screenshots of the work on it, nor for words the person adds meanwhile.
    let mut chat = chat;
    for step in 1..=4 {
        chat.push(reply(tool_reply(&[("look", "computer_use", json!({}))])));
        let shot = format!("shot-{step}");
        let (next, sent) = cut(chat, screenshot(&shot, "computer_use", &shot));
        chat = next;
        assert_eq!(sent[..5], new, "step {step}");
        assert_eq!(sent.last(), Some(&shot), "step {step}");
    }
    let (chat, sent) = cut(chat, pictures("The third one first.", &[]));
    assert_eq!(sent[..5], new);

    // Answered, they are like any other image.
    let (chat, sent) = cut(chat, reply(text_reply("Five.")));
    assert_eq!(sent[..5], new);
    let (_, sent) = cut(chat, pictures("More.", &["m1", "m2", "m3"]));
    assert_eq!(sent, ["m1", "m2", "m3"]);
}

/// rust-only: once the model took the message in, a tool image and the message together carry no more than
/// went through already, or than the learned limit: the oldest picture makes room
#[test]
fn pictures_that_went_through_make_room_for_the_newest_tool_image() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    let step = || reply(tool_reply(&[("look", "computer_use", json!({}))]));
    for count in [8, 10] {
        let (chat, sent) = cut(vec![pictures("Compare.", &names[..count])], step());
        assert_eq!(sent, names[..count]);
        let (mut chat, sent) = cut(chat, screenshot("one", "computer_use", "one"));
        assert_eq!(sent, [&names[1..count], &["one"]].concat());
        chat.push(step());
        let (_, sent) = cut(chat, screenshot("two", "computer_use", "two"));
        assert_eq!(sent, [&names[1..count], &["two"]].concat(), "the older tool image goes first");
    }

    for (count, cap) in [(1, 1), (5, 5), (5, 3)] {
        let limits = ScreenshotTrimLimits { max_images: cap, keep_images: 1, ..SCREENSHOT_TRIM_LIMITS };
        let sent = |chat: &[AgentMessage]| measure_inline_media(&trim_request_media(chat.to_vec(), limits)).image_count;
        let mut chat = vec![pictures("Compare.", &names[..count])];
        assert_eq!(sent(&chat), count, "whole the first time");
        chat.extend([step(), screenshot("one", "computer_use", "one")]);
        assert_eq!(sent(&chat), cap);
    }
}

/// rust-only: pictures the provider refused stay in their message's request, and out of every later one
#[test]
fn refused_pictures_leave_once_the_person_writes_again() {
    for refusal in ["413 Payload Too Large", PICTURES_REFUSED] {
        let (chat, sent) = cut(vec![pictures("Look.", &["a", "b"])], reply(error_reply("", refusal)));
        assert_eq!(sent, ["a", "b"], "{refusal}");
        let (_, sent) = cut(chat, pictures("Never mind.", &[]));
        assert_eq!(sent, [""; 0], "{refusal}");
    }
    let (chat, _) = cut(vec![pictures("Look.", &["a", "b"])], reply(error_reply("", "503 Service unavailable")));
    assert_eq!(cut(chat, pictures("Try again.", &[])).1, ["a", "b"], "another failure says nothing about them");
}

/// ts: learned byte limits keep the newest image whenever it alone fits the trigger
#[test]
fn learned_byte_limits_keep_the_newest_image_whenever_it_alone_fits() {
    let newest = "new".repeat(MIB);
    let transcript = vec![
        user(MessageContent::Blocks(vec![Content::text("Older."), image(&"old".repeat(2 * MIB))])),
        user(MessageContent::Blocks(vec![Content::text("Newer."), image(&newest)])),
    ];
    let trimmed = trim_request_media(transcript.clone(), learned(4 * MIB));
    assert!(all_images(&trimmed) == [newest.as_str()], "the newest fitting image is kept");
    let single = vec![transcript[1].clone()];
    assert!(trim_request_media(single.clone(), learned(4 * MIB)) == single, "one image within the trigger is not cut");
}
