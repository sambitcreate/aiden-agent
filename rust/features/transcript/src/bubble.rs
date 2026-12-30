//! `MessageBubble`, `MessageActions`, `TurnFooter`, `CopyButton` and `ForkMessageButton`
//! (`renderer/components/message-bubble.tsx` and friends).

use std::collections::BTreeSet;

use aiden_composer_core::text_quotes::extract_leading_text_quotes;
use aiden_markdown::{ChatMarkdown, MarkdownEvent, MarkdownTheme};
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_shared::assistant_turn_stats::{TurnFooterKind, parse_assistant_turn_stats_v1, turn_footer_items};
use aiden_shared::skill_provenance::parse_skill_provenance_v1;
use aiden_transcript_core::effects::{ForkPosition, TranscriptEffect};
use aiden_transcript_core::fold::user_message_may_fold;
use aiden_transcript_core::rich_link::{WebLinkSegment, tokenize_web_links};
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, LiveRegion, col, icon, row, text};

use crate::host::{ReadAloudPhase, ReadAloudUiState, TranscriptHost};
use crate::strings::{
    BY_VOICE, COPIED, COPIED_ANNOUNCEMENT, COPY_MESSAGE, EDIT_IN_FORK, FORK_FROM_HERE, SHOW_FULL_MESSAGE, SHOW_LESS,
    response_details, skill_chip,
};

/// `max-w-[80%]` of the 52rem chat column.
pub const USER_BUBBLE_MAX_W: f32 = 832.0 * 0.8;
/// `--user-message-fold-lines`.
pub const FOLD_LINES: usize = 6;

/// A fork a settled row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkOffer {
    pub message_id: String,
    pub position: ForkPosition,
    /// Why it waits (a turn runs); the button stays but does nothing.
    pub busy_reason: Option<String>,
    /// True when the fork leaves later messages in the source chat to summarize (`forkSummaryRows`).
    pub can_summarize: bool,
}

impl ForkOffer {
    /// What the message's context menu forks.
    pub(crate) fn menu_target(&self) -> crate::ui::ForkMenuTarget {
        crate::ui::ForkMenuTarget {
            message_id: self.message_id.clone(),
            position: self.position,
            can_summarize: self.can_summarize,
        }
    }
}

/// A trigger's hover card or tooltip under the transcript's hover-surface scope: hovering or
/// focusing records the open state in the transcript UI, and the native tooltip (`help`) is
/// attached only while the surface is visible in `suppressed`'s scope.
pub fn hover_tip<H: TranscriptHost + 'static>(el: El, key: &str, tip: String, suppressed: bool, visible: bool) -> El {
    let hover_key = format!("hover:{key}");
    let focus_key = hover_key.clone();
    let mut el = el
        .on_hover_change(move |h: &mut H, inside: bool, _tx| {
            let scope = h.transcript_ui().hover.scope(suppressed);
            h.transcript_ui_mut().hover.set(&hover_key, inside, scope);
        })
        .on_focus_change(move |h: &mut H, focused: bool, _tx| {
            let scope = h.transcript_ui().hover.scope(suppressed);
            h.transcript_ui_mut().hover.set(&focus_key, focused, scope);
        });
    if visible {
        el = el.help(tip);
    }
    el
}

/// The hover surface `key` in the transcript's scope for `suppressed`.
pub fn hover_visible(host: &dyn TranscriptHost, key: &str, suppressed: bool) -> bool {
    let ui = host.transcript_ui();
    ui.hover.visible(&format!("hover:{key}"), ui.hover.scope(suppressed))
}

