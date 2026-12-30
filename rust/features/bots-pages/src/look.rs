//! How a Bot's chat looks, shared by this computer's Bots (`renderer/main/bots/bot-chat-pane.tsx`)
//! and a paired computer's (`remote-bot-chat-view.tsx`): the centred column, own messages in
//! bubbles on the right, the Bot's as plain text on the left, quiet centred lines, and the shared
//! message box with its round Send and Stop.

use std::rc::Rc;

use crate::chat_pane::BotVoiceInputState;
use crate::turns::{BotPeerDirection, BotPeerMessageKind};
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{ActivityMark, MarkProps, view as activity_mark_view};
use aiden_ui::components::bot_cards::{popup_menu, popup_menu_row};
use aiden_ui::components::button::{Button, Size, Variant, look};
use aiden_ui::components::overlay::DialogSize;
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{Align, Color, El, HasPopup, Icon, Key, KeyEvent, ScrollPos, Side, Tx, col, el, icon, row, text};

pub(crate) mod asks;
pub(crate) mod question;

/// `.aiden-dock-inset.chat-content-column`: 832 px at most, 96 px of it at each side.
pub(crate) const COLUMN: f32 = 640.0;
/// The column's gutter in a narrow window (`clamp(1rem, …, 6rem)`).
pub(crate) const GUTTER: f32 = 16.0;

/// The Bot's face for a card; `true` asks for the large one.
pub type FaceView = Rc<dyn Fn(bool) -> El>;
/// Draws a reply's Markdown under a key.
pub type ProseView<'a> = Rc<dyn Fn(&str, &str) -> El + 'a>;

/// One row of the chat's column.
pub(crate) fn in_column(content: El) -> El {
    content.w_full().min_w(0.0).max_w(COLUMN)
}

