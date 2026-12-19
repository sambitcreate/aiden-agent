//! port-of: main/services/screenshot-trimming.test.ts

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_chat_orchestration::generation::{
    OLDER_BROWSER_SCREENSHOT_NOTE, OLDER_COMPUTER_SCREENSHOT_NOTE, SCREENSHOT_TRIM_LIMITS, trim_request_screenshots,
};
use aiden_pi_ai::{Content, ImageContent, MessageContent, UserMessage};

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

/// ts: the screenshot tools share one count, and other images are neither counted nor cut
#[test]
fn the_screenshot_tools_share_one_count_and_other_images_are_neither_counted_nor_cut() {
    let mut transcript = vec![user(MessageContent::Blocks(vec![Content::text("Look."), image("person")]))];
    let tools = ["computer_use", "browser_snapshot", "computer"];
    for index in 0..9 {
        transcript.push(screenshot(&format!("shot-{index}"), tools[index % 3], &format!("png-{index}")));
        transcript.push(screenshot(&format!("read-{index}"), "read_file", &format!("file-{index}")));
    }
    let request = trim_request_screenshots(&transcript);
    let (pngs, files): (Vec<&str>, Vec<&str>) = carried(&request).into_iter().partition(|d| d.starts_with("png-"));
    assert_eq!(pngs, ["png-6", "png-7", "png-8"], "nine screenshots across three tools make one cut");
    assert_eq!(files.len(), 9);
    assert_eq!(request[0], transcript[0], "the person's image is untouched");
    let cut = [
        ("computer_use", OLDER_COMPUTER_SCREENSHOT_NOTE),
        ("browser_snapshot", OLDER_BROWSER_SCREENSHOT_NOTE),
        ("computer", OLDER_COMPUTER_SCREENSHOT_NOTE),
    ];
    assert_eq!(notes(&request), cut.repeat(2));
}
