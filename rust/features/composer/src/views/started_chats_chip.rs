//! The lead chat's chip for the chats it started (`renderer/components/started-chats-chip.tsx`).
//!
//! Renders `"N chat(s) working"` / `"N started chat(s)"`, opening a `"Started chats"` popover
//! listing each started chat's state, Open and Stop buttons, and Stop all at the bottom.

use std::collections::HashSet;

use aiden_icons::lucide;
use aiden_shared::child_chats::{
    StartedChatOutcome, StartedChatState, StartedChatView, started_chat_status, started_chat_working,
    started_chats_chip_label,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Align, El, Key, ScrollSpec, Side, Tx, col, el, row, text};

pub const STARTED_CHATS_CHIP_KEY: &str = "started-chats-chip";
pub const STARTED_CHATS_POPOVER_KEY: &str = "started-chats-popover";

#[derive(Debug, Clone, Default)]
pub struct StartedChatsChipState {
    pub popover_open: bool,
    pub stopping: HashSet<String>,
}

impl StartedChatsChipState {
    /// A Stop request settled (`finally` in `started-chats-chip.tsx`): its rows leave
    /// "Stopping…", whether it worked or failed. Empty `ids` settles a Stop all.
    pub fn stop_settled(&mut self, ids: &[String]) {
        if ids.is_empty() {
            self.stopping.clear();
        } else {
            for id in ids {
                self.stopping.remove(id);
            }
        }
    }
}

pub trait StartedChatsChipHost: Sized {
    fn started_chats_views(&self) -> &[StartedChatView];
    fn started_chats_chip_state(&self) -> &StartedChatsChipState;
    fn started_chats_chip_state_mut(&mut self) -> &mut StartedChatsChipState;
    fn open_started_chat(&mut self, chat_id: &str, tx: &mut Tx);
    fn stop_started_chat(&mut self, chat_id: &str, tx: &mut Tx);
    fn stop_all_started_chats(&mut self, tx: &mut Tx);
}

fn needs_person(view: &StartedChatView) -> bool {
    !view.took_over && matches!(view.state, StartedChatState::WaitingForApproval | StartedChatState::WaitingForInput)
}

fn dot_color(view: &StartedChatView, p: &Pal) -> rune::Color {
    if needs_person(view) {
        return p.status(Tone::Warning).ink;
    }
    if view.took_over {
        return p.text4;
    }
    match view.state {
        StartedChatState::Running => p.accent,
        StartedChatState::Done => {
            if view.outcome == Some(StartedChatOutcome::Stopped) {
                p.text4
            } else {
                p.status(Tone::Green).ink
            }
        }
        StartedChatState::Failed => p.status(Tone::Red).ink,
        _ => p.text4,
    }
}

/// The chip and its popover; returns `None` while the chat started none.
pub fn started_chats_chip<H: StartedChatsChipHost + 'static>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    let views = host.started_chats_views();
    if views.is_empty() {
        return None;
    }
    let state = host.started_chats_chip_state();
    let label = started_chats_chip_label(views);
    let waiting = views.iter().filter(|v| needs_person(v)).count();
    let aria_label = if waiting > 0 {
        let verb = if waiting == 1 { "needs" } else { "need" };
        format!("{label}, {waiting} {verb} you")
    } else {
        label.clone()
    };
    let icon_color = if waiting > 0 { p.status(Tone::Warning).ink } else { p.text2 };

    let trigger = Button::<H>::new(STARTED_CHATS_CHIP_KEY, label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::MESSAGES_SQUARE)
        .gap(6.0)
        .padding(8.0)
        .tint(icon_color)
        .aria_label(aria_label)
        .on_press(|s: &mut H, _| {
            let st = s.started_chats_chip_state_mut();
            st.popover_open = !st.popover_open;
        })
        .build(p, t);

    let mut wrap = el().key("composer-started-chats-wrap").child(trigger);
    if state.popover_open {
        wrap = wrap.child(popover(host, p, t));
    }
    Some(row().key("composer-started-chats").items_center().child(wrap))
}