/// Read out, never seen (`sr-only`).
pub(crate) fn sr_only(line: El) -> El {
    line.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

pub(crate) fn words(s: impl Into<String>, font: rune::TextStyle, ink: rune::Color) -> El {
    text(s.into()).font(font).color(ink)
}

/// `SafeMessageBubble role="user"`: a filled bubble no wider than 80 % of the column. `faded` is a
/// message the Bot has yet to take.
pub(crate) fn own_bubble(content: El, faded: bool, p: &Pal) -> El {
    let fill = if faded { p.control.alpha(p.control.a * 0.55) } else { p.control };
    col()
        .min_w(0.0)
        .max_w(COLUMN * 0.8)
        .radius(RADII.dialog)
        .fill(fill)
        .px(16.0)
        .py(10.0)
        .child(content.min_w(0.0).wrap())
}

/// A line of the conversation that nobody said: centred, small and quiet.
pub(crate) fn quiet_note(key: impl Into<String>, line: &str, p: &Pal, t: &Type) -> El {
    row()
        .key(key.into())
        .role("note")
        .w_full()
        .justify_center()
        .py(4.0)
        .child(words(line, t.small, p.text3).min_w(0.0).wrap().align(Align::Center))
}

/// `ReceiptLine` with at most one action after its middle dot.
pub(crate) fn receipt(
    key: impl Into<String>,
    mark: Option<(&'static Icon, Color)>,
    line: &str,
    action: Option<El>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut out = row().key(key.into()).w_full().flex_wrap().items_center().justify_center().gap(6.0).py(4.0);
    if let Some((glyph, ink)) = mark {
        out = out.child(icon(glyph, 14.0).color(ink).a11y_hidden());
    }
    out = out.child(words(line, t.small, p.text3).min_w(0.0).wrap());
    match action {
        Some(action) => out.child(words("·", t.small, p.text3).a11y_hidden()).child(action),
        None => out,
    }
}

/// The small plain button of a receipt or of a message that waits (`h-6 px-2`, in small text).
pub(crate) fn receipt_button<S: 'static>(button: Button<S>, label: &str, p: &Pal, t: &Type) -> El {
    let ink = look(p, Variant::Transparent, false).ink;
    button
        .variant(Variant::Transparent)
        .size(Size::Small)
        .content(words(label, t.small, ink).nowrap())
        .build(p, t)
        .min_h(24.0)
        .px(8.0)
        .py(0.0)
}

/// A quiet line at the start of the column with one link after it.
pub(crate) fn link_note(key: String, line: &str, link: Option<El>, p: &Pal, t: &Type) -> El {
    row()
        .key(key)
        .role("note")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(words(line, t.small, p.text2).min_w(0.0).wrap())
        .children(link)
}

/// "Request to Scout": a message between two Bots.
pub(crate) fn exchange_line(kind: &BotPeerMessageKind, direction: &BotPeerDirection, peer: &str) -> String {
    let kind = match kind {
        BotPeerMessageKind::Result => "Exchange update",
        BotPeerMessageKind::Fyi => "FYI",
        BotPeerMessageKind::Request => "Request",
        BotPeerMessageKind::Question => "Question",
        BotPeerMessageKind::Status => "Status",
    };
    format!("{kind} {} {peer}", if direction == &BotPeerDirection::Sent { "to" } else { "from" })
}

/// A shared picture, no larger than 320 by 240.
pub(crate) fn picture(key: String, name: &str, image: &rune::Image) -> El {
    let picture = el().key(key).role("img").label(name.to_owned()).squircle(RADII.card).pixels(image.pixels());
    let Some([w, h]) = image.size() else { return picture.size(160.0, 120.0) };
    let (w, h) = ((w as f32).max(1.0), (h as f32).max(1.0));
    let scale = (320.0 / w).min(240.0 / h).min(1.0);
    picture.w(w * scale).h(h * scale)
}

/// A shared picture that is not here: its name on a quiet tile.
pub(crate) fn picture_tile(key: String, name: &str, line: &str, p: &Pal, t: &Type) -> El {
    row()
        .key(key)
        .role("img")
        .label(name.to_owned())
        .min_w(0.0)
        .max_w(320.0)
        .items_center()
        .gap(6.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(p.well)
        .child(icon(&aiden_icons::lucide::IMAGE, 16.0).color(p.text2).a11y_hidden())
        .child(words(line, t.small, p.text2).min_w(0.0).truncate())
}

/// Who a message is from, which decides its side.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Author {
    Own,
    Bot,
}

/// The keys and words of one message's Copy and Reply menu.
pub(crate) struct MessageMenu<S> {
    /// The message's row.
    pub(crate) row_key: String,
    pub(crate) trigger_key: String,
    pub(crate) menu_key: String,
    pub(crate) copy_key: String,
    pub(crate) reply_key: String,
    /// "You" or the Bot's name.
    pub(crate) from: String,
    pub(crate) open: bool,
    pub(crate) set_open: crate::ActionCallback<S, bool>,
    pub(crate) copy: Rc<dyn Fn(&mut S)>,
    /// Missing where this device can't write to the Bot.
    pub(crate) reply: Option<crate::ActionCallback<S, ()>>,
}

/// `BotMessageActions`: the message, and at its other side a ••• that shows on hover and keyboard
/// focus. A secondary press anywhere on the message opens the same menu.
pub(crate) fn message_row<S: 'static>(menu: MessageMenu<S>, side: Author, content: El, p: &Pal, t: &Type) -> El {
    let MessageMenu { row_key, trigger_key, menu_key, copy_key, reply_key, from, open, set_open, copy, reply } = menu;
    let opens = set_open.clone();
    let by_key = set_open.clone();
    let trigger = Button::<S>::new(trigger_key.clone(), "Message actions")
        .aria_label(format!("Message actions for {from}’s message"))
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .expanded(open)
        .on_press(move |s: &mut S, _tx: &mut Tx| opens(s, !open))
        .build(p, t)
        .has_popup(HasPopup::Menu)
        .group_opacity(if open { 1.0 } else { 0.0 }, 1.0)
        .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
            let asked = ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift);
            if asked {
                by_key(s, true);
            }
            asked
        });
    let content = match side {
        Author::Own => row().grow(1.0).min_w(0.0).justify_end().child(content),
        Author::Bot => col().grow(1.0).min_w(0.0).child(content),
    };
    let secondary = set_open.clone();
    let mut out = row()
        .key(row_key)
        .role("group")
        .label(format!("{from}’s message"))
        .hover_group()
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(4.0)
        .on_secondary_press(move |s: &mut S, _press, _tx: &mut Tx| secondary(s, true));
    out = match side {
        Author::Own => out.child(trigger).child(content),
        Author::Bot => out.child(content).child(trigger),
    };
    if !open {
        return out;
    }
    let close = set_open;
    let mut list = col().key(menu_key).role("menu").label("Message actions").child(popup_menu_row(
        copy_key,
        "Copy",
        None,
        false,
        p,
        t,
        move |s: &mut S, _tx| copy(s),
    ));
    if let Some(reply) = reply {
        list = list.child(popup_menu_row(reply_key, "Reply", None, false, p, t, move |s: &mut S, _tx| reply(s, ())));
    }
    let align = if side == Author::Own { Align::End } else { Align::Start };
    out.child(popup_menu(list, &trigger_key, Side::Bottom, align, p, move |s: &mut S| close(s, false)))
}