/// `CopyButton`: the clipboard icon that turns into a check for a moment.
pub fn copy_button<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    copy_text: &str,
    copied: bool,
    theme: &MarkdownTheme,
) -> El {
    let id = key.to_owned();
    let value = copy_text.to_owned();
    let button = aiden_markdown::code_block::inline_action_button::<H>(
        key.to_owned(),
        COPY_MESSAGE,
        if copied { &aiden_icons::lucide::CHECK } else { &aiden_icons::lucide::COPY },
        None,
        None,
        move |h, tx| {
            h.transcript_effect(TranscriptEffect::CopyText(value.clone()), tx);
            let now = h.now_ms();
            h.transcript_ui_mut().copied = Some((id.clone(), now));
        },
        theme,
    );
    // `Tooltip content={COPY_MESSAGE}`: the clipboard icon's tooltip is a hover surface of the
    // transcript, so a covering replacement keeps it closed.
    let suppressed = host.body_replacement_slot().is_some();
    let visible = hover_visible(host, key, suppressed);
    let button =
        hover_tip::<H>(button, key, if copied { COPIED } else { COPY_MESSAGE }.to_owned(), suppressed, visible);
    let announcement = rune::el()
        .key(format!("{key}-status"))
        .role("status")
        .live_region(LiveRegion::Polite)
        .label(if copied { COPIED_ANNOUNCEMENT } else { "" })
        .w(0.0)
        .h(0.0);
    row().items_center().child(button).child(announcement)
}

/// `ForkMessageButton`: `px-1.5 py-1 rounded-pill` around a `size-3.5` icon (22 pt tall).
pub fn fork_button<H: TranscriptHost + 'static>(key: &str, offer: &ForkOffer, theme: &MarkdownTheme) -> El {
    let (label, glyph) = match offer.position {
        ForkPosition::Before => (EDIT_IN_FORK, &aiden_icons::lucide::SQUARE_PEN),
        ForkPosition::At => (FORK_FROM_HERE, &aiden_icons::lucide::GIT_FORK),
    };
    let message_id = offer.message_id.clone();
    let position = offer.position;
    let busy = offer.busy_reason.is_some();
    let fork = offer.menu_target();
    let menu_anchor = key.to_owned();
    let mut button = aiden_markdown::code_block::inline_action_button::<H>(
        key.to_owned(),
        label,
        glyph,
        None,
        None,
        move |h, tx| {
            if busy {
                return;
            }
            let chat_id = h.transcript().chat_id.clone();
            h.transcript_effect(TranscriptEffect::Fork { chat_id, message_id: message_id.clone(), position }, tx);
        },
        theme,
    )
    .on_key(move |h: &mut H, ev, tx| {
        if ((ev.key == rune::Key::Function(10) && ev.mods.shift) || ev.key == rune::Key::ContextMenu)
            && !ev.mods.cmd
            && !ev.mods.ctrl
            && !ev.mods.alt
        {
            // From the keyboard the menu opens under the action itself.
            // Tab let go of any selected text on its way here.
            h.transcript_ui_mut().fork_context_menu = Some(crate::ui::ForkContextMenu {
                selected: None,
                fork: Some(fork.clone()),
                anchor_key: menu_anchor.clone(),
                x: 0.0,
                y: 0.0,
                highlighted: Some(0),
            });
            tx.focus(crate::list::FORK_CONTEXT_MENU_KEY, false);
            return true;
        }
        false
    });
    if busy {
        // TS `aria-disabled`: still a tab stop whose tooltip says why, with no hover fill
        // (`aria-disabled:hover:bg-transparent`) and the icon at `opacity-45`.
        button =
            button.aria_disabled(true).hover_fill(aiden_ui::pal::CLEAR).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let tip = offer
        .busy_reason
        .clone()
        .unwrap_or_else(|| if offer.can_summarize { format!("{label} (⇧F10 for more)") } else { label.to_owned() });
    button.help(tip)
}

/// `TurnFooter`: the settled reply's facts, then what its turn changed in the workspace; `None`
/// when there is neither.
pub fn turn_footer_with_find<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    message: &ChatMessage,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> Option<El> {
    crate::turn_checkpoint::turn_footer(host, message, turn_facts(key, message, theme, find), theme, find)
}

