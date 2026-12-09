//! `AgentNoticeCard` (`renderer/components/agent-notice-card.tsx`): a follow-up notice in the
//! transcript (a background job ended, a followed pull request has news, a "done when" check
//! ran, the agent is checking back as it promised, a scheduled task, a keep-going round, a chat
//! this chat started, a helper). It is stored as a user message for the model, so the card
//! replaces the user bubble; Details shows exactly what the agent was told.

use aiden_markdown::{ChatMarkdown, MarkdownTheme};
use aiden_protocol::{ChatMessage, Value};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use rune::{El, col, icon, row, text};

use crate::host::TranscriptHost;

/// One parsed `AgentNoticeV1` (`message.notice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub source: &'static str,
    pub tone: NoticeTone,
    pub title: String,
    pub summary: String,
}

/// `AgentNoticeV1.tone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Info,
    Success,
    Failure,
}

/// `SOURCE_LABELS` and `SOURCE_ICONS`, in the React order.
const SOURCES: [(&str, &str, &rune::Icon); 8] = [
    ("background_job", "Background job", &aiden_icons::lucide::SQUARE_TERMINAL),
    ("pull_request", "Pull request", &aiden_icons::lucide::GIT_PULL_REQUEST),
    ("check", "Done-when check", &aiden_icons::lucide::LIST_CHECKS),
    ("check_back", "Check-back", &aiden_icons::lucide::ALARM_CLOCK),
    ("schedule", "Scheduled task", &aiden_icons::lucide::CALENDAR_CLOCK),
    ("goal", "Keep going", &aiden_icons::lucide::REPEAT),
    ("chat", "Started chat", &aiden_icons::lucide::MESSAGES_SQUARE),
    ("subagent", "Helper", &aiden_icons::lucide::LAYERS),
];

/// `parseAgentNoticeV1`: the message's notice, when it is one the card can show.
#[must_use]
pub fn parse_notice(message: &ChatMessage) -> Option<Notice> {
    let notice = message.extra.get("notice")?;
    let field = |key: &str| notice.get(key).and_then(Value::as_str);
    if notice.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let source = field("source")?;
    let (source, _, _) = SOURCES.iter().find(|(name, _, _)| *name == source)?;
    let tone = match field("tone")? {
        "info" => NoticeTone::Info,
        "success" => NoticeTone::Success,
        "failure" => NoticeTone::Failure,
        _ => return None,
    };
    let title = field("title").filter(|t| !t.trim().is_empty())?.to_owned();
    Some(Notice { source, tone, title, summary: field("summary").unwrap_or_default().to_owned() })
}

/// The accessible name (`aria-label={`${SOURCE_LABELS[source]}: ${title}`}`).
#[must_use]
pub fn notice_label(notice: &Notice) -> String {
    let label = SOURCES.iter().find(|(name, _, _)| *name == notice.source).map_or("", |(_, label, _)| label);
    format!("{label}: {}", notice.title)
}

/// The card for `message`, whose notice is `notice`.
pub fn notice_card<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    message: &ChatMessage,
    notice: &Notice,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let open_key = format!("notice:{}", message.id);
    let open = host.transcript_ui().unfolded.contains(&open_key);
    let details_key = format!("{key}-notice-details");
    let glyph = SOURCES
        .iter()
        .find(|(name, _, _)| *name == notice.source)
        .map_or(&aiden_icons::lucide::REPEAT, |(_, _, glyph)| *glyph);
    let (fill, ink) = match notice.tone {
        NoticeTone::Success => (p.status(Tone::Green).surface, p.status(Tone::Green).ink),
        NoticeTone::Failure => (p.status(Tone::Red).surface, p.status(Tone::Red).ink),
        NoticeTone::Info => (p.control, p.text2),
    };
    let mut words =
        col().min_w(0.0).grow(1.0).child(text(notice.title.clone()).font(t.small_strong).color(p.text).truncate());
    if !notice.summary.is_empty() {
        words = words.child(text(notice.summary.clone()).font(t.small).color(p.text2).truncate());
    }
    let chevron = icon(&aiden_icons::lucide::CHEVRON_DOWN, 14.0).color(p.text2).a11y_hidden().rotate(if open {
        std::f32::consts::PI
    } else {
        0.0
    });
    let toggle_key = open_key.clone();
    let mut details = Button::<H>::new(format!("{key}-notice-toggle"), "Details")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(8.0)
        .gap(4.0)
        .tint(p.text2)
        .content(row().items_center().gap(4.0).child(text("Details").font(t.small).color(p.text2)).child(chevron))
        .expanded(open)
        .reduced(theme.reduced_motion)
        .on_press(move |h, _tx| {
            let ui = h.transcript_ui_mut();
            if !ui.unfolded.remove(&toggle_key) {
                ui.unfolded.insert(toggle_key.clone());
            }
        })
        .build(p, t);
    if open {
        details = details.controls(details_key.clone());
    }
    let mut card = col()
        .key(format!("{key}-notice"))
        .role("note")
        .label(notice_label(notice))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(fill)
        .child(
            row()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(icon(glyph, 16.0).color(ink).a11y_hidden())
                .child(words)
                .child(details),
        );
    if open {
        card = card.child(
            col()
                .key(details_key)
                .mt(8.0)
                .min_w(0.0)
                .child(text("What Aiden told the agent").font(t.mini).color(p.text3).mb(4.0))
                .child(ChatMarkdown::<H>::new(format!("{key}-notice-md"), message.content.as_str()).build(theme)),
        );
    }
    row().w_full().child(card)
}