/// `BotStatusLine`: the activity's mark, its word and how long it has run. What the step is about
/// shows on hover and keyboard focus.
#[allow(clippy::too_many_arguments, reason = "the parts of one line")]
pub(crate) fn status_line(
    key: &str,
    speech: String,
    phase: &str,
    word: &str,
    detail: Option<String>,
    elapsed: Option<String>,
    moves: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let follows = detail.is_some();
    let resting = matches!(phase, "waiting" | "stopping");
    let mark = MarkProps { mark: phase_mark(phase), size: 20.0, active: !resting && moves, level: None };
    let mut line = row()
        .key(key.to_owned())
        .role("group")
        .label(speech)
        .hover_group()
        .button_shape()
        .focusable(follows)
        .min_h(24.0)
        .min_w(0.0)
        .max_w_full()
        .items_center()
        .gap(8.0)
        .child(activity_mark_view(mark, p.text, !moves, 0.0))
        .child(words(word, t.small, p.text2).nowrap());
    if let Some(elapsed) = elapsed {
        line = line.child(words(format!("· {elapsed}"), t.small, p.text3).nowrap().ml(-4.0));
    }
    if let Some(detail) = detail {
        let detail = words(format!("· {detail}"), t.small, p.text3).truncate().min_w(0.0).ml(-4.0);
        line = line.child(detail.group_opacity(0.0, 1.0));
    }
    row().w_full().min_w(0.0).child(line)
}

/// The phase's mark (`PHASES` in `renderer/shared/bot-activity.ts`).
fn phase_mark(phase: &str) -> ActivityMark {
    match phase {
        "thinking" | "routine" => ActivityMark::TriStep,
        "writing" | "remembering" => ActivityMark::Compose,
        "reading" | "searching" | "photo" => ActivityMark::ScanGrid,
        "waiting" => ActivityMark::Glance,
        "preparing" | "tidying" | "stopping" | "resuming" | "reconnecting" => ActivityMark::Bounce,
        _ => ActivityMark::QuadShuffle,
    }
}

/// The three pulses a chat shows while it loads (`BotChatSkeleton`).
pub(crate) fn skeleton(key: &str, p: &Pal) -> El {
    let pulse = |w: f32, h: f32| pulsing(el().w(w).h(h).max_w_full().squircle(RADII.card).fill(p.well));
    col().key(key.to_owned()).role("status").label("Loading chat").w_full().items_center().px(GUTTER).py(24.0).child(
        in_column(col())
            .gap(16.0)
            .child(row().w_full().justify_end().child(pulse(192.0, 36.0)))
            .child(pulse(288.0, 64.0))
            .child(row().w_full().justify_end().child(pulse(144.0, 36.0))),
    )
}

/// A page state in the chat's place: a title, one line, and one way on. It stands below the
/// header, where the Electron app shows it.
pub(crate) fn page(content: El) -> El {
    col().w_full().grow(1.0).min_h(0.0).items_center().px(GUTTER).child(content)
}

/// `Composer`'s shell (`composer-shell`): the message box over its footer, `leading` at the start
/// and `trailing` at the end.
pub(crate) struct ComposerShell {
    pub(crate) input: El,
    /// Attached files, over the words.
    pub(crate) attachments: Option<El>,
    /// Why nothing can be sent now.
    pub(crate) status: Option<El>,
    pub(crate) leading: Vec<El>,
    pub(crate) trailing: Vec<El>,
}

