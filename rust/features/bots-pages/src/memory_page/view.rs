//! What Memory looks like: a card for each list with how full it is, and the dialogs over the window.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, MenuItem, MenuTone, dialog};
use aiden_ui::pal::Tone;
use rune::{El, InputBudget, Tx, col, el, row, text, text_input};

use super::{
    BotMemoryAction, BotMemoryEntry, BotMemoryPageState, BotMemoryStoreView, BotMemoryTarget, MemoryPageEdits,
    format_thousands, memory_group_title,
};
use crate::panel_fields::{Ask, PanelLook, SelectAccess, ask, failure, group, loading_row, notice, options_menu};

/// The longest memory (`BOT_MEMORY_LIMITS.entryChars`), as JavaScript counts it.
const ENTRY_CHARS: usize = 500;

type OnAction<S> = crate::ActionCallback<S, BotMemoryAction>;

/// What the page shows.
pub struct BotMemoryProps<'a, S> {
    pub state: &'a BotMemoryPageState,
    /// Nothing was read yet.
    pub loading: bool,
    /// It could not be read.
    pub failed: bool,
    /// Which "…" menu is open.
    pub select: SelectAccess<'a, S>,
    pub on_action: &'a OnAction<S>,
}

/// `BotMemoryContent` (`bot-memory-page.tsx`).
pub fn bot_memory_page<S: 'static>(props: &BotMemoryProps<'_, S>, look: PanelLook<'_>) -> El {
    let PanelLook { p, t, .. } = look;
    let state = props.state;
    let act = |action: BotMemoryAction| {
        let on_action = props.on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    };
    let page = col().key("bot-memory-page").w_full().min_w(0.0);
    let forget = |size: Size| {
        Button::new("bot-memory-forget-all", "Forget all")
            .size(size)
            .variant(Variant::Destructive)
            .on_press(act(BotMemoryAction::OpenForgetAll))
            .build(p, t)
    };
    if props.failed {
        let again = Button::new("bot-memory-again", "Try again")
            .icon(&lucide::ROTATE_CCW)
            .size(Size::Small)
            .on_press(act(BotMemoryAction::Reload))
            .build(p, t);
        let why = format!("Aiden couldn’t load {}’s memory.", state.bot_name);
        return page.child(failure("bot-memory-failed", why, again, p, t));
    }
    if props.loading {
        return page.child(group(
            "bot-memory-loading",
            "Memory",
            None,
            vec![loading_row("bot-memory-reading", "Loading memory", p)],
            p,
            t,
        ));
    }
    if !state.view.readable {
        let red = p.status(Tone::Red);
        let why = format!("Its files may be damaged. Choose Forget all to start {}’s memory fresh.", state.bot_name);
        return page.child(
            col()
                .key("bot-memory-unreadable")
                .role("alert")
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .padding(12.0)
                .radius(RADII.card)
                .fill(red.surface)
                .child(
                    col()
                        .gap(2.0)
                        .child(text("Memory couldn’t be read").font(t.small_strong).color(red.ink).wrap())
                        .child(text(why).font(t.small).color(p.text2).wrap()),
                )
                .child(row().child(forget(Size::Small))),
        );
    }
    let view = &state.view;
    let page = page.child(memory_group(props, BotMemoryTarget::User, &view.user, look)).child(memory_group(
        props,
        BotMemoryTarget::Memory,
        &view.memory,
        look,
    ));
    if view.user.entries.is_empty() && view.memory.entries.is_empty() {
        return page;
    }
    page.child(row().w_full().justify_center().child(forget(Size::default())))
}