fn popover<H: StartedChatsChipHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let views = host.started_chats_views();
    let state = host.started_chats_chip_state();
    let working_ids: Vec<String> = views
        .iter()
        .filter(|v| started_chat_working(v) && !v.took_over && !state.stopping.contains(&v.chat_id))
        .map(|v| v.chat_id.clone())
        .collect();

    let mut list =
        col().key("started-chats-list").role("list").px(6.0).pb(8.0).max_h(320.0).scroll(ScrollSpec::default());

    for view in views {
        let is_stopping = state.stopping.contains(&view.chat_id);
        let can_stop = started_chat_working(view) && !view.took_over && !is_stopping;
        let status = if is_stopping { "Stopping…".to_owned() } else { started_chat_status(view) };
        let open_id = view.chat_id.clone();
        let open_btn = Button::<H>::new(format!("started-chat-open-{}", view.chat_id), "Open")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .padding(8.0)
            .aria_label(format!("Open “{}”", view.title))
            .on_press(move |s: &mut H, tx| {
                s.started_chats_chip_state_mut().popover_open = false;
                s.open_started_chat(&open_id, tx);
            })
            .build(p, t);

        let mut item = row()
            .key(format!("started-chat-row-{}", view.chat_id))
            .role("listitem")
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .radius(RADII.control)
            .px(8.0)
            .py(6.0)
            .child(el().w(6.0).h(6.0).radius(3.0).fill(dot_color(view, p)).a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(view.title.clone()).font(t.small_strong).color(p.text).truncate())
                    .child(text(status).font(t.small).color(p.text3).truncate()),
            )
            .child(open_btn);

        if can_stop {
            let stop_id = view.chat_id.clone();
            let stop_btn = Button::<H>::new(format!("started-chat-stop-{}", view.chat_id), "Stop")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .padding(8.0)
                .aria_label(format!("Stop “{}”", view.title))
                .on_press(move |s: &mut H, tx| {
                    s.started_chats_chip_state_mut().stopping.insert(stop_id.clone());
                    s.stop_started_chat(&stop_id, tx);
                })
                .build(p, t);
            item = item.child(stop_btn);
        }

        list = list.child(item);
    }

    let mut footer =
        row().items_center().justify_between().gap(8.0).px(12.0).py(6.0).child(
            text("This chat hears back when each one finishes.").font(t.small).color(p.text3).min_w(0.0).grow(1.0),
        );

    if !working_ids.is_empty() {
        let stop_all_ids = working_ids;
        let stop_all_btn = Button::<H>::new("started-chats-stop-all", "Stop all")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .padding(8.0)
            .on_press(move |s: &mut H, tx| {
                let st = s.started_chats_chip_state_mut();
                for id in &stop_all_ids {
                    st.stopping.insert(id.clone());
                }
                s.stop_all_started_chats(tx);
            })
            .build(p, t);
        footer = footer.child(stop_all_btn);
    }

    let mut pop = col()
        .key(STARTED_CHATS_POPOVER_KEY)
        .role("dialog")
        .label("Started chats")
        .w(352.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(STARTED_CHATS_CHIP_KEY, Side::Top, Align::Start, 8.0)
        .raise()
        .on_key(|s: &mut H, ev, _| {
            if ev.key == Key::Escape {
                s.started_chats_chip_state_mut().popover_open = false;
                return true;
            }
            false
        })
        .child(
            row()
                .px(12.0)
                .pt(10.0)
                .pb(4.0)
                .child(text("Started chats").role("heading").font(t.small_strong).color(p.text2)),
        )
        .child(list)
        .child(el().h(1.0).w_full().fill(p.separator))
        .child(footer);

    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        pop = pop.box_shadow(shadow);
    }
    pop
}