/// Puts the shell's look on `card`, which already has its key and its handlers.
pub(crate) fn composer_shell(card: El, actions_key: &str, shell: ComposerShell, p: &Pal) -> El {
    let ComposerShell { input, attachments, status, leading, trailing } = shell;
    let input = input.w_full().min_w(0.0).min_h(64.0).max_h(192.0).px(6.0).py(8.0);
    let mut card = card.w_full().min_w(0.0).padding(10.0).squircle(RADII.composer).fill(p.popover);
    for shadow in p.elevation.composer {
        card = card.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    card.children(attachments).child(input).children(status.map(|status| status.px(6.0).pb(4.0))).child(
        row()
            .key(actions_key.to_owned())
            .w_full()
            .mt(6.0)
            .gap(6.0)
            .items_center()
            .children(leading)
            .child(el().grow(1.0))
            .children(trailing),
    )
}

/// The round Send (`ArrowUp`).
pub(crate) fn send_button<S: 'static>(key: &str) -> Button<S> {
    Button::<S>::new(key, "Send message")
        .icon(&aiden_icons::lucide::ARROW_UP)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Accent)
}

/// The microphone beside Send: starts dictation into the message box, and stops it.
pub(crate) fn voice_button<S: 'static>(
    key: &str,
    state: BotVoiceInputState,
    blocked: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let (label, variant, disabled) = match state {
        BotVoiceInputState::Idle => ("Start voice input", Variant::Transparent, blocked),
        BotVoiceInputState::Recording => ("Stop voice input", Variant::Accent, blocked),
        BotVoiceInputState::Transcribing => ("Transcribing voice…", Variant::Filled, true),
    };
    Button::<S>::new(key, label)
        .icon(&aiden_icons::lucide::MIC)
        .icon_only()
        .size(Size::Small)
        .variant(variant)
        .disabled(disabled)
        .on_press(on_press)
        .build(p, t)
}

/// The message box's Stop: a filled square on a round button.
pub(crate) fn stop_button<S: 'static>(
    key: &str,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let ink = look(p, Variant::Filled, false).ink;
    Button::<S>::new(key, "Stop generating")
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Filled)
        .on_press(on_press)
        .build(p, t)
        // `<Square className="fill-current" />`, as the workspace chat's composer draws it.
        .child(el().w(40.0 / 3.0).h(40.0 / 3.0).radius(2.0).fill(ink).a11y_hidden())
        .help("Stop generating (Esc from an empty message)")
}

/// The labelled Stop under a card that took the message box's place (`stopRow`).
pub(crate) fn stop_row<S: 'static>(key: &str, on_press: impl Fn(&mut S, &mut Tx) + 'static, p: &Pal, t: &Type) -> El {
    let stop = Button::<S>::new(key, "Stop")
        .icon(&aiden_icons::lucide::SQUARE)
        .size(Size::Small)
        .variant(Variant::Filled)
        .on_press(on_press)
        .build(p, t);
    row().w_full().justify_end().pt(8.0).pb(16.0).child(stop)
}

/// The paperclip menu's place: a plain plus at the start of the message box's footer.
pub(crate) fn attach_button<S: 'static>(
    key: &str,
    disabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, "Attach files or images")
        .icon(&aiden_icons::lucide::PLUS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .disabled(disabled)
        .on_press(on_press)
        .build(p, t)
}

/// The files that go with the next message, over its words, with what a screen reader says of them.
pub(crate) fn attachment_strip(key: &str, count: usize, chips: Vec<El>, p: &Pal, t: &Type) -> El {
    let line = if count == 1 { "1 attachment is ready.".to_owned() } else { format!("{count} attachments are ready.") };
    let mut line = words(line, t.small, p.text2).role("status");
    if chips.is_empty() {
        return row().key(key.to_owned()).w_full().px(6.0).pb(6.0).child(line);
    }
    line = line.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0);
    row()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .pb(6.0)
        .gap(8.0)
        .flex_wrap()
        .items_center()
        .children(chips)
        .child(line)
}