fn memory_group<S: 'static>(
    props: &BotMemoryProps<'_, S>,
    target: BotMemoryTarget,
    store: &BotMemoryStoreView,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let name = props.state.bot_name.as_str();
    let title = memory_group_title(target, name);
    let id = match target {
        BotMemoryTarget::User => "user",
        BotMemoryTarget::Memory => "notes",
    };
    let note = |key: &str, words: String| {
        let words = text(words).key(format!("{key}-{id}")).font(t.small).color(p.text2).wrap();
        col().w_full().min_w(0.0).px(SETTINGS.row_inset).py(12.0).child(words)
    };
    let entries = props.state.visible_entries(target);
    let mut rows = Vec::new();
    if entries.is_empty() {
        rows.push(note(
            "mem-empty",
            match target {
                BotMemoryTarget::User => {
                    format!("Nothing yet. Tell {name} something to remember, like “I’m vegetarian.”")
                }
                BotMemoryTarget::Memory => format!("Nothing yet. {name} keeps notes here as it helps you."),
            },
        ));
    } else {
        let last = entries.len() - 1;
        let list = col().key(format!("mem-list-{id}")).role("list").label(title.clone()).w_full().min_w(0.0);
        rows.push(list.children(entries.into_iter().enumerate().map(|(index, entry)| {
            let line = memory_row(props, target, entry, look);
            if index == last {
                return line;
            }
            let inset = Some(SETTINGS.row_inset);
            line.child(el().pin(inset, None, inset, Some(0.0)).h(1.0).fill(p.separator))
        })));
    }
    if store.over_budget {
        let words = format!("This is over its limit. {name} can’t save more here until something is removed.");
        rows.push(note("mem-over", words));
    }
    rows.push(usage_meter(&format!("meter-{id}"), &title, store, look));
    group(&format!("mem-group-{id}"), &title, None, rows, p, t).mb(20.0)
}

fn memory_row<S: 'static>(
    props: &BotMemoryProps<'_, S>,
    target: BotMemoryTarget,
    entry: &BotMemoryEntry,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let words = format!("mem-text-{}", entry.id);
    let (chosen, on_action) = (entry.clone(), props.on_action.clone());
    let menu = options_menu(
        &format!("mem-more-{}", entry.id),
        "Memory options",
        vec![MenuItem::new("edit", "Edit"), MenuItem::new("delete", "Delete").tone(MenuTone::StatusRed)],
        props.select,
        Rc::new(move |s: &mut S, id: &str| {
            let entry = chosen.clone();
            on_action(
                s,
                if id == "edit" {
                    BotMemoryAction::OpenEdit { target, entry }
                } else {
                    BotMemoryAction::StageDelete { target, entry }
                },
            );
        }),
        look,
    );
    row()
        .key(format!("mem-item-{}", entry.id))
        .role("listitem")
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(12.0)
        .pl(SETTINGS.row_inset)
        .pr(8.0)
        .py(10.0)
        .child(
            text(entry.text.clone())
                .key(words)
                .font(t.regular)
                .color(p.text)
                .wrap()
                .selectable(true)
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .py(4.0),
        )
        .child(menu)
}

/// How much of a list's room is used (`UsageMeter`).
fn usage_meter(key: &str, title: &str, store: &BotMemoryStoreView, PanelLook { p, t, .. }: PanelLook<'_>) -> El {
    let used = if store.limit_chars == 0 { 0.0 } else { store.used_chars as f64 / store.limit_chars as f64 };
    let percent = (used * 100.0).round().min(100.0);
    let words = format!("{} of {} characters", format_thousands(store.used_chars), format_thousands(store.limit_chars));
    let now = store.used_chars.min(store.limit_chars) as f64;
    let bar = el()
        .key(key.to_owned())
        .role("meter")
        .label(format!("{title} space used"))
        .a11y_value(words)
        .range_value(now, 0.0, store.limit_chars as f64)
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .h(4.0)
        .radius(RADII.pill)
        .fill(p.control)
        .clip_rounded(RADII.pill)
        .child(el().h(4.0).w_frac((percent / 100.0) as f32).radius(RADII.pill).fill(p.text3));
    row().w_full().min_w(0.0).items_center().gap(12.0).px(SETTINGS.row_inset).py(12.0).child(bar).child(
        text(format!("{percent}% full")).font(t.small.features(aiden_ui::typo::TABULAR)).color(p.text3).a11y_hidden(),
    )
}