/// The facts line, with Find-in-chat painting over the text React's `findChatMatches` walks.
///
/// React's `TurnFooter` holds an `sr-only` "Response details: …" span, which is *not*
/// `aria-hidden` and so is searched (and counted) by Find in chat, then one `aria-hidden` span
/// per item, which is not. The port keeps the line's accessible name on the note itself, so the
/// visually hidden copy here is `a11y_hidden` (never read twice) but painted, and the items'
/// words are attached unpainted.
fn turn_facts(
    key: &str,
    message: &ChatMessage,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> Option<El> {
    let stats = message.turn_stats.as_ref().and_then(parse_assistant_turn_stats_v1);
    let items = turn_footer_items(stats.as_ref(), message.timeline.as_ref(), message.model.as_deref());
    if items.is_empty() {
        return None;
    }
    let p = &theme.pal;
    let t = &theme.ty;
    let description = items.iter().map(|i| i.description.as_str()).collect::<Vec<_>>().join(", ");
    let details = response_details(&description);
    // `sr-only`: absolutely placed, 1px, clipped; searched but never seen.
    let sr_copy = text(details.clone())
        .key(format!("{key}-sr"))
        .font(t.mini)
        .color(p.text3)
        .absolute(0.0, 0.0)
        .w(1.0)
        .h(1.0)
        .clip_rounded(0.0)
        .a11y_hidden();
    let mut line = row()
        .key(key.to_owned())
        .role("note")
        .label(details)
        .help(description.clone())
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(crate::chat_find_bar::painted(find, sr_copy));
    for (i, item) in items.iter().enumerate() {
        let mut part = row().gap(6.0).items_center().a11y_hidden();
        if i > 0 {
            part = part.child(text("·").font(t.mini).color(p.text3));
        }
        let label = text(item.text.clone()).font(t.mini).color(p.text3);
        part = if item.kind == TurnFooterKind::Model {
            part.min_w(0.0).child(label.truncate())
        } else {
            part.child(label.nowrap())
        };
        line = line.child(part);
    }
    Some(line)
}

/// `ReadAloudButton`: the speaker in the assistant response footer. The first button follows the
/// phase; playing adds Pause and paused adds Stop, so a click never cycles through hidden modes.
pub fn read_aloud_controls<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    ra: &ReadAloudUiState,
    theme: &MarkdownTheme,
) -> El {
    use aiden_markdown::code_block::inline_action_button;
    use aiden_ui::FocusExt as _;
    let active = matches!(ra.phase, ReadAloudPhase::Busy | ReadAloudPhase::Playing | ReadAloudPhase::Paused);
    let (name, label, glyph) = match ra.phase {
        ReadAloudPhase::Playing => ("stop", "Stop reading aloud", &aiden_icons::lucide::SQUARE),
        ReadAloudPhase::Busy => ("stop", "Cancel speech generation", &aiden_icons::lucide::SQUARE),
        ReadAloudPhase::Paused => ("resume", "Resume reading aloud", &aiden_icons::lucide::PLAY),
        ReadAloudPhase::Error => ("play", "Retry reading aloud", &aiden_icons::lucide::VOLUME_2),
        ReadAloudPhase::NotConfigured => ("play", "Set up read aloud", &aiden_icons::lucide::VOLUME_2),
        ReadAloudPhase::Idle => ("play", "Read response aloud", &aiden_icons::lucide::VOLUME_2),
    };
    let (phase, message_id) = (ra.phase, ra.message_id.clone());
    let mut primary = if phase == ReadAloudPhase::Busy {
        // `AidenActivityMark mark="quad-shuffle" size={14}` in place of the glyph.
        let mark = aiden_ui::activity_mark::view(
            aiden_ui::activity_mark::MarkProps {
                mark: aiden_ui::activity_mark::ActivityMark::QuadShuffle,
                size: 14.0,
                active: true,
                level: None,
            },
            theme.pal.text3,
            theme.reduced_motion,
            host.now_ms() / 1000.0,
        );
        rune::el()
            .key(format!("{key}-read-aloud-{name}"))
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .items_center()
            .justify_center()
            .px(6.0)
            .py(4.0)
            .radius(aiden_theme::generated::RADII.pill)
            .hover_fill(theme.pal.list_hover)
            .press_fill(theme.pal.list_selection)
            .focus_fill(theme.pal.list_selection)
            .focus_default(&theme.pal)
            .child(mark)
            .press_on_return()
            .on_press(|h: &mut H, tx: &mut rune::Tx| h.read_aloud_stop(tx))
    } else {
        inline_action_button::<H>(
            format!("{key}-read-aloud-{name}"),
            label,
            glyph,
            None,
            Some(label),
            move |h, tx| match phase {
                ReadAloudPhase::Playing | ReadAloudPhase::Busy => h.read_aloud_stop(tx),
                ReadAloudPhase::Paused => h.read_aloud_resume(tx),
                ReadAloudPhase::Idle | ReadAloudPhase::Error | ReadAloudPhase::NotConfigured => {
                    h.read_aloud_play(&message_id, tx);
                }
            },
            theme,
        )
    };
    // `opacity-0 group-hover/reply:opacity-100 data-[active=true]:opacity-100`.
    if !active {
        primary = primary.group_opacity(0.0, 1.0);
    }
    let mut group = row().key(format!("{key}-read-aloud")).items_center().gap(2.0).child(primary);
    if ra.phase == ReadAloudPhase::Playing {
        group = group.child(inline_action_button::<H>(
            format!("{key}-read-aloud-pause"),
            "Pause reading aloud",
            &aiden_icons::lucide::PAUSE,
            None,
            Some("Pause reading aloud"),
            move |h, tx| h.read_aloud_pause(tx),
            theme,
        ));
    }
    if ra.phase == ReadAloudPhase::Paused {
        group = group.child(inline_action_button::<H>(
            format!("{key}-read-aloud-stop"),
            "Stop reading aloud",
            &aiden_icons::lucide::SQUARE,
            None,
            Some("Stop reading aloud"),
            move |h, tx| h.read_aloud_stop(tx),
            theme,
        ));
    }
    if !ra.omissions.is_empty() {
        group = group.child(
            text(ra.omissions.join(", "))
                .key(format!("{key}-read-aloud-omissions"))
                .font(theme.ty.mini)
                .color(theme.pal.text3),
        );
    }
    if let Some(err) = &ra.error {
        group = group.child(
            text(err.clone())
                .key(format!("{key}-read-aloud-error"))
                .role("alert")
                .font(theme.ty.mini)
                .color(theme.pal.status(aiden_ui::pal::Tone::Red).ink),
        );
    }
    if active {
        // The sr-only `role="status" aria-live="polite"` region.
        group = group.child(
            rune::el()
                .key(format!("{key}-read-aloud-status"))
                .size(0.0, 0.0)
                .role("status")
                .label(label)
                .live_region(rune::LiveRegion::Polite),
        );
    }
    group
}

