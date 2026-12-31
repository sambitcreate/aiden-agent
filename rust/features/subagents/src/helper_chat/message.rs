//! A helper's message in its chat: its steps, whose files open as in the main chat, and its text.

use aiden_markdown::{ChatMarkdown, MarkdownTheme};
use aiden_protocol::{AgentStep, AgentToolStep};
use aiden_transcript_core::activity_files::{actionable_file_target, actionable_produced_file_path};
use aiden_transcript_core::steps::activity_line;
use aiden_transcript_core::subagent_transcript::SubagentTranscriptEntry;
use aiden_ui::Motion;
use aiden_ui::components::file_actions::{FileActionHooks, file_name_link, file_row};
use rune::{El, col, row, text};

use super::{HelperSurface, SubagentHelperChatHost};

/// How the step rows of one surface reach its owner.
fn file_hooks<H: SubagentHelperChatHost>(surface: HelperSurface) -> FileActionHooks<H> {
    FileActionHooks {
        menu: match surface {
            HelperSurface::Panel => |h| &mut h.helper_chat_ui_mut(HelperSurface::Panel).file_menu,
            HelperSurface::Expanded => |h| &mut h.helper_chat_ui_mut(HelperSurface::Expanded).file_menu,
            HelperSurface::MainChat => |h| &mut h.helper_chat_ui_mut(HelperSurface::MainChat).file_menu,
        },
        run: |h, action, path, tx| h.helper_file_action(action, path, tx),
    }
}

/// One step of a helper's message: what it did and to what. A file it names opens, as in the
/// main chat's activity list.
fn helper_step<H: SubagentHelperChatHost>(
    host: &H,
    key: &str,
    step: &AgentStep,
    tool: &AgentToolStep,
    surface: HelperSurface,
    markdown: &MarkdownTheme,
) -> El {
    let (p, t) = (&markdown.pal, &markdown.ty);
    let target = tool.target.as_deref().filter(|target| !target.is_empty());
    let line = match target {
        Some(target) => format!("{} {target}", tool.label),
        None => tool.label.to_string(),
    };
    let named = line.len() - target.map_or(0, str::len)..line.len();
    let shown = text(line).font(t.small).color(p.text2).truncate();
    let offer = host.helper_file_actions();
    let target_path = actionable_file_target(step, &activity_line(step, false));
    let path = actionable_produced_file_path(step).or_else(|| target_path.clone());
    let Some(path) = path.filter(|_| offer.any()) else {
        return row().key(key.to_owned()).items_center().gap(6.0).child(shown);
    };
    let hooks = file_hooks::<H>(surface);
    let shown = match target_path {
        Some(target) if offer.open => file_name_link(shown, named, &target, hooks, p),
        _ => shown,
    };
    let motion = Motion::new(markdown.reduced_motion);
    file_row(key, shown, &path, offer, &host.helper_chat_ui(surface).file_menu, hooks, &motion, p, t)
}

/// A helper message's steps and text (`HelperMessage`): one row per tool step, then the reply.
pub(super) fn helper_message<H: SubagentHelperChatHost>(
    host: &H,
    run_id: &str,
    index: usize,
    entry: &SubagentTranscriptEntry,
    surface: HelperSurface,
    markdown: &MarkdownTheme,
) -> El {
    let SubagentTranscriptEntry::Message { text: body, steps, .. } = entry else { return col() };
    let mut message =
        col().key(format!("subagent-helper-message-{}-{index}", surface.slug())).w_full().min_w(0.0).gap(8.0);
    let tools: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            AgentStep::Tool(tool) => Some((step, tool)),
            AgentStep::Thinking(_) => None,
        })
        .collect();
    if !tools.is_empty() {
        let mut feed = col().role("list").label("Steps").gap(4.0);
        for (si, (step, tool)) in tools.iter().enumerate() {
            let key = format!("subagent-helper-step-{}-{index}-{si}", surface.slug());
            feed = feed.child(helper_step(host, &key, step, tool, surface, markdown).role("listitem"));
        }
        message = message.child(feed);
    }
    if !body.trim().is_empty() {
        message = message.child(
            ChatMarkdown::<H>::new(format!("subagent-helper-md-{run_id}-{}-{index}", surface.slug()), body)
                .build(markdown),
        );
    }
    message
}