/// The editor of one memory, or "Forget everything?", over the window.
pub fn bot_memory_dialog<S: 'static>(
    state: &BotMemoryPageState,
    (edits, access): (&MemoryPageEdits, fn(&mut S) -> &mut MemoryPageEdits),
    busy: bool,
    viewport: (f32, f32),
    on_action: &OnAction<S>,
    look: PanelLook<'_>,
) -> Option<El> {
    if state.confirm_forget_all {
        let (cancel, confirm) = (on_action.clone(), on_action.clone());
        return Some(ask(
            Ask {
                key: "bot-memory-forget-dialog",
                buttons: "bot-memory-forget",
                title: &format!("Forget everything {} remembers?", state.bot_name),
                description: "This can’t be undone.",
                confirm: "Forget all",
                destructive: true,
                busy,
                opener: Some("bot-memory-forget-all".to_owned()),
                viewport,
            },
            move |s: &mut S| cancel(s, BotMemoryAction::CancelForgetAll),
            move |s: &mut S| confirm(s, BotMemoryAction::ConfirmForgetAll),
            look,
        ));
    }
    let editor = state.edit_dialog.as_ref()?;
    let PanelLook { m, p, t } = look;
    let saved = match editor.target {
        BotMemoryTarget::User => &state.view.user,
        BotMemoryTarget::Memory => &state.view.memory,
    };
    let saved = saved.entries.iter().find(|entry| entry.id == editor.entry_id).map(|entry| entry.text.as_str());
    let on_change = on_action.clone();
    let input = text_input(&edits.draft, t.regular)
        .key("bot-memory-edit-input")
        .label("Memory")
        .placeholder("Memory", p.text2)
        .caret(p.text, p.list_selection)
        .autofocus()
        .disabled(busy)
        // `maxLength` counts UTF-16 units.
        .input_budget(InputBudget::utf16_user(ENTRY_CHARS))
        .on_edit(move |s: &mut S| &mut access(s).draft)
        .on_input_change(move |s: &mut S, _: &mut Tx| {
            let draft = access(s).draft.text.clone();
            on_change(s, BotMemoryAction::ChangeDraft(draft));
        });
    let count = format!("{} / {ENTRY_CHARS}", editor.draft.encode_utf16().count());
    let mut body =
        col().w_full().min_w(0.0).gap(8.0).child(crate::panel_fields::entry(input, 4.0, p, t).min_h(112.0)).child(
            row()
                .w_full()
                .justify_end()
                .child(text(count).font(t.small.features(aiden_ui::typo::TABULAR)).color(p.text3)),
        );
    if let Some(error) = &editor.error {
        body = body.child(notice("bot-memory-edit-error", error.clone(), true, p, t));
    }
    let mut shell = DialogState::new();
    shell.busy = busy;
    shell.opener = Some(format!("mem-more-{}", editor.entry_id));
    let press = |action: BotMemoryAction| {
        let on_action = on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    };
    let button = |key: &str, label: &str, variant: Variant, action: BotMemoryAction| {
        Button::new(key, label).variant(variant).on_press(press(action))
    };
    let footer = row()
        .gap(8.0)
        .child(
            button("bot-memory-edit-cancel", "Cancel", Variant::Filled, BotMemoryAction::CloseEdit)
                .disabled(busy)
                .build(p, t),
        )
        .child(
            button(
                "bot-memory-edit-save",
                if busy { "Saving…" } else { "Save" },
                Variant::Accent,
                BotMemoryAction::SaveEdit,
            )
            .disabled(busy || !editor.changed(saved))
            .build(p, t),
        );
    Some(dialog(
        DialogFrame {
            key: "bot-memory-edit-dialog",
            title: "Edit memory",
            description: Some(&memory_group_title(editor.target, &state.bot_name)),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &shell,
        body,
        Some(footer),
        press(BotMemoryAction::CloseEdit),
        m,
        p,
        t,
    ))
}