/// `MessageActions`: copy, fork, read aloud and the footer on one row after the reply's last row. A
/// streaming reply keeps it laid out but invisible, so a new paragraph never moves it.
///
/// The footer is built after the actions are painted, so its searchable `sr-only` copy takes
/// the next match index in reading order; its visible words are `aria-hidden` in React and are
/// never painted ([`turn_footer_with_find`]).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn message_actions<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    copy_text: &str,
    hidden: bool,
    footer: Option<(&str, &ChatMessage)>,
    fork: Option<&ForkOffer>,
    copied: bool,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    message_actions_with_read_aloud::<H>(host, key, copy_text, hidden, footer, fork, copied, None, theme, find)
}

/// [`message_actions`] with optional Read Aloud controls placed after Copy and Fork.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn message_actions_with_read_aloud<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    copy_text: &str,
    hidden: bool,
    footer: Option<(&str, &ChatMessage)>,
    fork: Option<&ForkOffer>,
    copied: bool,
    read_aloud: Option<&ReadAloudUiState>,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let mut actions = row().key(key.to_owned()).w_full().items_center().gap(2.0);
    if !copy_text.is_empty() {
        actions = actions.child(
            copy_button::<H>(host, &format!("{key}-copy"), copy_text, copied, theme)
                .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0),
        );
    }
    if let Some(offer) = fork {
        actions = actions.child(fork_button::<H>(&format!("{key}-fork"), offer, theme).group_opacity(0.0, 1.0));
    }
    if let Some(ra) = read_aloud {
        actions = actions.child(read_aloud_controls::<H>(host, key, ra, theme));
    }
    actions = crate::chat_find_bar::painted(find, actions);
    if let Some(footer) = footer.and_then(|(footer_key, m)| turn_footer_with_find(host, footer_key, m, theme, find)) {
        actions = actions.child(row().grow(1.0).min_w(0.0).justify_end().pl(12.0).child(footer));
    }
    if hidden {
        actions = actions.opacity(0.0).a11y_hidden().inert();
    }
    actions
}