/// One attached file: its small picture or a page, its name and its remove button.
pub(crate) fn attachment_chip<S: 'static>(
    (key, remove_key): (String, String),
    name: &str,
    picture: Option<&rune::Image>,
    on_remove: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mark = match picture {
        Some(image) => el()
            .size(28.0, 28.0)
            .radius(4.0)
            .clip_rounded(4.0)
            .role("img")
            .label(name.to_owned())
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fill),
        None => icon(&aiden_icons::lucide::FILE_TEXT, 16.0).color(p.text3).a11y_hidden(),
    };
    let remove = Button::<S>::new(remove_key, format!("Remove {name}"))
        .icon(&aiden_icons::lucide::X)
        .icon_only()
        .icon_size(14.0)
        .variant(Variant::Transparent)
        .on_press(on_remove)
        .build(p, t)
        .size(40.0, 40.0);
    row()
        .key(key)
        .min_w(0.0)
        .min_h(40.0)
        .items_center()
        .gap(8.0)
        .pl(8.0)
        .button_shape()
        .fill(p.control)
        .child(mark)
        .child(words(name, t.small, p.text).min_w(0.0).max_w(160.0).truncate())
        .child(remove)
}

/// How far from its end a conversation is before the way back shows, at rest and while the Bot
/// writes (`shouldOfferJumpToBottom` in `renderer/lib/scroll-follow.ts:245`).
const JUMP_DISTANCE: (f32, f32) = (80.0, 160.0);

/// Watches the conversation's place, and says when it leaves its end or comes back to it.
pub(crate) fn watch_end<S: 'static>(
    transcript: El,
    away: bool,
    streaming: bool,
    changed: impl Fn(&mut S, bool) + 'static,
) -> El {
    let far = if streaming { JUMP_DISTANCE.1 } else { JUMP_DISTANCE.0 };
    transcript.on_scroll_offset_state(move |s: &mut S, at: ScrollPos, tx: &mut Tx| {
        let now = at.max[1] - at.offset[1] > far;
        if now == away {
            tx.live_only();
        } else {
            changed(s, now);
        }
    })
}

/// `ScrollToBottomButton`, floating over the end of the transcript.
pub(crate) fn jump_button<S: 'static>(
    key: &str,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut jump = Button::<S>::new(key, "Scroll to bottom")
        .variant(Variant::Filled)
        .size(Size::Medium)
        .icon(&aiden_icons::lucide::ARROW_DOWN_TO_LINE)
        .icon_only()
        .on_press(on_press)
        .build(p, t)
        .help("Scroll to bottom")
        .fill(p.popover.alpha(0.95))
        .hover_fill(p.popover);
    for shadow in p.elevation.popover {
        jump = jump.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    row().pin(Some(0.0), None, Some(0.0), Some(8.0)).justify_center().child(jump)
}

/// The chat's short notices, floating over the end of the page.
pub(crate) fn toasts(key: &str, items: Vec<El>, p: &Pal) -> El {
    let mut stack = col().key(key.to_owned()).items_end().gap(8.0);
    for item in items {
        let mut card = item.max_w(360.0).items_center().px(12.0).py(8.0).radius(RADII.card).fill(p.popover);
        for shadow in p.elevation.popover {
            card = card.box_shadow(aiden_ui::pal::to_shadow(shadow));
        }
        stack = stack.child(card);
    }
    stack.pin(None, Some(8.0), Some(12.0), None).paint_order(2)
}

/// `AlertDialog` over the chat: a question that has to be answered before anything goes on.
pub(crate) fn consent_dialog<S: 'static>(
    key: &str,
    title: String,
    line: &str,
    actions: Vec<El>,
    close: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut card = col()
        .key(key.to_owned())
        .role("alertdialog")
        .label(title.clone())
        .w_full()
        .max_w(DialogSize::Default.width(f32::INFINITY))
        .radius(RADII.dialog)
        .fill(p.popover)
        .px(24.0)
        .py(20.0)
        .modal_tx(false, close)
        .child(words(title, t.heading2, p.text).role("heading").level(2).wrap())
        .child(words(line, t.regular, p.text2).mt(8.0).wrap())
        .child(row().w_full().mt(20.0).gap(8.0).justify_end().children(actions));
    for shadow in p.elevation.modal {
        card = card.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).items_center().justify_center().px(GUTTER).raise().child(card)
}
