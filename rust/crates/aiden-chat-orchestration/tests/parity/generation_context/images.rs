//! How many of a chat's pictures one request carries.
//!
//! port-of: main/services/generation-context.test.ts

use super::*;

/// ts: nine inline images across Computer Use and other tools cut to the newest three while text-only results and the journal stay intact
/// rust-only: nine inline images across Computer Use and other tools cut to the newest three while text-only results and the journal stay intact (main c4eed4f557)
#[test]
fn nine_inline_images_across_computer_use_and_other_tools_are_cut_to_the_newest_three() {
    let conversation = |captures: usize| -> Vec<AgentMessage> {
        let mut messages = vec![user("Use the desktop.")];
        for index in 0..captures {
            let id = format!("cu-{index}");
            messages.push(AgentMessage::Assistant(assistant(&id, "computer_use")));
            messages.push(AgentMessage::ToolResult(tool_result_parts(
                &id,
                vec![Content::text(format!("capture-{index}")), image(&format!("img-{index}"), "image/png")],
                "computer_use",
            )));
            let text_id = format!("cu-text-{index}");
            messages.push(AgentMessage::Assistant(assistant(&text_id, "computer_use")));
            messages.push(AgentMessage::ToolResult(tool_result_text(
                &text_id,
                &format!("status-{index}"),
                "computer_use",
            )));
        }
        let other_image = tool_result_parts(
            "other-image",
            vec![Content::text("unrelated image"), image("other", "image/png")],
            "read_file",
        );
        messages.push(AgentMessage::Assistant(assistant("other-image", "read_file")));
        messages.push(AgentMessage::ToolResult(other_image));
        messages
    };

    assert_eq!(trim_request_screenshots(&conversation(7)), conversation(7), "eight images are carried as they are");

    let nine = conversation(8);
    let trimmed = trim_request_screenshots(&nine);
    let captures: Vec<&AgentToolResultMessage> = trimmed
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(tr)
                if tr.tool_name == "computer_use"
                    && tr.content.iter().any(|p| matches!(p, Content::Text(t) if t.text.starts_with("capture-"))) =>
            {
                Some(tr)
            }
            _ => None,
        })
        .collect();
    assert_eq!(captures.len(), 8);
    let images: Vec<&str> = trimmed
        .iter()
        .flat_map(|message| match message {
            AgentMessage::ToolResult(result) => result.content.as_slice(),
            _ => &[],
        })
        .filter_map(|p| match p {
            Content::Image(i) => Some(i.data.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(images, vec!["img-6", "img-7", "other"]);
    for (idx, result) in captures[..6].iter().enumerate() {
        let mapped: Vec<&str> = result
            .content
            .iter()
            .map(|p| match p {
                Content::Text(t) => t.text.as_str(),
                Content::Image(_) => "image",
                Content::Thinking(_) => "thinking",
                Content::ToolCall(_) => "toolCall",
            })
            .collect();
        assert_eq!(
            mapped,
            vec![format!("capture-{idx}").as_str(), OLDER_COMPUTER_SCREENSHOT_NOTE],
            "a cut screenshot leaves the fixed note where it was and keeps its text"
        );
    }
    assert_eq!(trimmed.last(), nine.last(), "the newest image, from another tool, stays");
    for (idx, message) in nine.iter().enumerate() {
        if let AgentMessage::ToolResult(tr) = message
            && tr.tool_call_id.starts_with("cu-text-")
        {
            assert_eq!(&trimmed[idx], message, "a text-only result is untouched");
        }
    }
    let journal = matches!(&nine[2], AgentMessage::ToolResult(tr) if matches!(tr.content[1], Content::Image(_)));
    assert!(journal, "the journal keeps every screenshot");
}