/// The user's text with web links pressable (`UserMessageContent`).
fn user_text<H: TranscriptHost + 'static>(key: &str, content: &str, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let mut spans = Vec::new();
    let mut links = Vec::new();
    for segment in tokenize_web_links(content) {
        if let WebLinkSegment::Link { href, start, end, .. } = segment {
            spans.push(rune::Span::new(start, end).color(p.accent_text).underline(p.accent_text));
            links.push(rune::Link::new(start..end, href.clone()).href(href));
        }
    }
    let mut body = rune::rich(content.to_owned(), spans)
        .key(key.to_owned())
        .font(theme.ty.regular)
        .color(p.text)
        .wrap_anywhere()
        .selectable(true);
    for link in links {
        body = body.link(link);
    }
    body.on_link(|h: &mut H, href: &str, tx: &mut rune::Tx| {
        if !crate::link_open::open_link(h, href, aiden_browser::link_opener::OpenLinkOptions::default(), tx) {
            h.transcript_effect(TranscriptEffect::OpenLink(href.to_owned()), tx);
        }
    })
}

/// One sent prompt: skill chip, quotes, attachments, the folding bubble, voice and lead-chat marks,
/// and Edit in fork.
pub fn user_message<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    message: &ChatMessage,
    fork: Option<&ForkOffer>,
    show_copy: bool,
    theme: &MarkdownTheme,
) -> El {
    user_message_with_find::<H>(host, key, message, fork, show_copy, theme, None)
}

/// [`user_message`] with Find-in-chat painting over the visible pieces. The skill chip's name
/// and source are painted too: React's chip spans are not `aria-hidden` (only the chip carries
/// an `aria-label`), so `findChatMatches` searches them. The port keeps their words
/// `a11y_hidden` under the chip's label so a reader hears the chip once.
pub fn user_message_with_find<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    message: &ChatMessage,
    fork: Option<&ForkOffer>,
    show_copy: bool,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let painted = |el: El| crate::chat_find_bar::painted(find, el);
    let p = &theme.pal;
    let t = &theme.ty;
    let ui = host.transcript_ui();
    // The model text's leading block of quotes shows as cards; everything else is what was typed.
    let (quotes, content) = extract_leading_text_quotes(message.content.as_str());
    let mut stack = col()
        .key(format!("{key}-user"))
        .max_w(USER_BUBBLE_MAX_W)
        .min_w(0.0)
        .shrink()
        .items_end()
        .gap(8.0)
        .hover_group();
    if let Some(skill) = message.skill.as_ref().and_then(parse_skill_provenance_v1) {
        stack = stack.child(painted(
            row()
                .key(format!("{key}-skill"))
                .label(skill_chip(&skill.name, skill.source))
                .items_center()
                .gap(6.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.status(aiden_ui::pal::Tone::Accent).surface)
                .px(8.0)
                .py(4.0)
                .child(icon(&aiden_icons::marks::AIDEN, 14.0).color(p.accent_text).a11y_hidden())
                .child(
                    text(skill.name.clone())
                        .font(rune::TextStyle { weight: 500.0, ..t.small })
                        .color(p.text)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(text(capitalize(skill.source)).font(t.mini).color(p.text3).a11y_hidden()),
        ));
    }
    if let Some(cards) = crate::quote_cards::quote_cards(host, key, &quotes, theme) {
        stack = stack.child(painted(cards));
    }
    if let Some(chips) = crate::grabbed_chip::user_chips(host, key, message, theme) {
        stack = stack.child(painted(chips));
    }
    if let Some(attachments) = &message.attachments
        && let Some(view) = crate::attachments::view(host, key, attachments, true, None, theme)
    {
        stack = stack.child(painted(view));
    }
    if !content.is_empty() {
        let foldable = user_message_may_fold(content);
        let unfolded = ui.unfolded.contains(key);
        let folded = foldable && !unfolded;
        let body_key = format!("{key}-body");
        let mut body = user_text::<H>(&body_key, content, theme);
        if folded {
            body = body.max_lines(FOLD_LINES);
        }
        body = painted(body);
        let mut bubble = col()
            .key(format!("{key}-bubble"))
            .max_w(USER_BUBBLE_MAX_W)
            .min_w(0.0)
            .shrink()
            .radius(aiden_theme::generated::RADII.dialog)
            .fill(p.control)
            .px(16.0)
            .py(10.0)
            .hover_group()
            .child(body);
        if let Some(sr) = crate::rich_links::user_rich_link_sr_context(&body_key, content) {
            bubble = bubble.child(painted(sr));
        }
        if foldable {
            let toggle_key = key.to_owned();
            let label = if unfolded { SHOW_LESS } else { SHOW_FULL_MESSAGE };
            bubble = bubble.child(
                row().w_full().justify_end().child(
                    Button::<H>::new(format!("{key}-fold"), label)
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::CHEVRON_DOWN)
                        .icon_only()
                        .expanded(unfolded)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| {
                            let ui = h.transcript_ui_mut();
                            if !ui.unfolded.remove(&toggle_key) {
                                ui.unfolded.insert(toggle_key.clone());
                            }
                        })
                        .build(p, t)
                        .help(label)
                        .controls(body_key.clone()),
                ),
            );
        }
        if show_copy {
            let copy_key = format!("{key}-copy");
            let copied = ui.copied.as_ref().is_some_and(|(k, _)| *k == copy_key);
            bubble = bubble.child(
                copy_button::<H>(host, &copy_key, content, copied, theme)
                    .pin(None, Some(6.0), Some(6.0), None)
                    .radius(aiden_theme::generated::RADII.pill)
                    .fill(p.popover.alpha(0.95))
                    .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0),
            );
        }
        stack = stack.child(bubble);
    }
    if message.extra.get("inputSource").and_then(|v| v.as_str()) == Some("voice") {
        stack = stack.child(painted(mark(&format!("{key}-voice"), &aiden_icons::lucide::MIC, BY_VOICE, theme)));
    }
    if message.extra.get("fromLeadChat").and_then(|v| v.as_bool()) == Some(true)
        && let Some(label) = &host.transcript().lead_chat_label
    {
        stack = stack.child(painted(mark(&format!("{key}-lead"), &aiden_icons::lucide::MESSAGES_SQUARE, label, theme)));
    }
    if let Some(offer) = fork {
        stack = stack.child(
            row().gap(2.0).child(fork_button::<H>(&format!("{key}-fork"), offer, theme).group_opacity(0.0, 1.0)),
        );
    }
    row().w_full().justify_end().child(stack)
}

fn mark(key: &str, glyph: &'static aiden_icons::Icon, label: &str, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    row()
        .key(key.to_owned())
        .items_center()
        .gap(4.0)
        .px(4.0)
        .min_w(0.0)
        .child(icon(glyph, 12.0).color(p.text3).a11y_hidden())
        .child(text(label.to_owned()).font(theme.ty.mini).color(p.text3).truncate())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// How a reply's prose is on show.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProseState {
    /// More of it comes: new words fade in.
    pub fading: bool,
    /// Find in chat is open over it, and paints the words it finds.
    pub searched: bool,
}

/// [`assistant_prose`] in the workspace chat, where Find is the transcript's own.
pub fn assistant_text<H: TranscriptHost + 'static>(
    host: &H,
    doc_key: &str,
    scope: &str,
    source: &str,
    fading: bool,
    theme: &MarkdownTheme,
) -> El {
    let state = ProseState { fading, searched: host.transcript_ui().find.open };
    assistant_prose(host, doc_key, scope, source, state, theme)
}

/// A reply's prose (`MessageBubble` for the assistant): chat Markdown with code-block actions,
/// external image consent scoped to `scope`, and links through the host's opener.
pub fn assistant_prose<H: TranscriptHost + 'static>(
    host: &H,
    doc_key: &str,
    scope: &str,
    source: &str,
    ProseState { fading, searched }: ProseState,
    theme: &MarkdownTheme,
) -> El {
    let source = if fading { crate::visuals::holdback_streaming_ui_fence(source) } else { source };
    let ui = host.transcript_ui();
    let previews: BTreeSet<usize> = ui.code_previews.iter().filter(|(k, _)| k == doc_key).map(|(_, i)| *i).collect();
    let copied =
        ui.copied.as_ref().and_then(|(k, _)| k.strip_prefix(&format!("{doc_key}#code-"))?.parse::<usize>().ok());
    let images: Vec<(String, aiden_markdown::ImageView)> = aiden_markdown::images::images(source)
        .into_iter()
        .filter(|img| img.is_external())
        .map(|img| {
            let ui_view = ui.images.get(&(scope.to_owned(), img.src.clone())).map(|_| ui.image_view(scope, &img.src));
            let view = match ui_view {
                Some(v) => v,
                None if host.transcript_image_consented(scope, &img.src) => host.transcript_image(scope, &img.src),
                None => aiden_markdown::ImageView::default(),
            };
            (img.src, view)
        })
        .collect();
    let doc = doc_key.to_owned();
    let image_scope = scope.to_owned();
    let mut md = ChatMarkdown::<H>::new(doc_key.to_owned(), source.to_owned())
        .streaming(fading)
        .searched(searched)
        .previews(previews)
        .copied(copied)
        .images(move |src| images.iter().find(|(s, _)| s == src).map(|(_, v)| v.clone()).unwrap_or_default())
        .svg({
            let draw = host.svg_drawer();
            move |svg| draw(svg)
        });
    if let Some(math) = host.math_typesetter() {
        md = md.math(math);
    }
    let md = md
        .on_event(move |h: &mut H, event, tx| match event {
            MarkdownEvent::OpenLink(url) => {
                if !crate::link_open::open_link(h, &url, aiden_browser::link_opener::OpenLinkOptions::default(), tx) {
                    h.transcript_effect(TranscriptEffect::OpenLink(url), tx);
                }
            }
            MarkdownEvent::LinkContextMenu { url, at } => {
                crate::link_open::open_context_menu_at(h, &url, false, Some(at), tx);
            }
            MarkdownEvent::Copy { block, text } => {
                h.transcript_effect(TranscriptEffect::CopyText(text), tx);
                let now = h.now_ms();
                h.transcript_ui_mut().copied = Some((format!("{doc}#code-{block}"), now));
            }
            MarkdownEvent::TogglePreview(block) => {
                let previews = &mut h.transcript_ui_mut().code_previews;
                if !previews.remove(&(doc.clone(), block)) {
                    previews.insert((doc.clone(), block));
                }
            }
            MarkdownEvent::LoadImage(src) => {
                if h.transcript_ui_mut().press_image(&image_scope, &src) {
                    h.transcript_effect(TranscriptEffect::LoadTranscriptImage(src), tx);
                }
            }
            MarkdownEvent::OpenDiagram { block, source, title, trigger_key } => {
                crate::mermaid::open(
                    h,
                    crate::mermaid::MermaidLightbox { doc_key: doc.clone(), block, title, source, trigger_key },
                );
            }
        })
        .build(theme);
    match crate::rich_links::rich_link_triggers(host, doc_key, source) {
        Some(triggers) => col().w_full().min_w(0.0).child(md).child(triggers),
        None => md,
    }
}

/// Whether a message is the person's.
pub fn is_user(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
}
