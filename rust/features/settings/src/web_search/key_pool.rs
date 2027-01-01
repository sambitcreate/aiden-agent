//! Web Search API-key pool editor (`renderer/components/settings/web-search-key-pool.tsx`).
//!
//! Keys are write-only: the UI sends a new key once and afterwards sees only an opaque entry ID,
//! the user's label, its position, and redacted cooldown state.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_with};
use aiden_ui::components::text::{BadgeColor, Ink, Step, badge, styled};
use aiden_web::search::key_pool::{RendererEntry, RendererState, move_entry};
use rune::{El, Key, TextEdit, Tx, col, icon, row, text};

use crate::web_search::model::{WebSearchKeyPoolUi, parse_strategy, strategy_str, web_search_key_pool_entry_status};
use crate::widgets::info_hint;
use crate::{Look, SettingsHost};
use aiden_web::extract_keys::WEB_EXTRACT_POOL_ID;

/// Which pool slot owns an editor instance (`dialog_key_pool` vs `web_page.key_pool`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPoolSlot {
    SearchDialog,
    WebPageExtract,
}

impl KeyPoolSlot {
    pub const fn use_noun(self) -> &'static str {
        match self {
            Self::SearchDialog => "search",
            Self::WebPageExtract => "extraction",
        }
    }

    pub const fn key_prefix(self) -> &'static str {
        match self {
            Self::SearchDialog => "ws-pool-search",
            Self::WebPageExtract => "ws-pool-extract",
        }
    }
}

fn pool_ui(host: &dyn SettingsHost, slot: KeyPoolSlot) -> &WebSearchKeyPoolUi {
    match slot {
        KeyPoolSlot::SearchDialog => &host.settings_ui().web_search.dialog_key_pool,
        KeyPoolSlot::WebPageExtract => &host.settings_ui().web_search.web_page.key_pool,
    }
}

fn pool_ui_mut(host: &mut dyn SettingsHost, slot: KeyPoolSlot) -> &mut WebSearchKeyPoolUi {
    match slot {
        KeyPoolSlot::SearchDialog => &mut host.settings_ui_mut().web_search.dialog_key_pool,
        KeyPoolSlot::WebPageExtract => &mut host.settings_ui_mut().web_search.web_page.key_pool,
    }
}

/// `addKey`: Enter in either of its fields, or Add key.
fn add_key<H: SettingsHost + 'static>(s: &mut H, slot: KeyPoolSlot) {
    let provider_id = match slot {
        KeyPoolSlot::SearchDialog => pool_ui(s, slot).provider_id.clone(),
        KeyPoolSlot::WebPageExtract => WEB_EXTRACT_POOL_ID.to_owned(),
    };
    if pool_ui(s, slot).state.as_ref().is_none_or(|state| state.entries.len() >= state.max_entries) {
        return;
    }
    let (value, label) = {
        let u = pool_ui(s, slot);
        let val = u.key_draft.text.trim().to_owned();
        let lbl = u.label_draft.text.trim().to_owned();
        (val, if lbl.is_empty() { None } else { Some(lbl) })
    };
    if value.is_empty() {
        return;
    }
    match s.web_search_key_pool_add(&provider_id, &value, label.as_deref()) {
        Ok(next) => {
            let u = pool_ui_mut(s, slot);
            u.state = Some(next);
            u.key_draft.clear();
            u.label_draft.clear();
            u.error = None;
            u.message = Some(if slot == KeyPoolSlot::SearchDialog {
                "Key added to the pool. Saving does not select the provider or send a test request.".to_owned()
            } else {
                "Key added to the pool. Saving does not send a test request.".to_owned()
            });
            refresh_after_pool_change(s, slot);
        }
        Err(e) => {
            let u = pool_ui_mut(s, slot);
            u.message = None;
            u.error = Some(if e.is_empty() { "Couldn’t add the API key.".to_owned() } else { e });
        }
    }
}

/// Callback for moving a pooled key (`onMove(index, delta)`).
pub type KeyPoolMoveHandler<S> = Rc<dyn Fn(&mut S, usize, i32)>;
/// Callback for an action on a pooled key (`onRemove` / `onResetCooldown`).
pub type KeyPoolEntryHandler<S> = Rc<dyn Fn(&mut S, RendererEntry)>;

/// Callback signatures for the presentational [`web_search_key_pool_list`].
pub struct KeyPoolListCallbacks<S: 'static> {
    pub on_move: KeyPoolMoveHandler<S>,
    pub on_remove: KeyPoolEntryHandler<S>,
    pub on_reset_cooldown: KeyPoolEntryHandler<S>,
}

/// Presentational, ordered list of pooled keys (`WebSearchKeyPoolList`).
pub fn web_search_key_pool_list<S: 'static>(
    key_prefix: &str,
    provider_label: &str,
    state: &RendererState,
    now: i64,
    disabled: bool,
    callbacks: KeyPoolListCallbacks<S>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    if state.entries.is_empty() {
        return styled(format!("No {provider_label} keys saved yet. Add one below."), Step::Small, Ink::Tertiary, p, t)
            .key(format!("{key_prefix}-empty"));
    }

    let total = state.entries.len();
    let mut list = col()
        .key(format!("{key_prefix}-list"))
        .role("list")
        .label(format!("{provider_label} API keys, in use order"))
        .w_full()
        .gap(6.0);

    for (index, entry) in state.entries.iter().enumerate() {
        let (status_label, status_color) = web_search_key_pool_entry_status(entry, now);
        let cooling = status_color != BadgeColor::Green;
        let on_move_key = callbacks.on_move.clone();
        let on_move_up = callbacks.on_move.clone();
        let on_move_down = callbacks.on_move.clone();
        let on_remove = callbacks.on_remove.clone();
        let on_reset = callbacks.on_reset_cooldown.clone();
        let entry_for_remove = entry.clone();
        let entry_for_reset = entry.clone();

        let badge_el =
            badge(status_label.clone(), status_color, false, p, t).key(format!("{key_prefix}-status-{}", entry.id));

        let mut actions = row().items_center().gap(2.0);
        if cooling {
            let retry_label = format!("Retry {} now", entry.label);
            actions = actions.child(
                Button::<S>::new(format!("{key_prefix}-retry-{}", entry.id), retry_label.clone())
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::ROTATE_CCW)
                    .disabled(disabled)
                    .reduced(look.m.reduced)
                    .on_press(move |s: &mut S, _tx: &mut Tx| on_reset(s, entry_for_reset.clone()))
                    .build(p, t)
                    .label(retry_label)
                    .help("Clear the cooldown so the next search may use this key"),
            );
        }
        actions = actions
            .child(
                Button::<S>::new(format!("{key_prefix}-up-{}", entry.id), format!("Move {} up", entry.label))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::ARROW_UP)
                    .icon_only()
                    .disabled(disabled || index == 0)
                    .reduced(look.m.reduced)
                    .on_press(move |s: &mut S, _tx: &mut Tx| on_move_up(s, index, -1))
                    .build(p, t)
                    .help("Move up"),
            )
            .child(
                Button::<S>::new(format!("{key_prefix}-down-{}", entry.id), format!("Move {} down", entry.label))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::ARROW_DOWN)
                    .icon_only()
                    .disabled(disabled || index + 1 == total)
                    .reduced(look.m.reduced)
                    .on_press(move |s: &mut S, _tx: &mut Tx| on_move_down(s, index, 1))
                    .build(p, t)
                    .help("Move down"),
            )
            .child(
                Button::<S>::new(format!("{key_prefix}-remove-{}", entry.id), format!("Remove {}", entry.label))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::TRASH_2)
                    .icon_only()
                    .disabled(disabled)
                    .reduced(look.m.reduced)
                    .on_press(move |s: &mut S, _tx: &mut Tx| on_remove(s, entry_for_remove.clone()))
                    .build(p, t)
                    .help("Remove key"),
            );

        let index_pill = row()
            .w(24.0)
            .h(24.0)
            .items_center()
            .justify_center()
            .radius(RADII.pill)
            .fill(p.popover)
            .child(text(format!("{}", index + 1)).font(t.small).color(p.text3));

        let label_block = row()
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(6.0)
            .child(text(entry.label.clone()).font(t.small_strong).color(p.text).truncate())
            .child(badge_el);

        let item = row()
            .key(format!("{key_prefix}-entry-{}", entry.id))
            .role("listitem")
            .label(format!("{} {}", entry.label, status_label))
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .px(10.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(p.well)
            .hover_fill(p.list_hover)
            .focus_default(p)
            .child(index_pill)
            .child(icon(&lucide::KEY_ROUND, 14.0).color(p.text3))
            .child(label_block)
            .child(actions)
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, _tx: &mut Tx| {
                if disabled || !ev.mods.alt {
                    return false;
                }
                match ev.key {
                    Key::Up => {
                        on_move_key(s, index, -1);
                        true
                    }
                    Key::Down => {
                        on_move_key(s, index, 1);
                        true
                    }
                    _ => false,
                }
            });

        list = list.child(item);
    }

    list
}

fn label_access(host: &mut dyn SettingsHost, slot: KeyPoolSlot) -> &mut TextEdit {
    &mut pool_ui_mut(host, slot).label_draft
}

fn key_access(host: &mut dyn SettingsHost, slot: KeyPoolSlot) -> &mut TextEdit {
    &mut pool_ui_mut(host, slot).key_draft
}

fn search_label_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    label_access(host, KeyPoolSlot::SearchDialog)
}
fn extract_label_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    label_access(host, KeyPoolSlot::WebPageExtract)
}
fn search_key_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    key_access(host, KeyPoolSlot::SearchDialog)
}
fn extract_key_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    key_access(host, KeyPoolSlot::WebPageExtract)
}

fn refresh_after_pool_change(host: &mut dyn SettingsHost, slot: KeyPoolSlot) {
    match slot {
        KeyPoolSlot::SearchDialog => {
            if let Ok(next) = host.web_search_snapshot() {
                host.settings_ui_mut().web_search.snapshot = Some(next);
            }
        }
        KeyPoolSlot::WebPageExtract => {
            let next = host.web_fetch_snapshot();
            host.settings_ui_mut().web_search.web_page.key_pool.error = None;
            host.settings_ui_mut().web_search.web_fetch_snapshot = next;
        }
    }
}

/// Stateful key-pool editor (`WebSearchKeyPoolEditor`).
pub fn web_search_key_pool_editor<H: SettingsHost + 'static>(
    host: &H,
    slot: KeyPoolSlot,
    provider_id: &str,
    provider_label: &str,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = pool_ui(host, slot);
    let prefix = slot.key_prefix();
    let use_noun = slot.use_noun();
    let now = host.now_ms();

    let loaded_state = ui.state.clone().or_else(|| host.web_search_key_pool_get(provider_id).ok());

    let full = loaded_state.as_ref().is_some_and(|s| s.entries.len() >= s.max_entries);
    let key_trimmed_empty = ui.key_draft.text.trim().is_empty();

    let mut api_keys_body = col().w_full().gap(10.0);

    if let Some(state) = &loaded_state {
        let pid_move = provider_id.to_owned();
        let pid_remove = provider_id.to_owned();
        let pid_reset = provider_id.to_owned();
        let ids_for_move: Vec<String> = state.entries.iter().map(|e| e.id.clone()).collect();
        let list_el = web_search_key_pool_list::<H>(
            prefix,
            provider_label,
            state,
            now,
            false,
            KeyPoolListCallbacks {
                on_move: Rc::new(move |s: &mut H, index, delta| {
                    let order = move_entry(&ids_for_move, index, delta);
                    match s.web_search_key_pool_reorder(&pid_move, &order) {
                        Ok(next) => {
                            let u = pool_ui_mut(s, slot);
                            u.state = Some(next);
                            u.message = Some("Key order saved.".to_owned());
                            u.error = None;
                            refresh_after_pool_change(s, slot);
                        }
                        Err(e) => {
                            let u = pool_ui_mut(s, slot);
                            u.message = None;
                            u.error = Some(if e.is_empty() { "Couldn’t reorder the keys.".to_owned() } else { e });
                        }
                    }
                }),
                on_remove: Rc::new(move |s: &mut H, entry| {
                    match s.web_search_key_pool_remove(&pid_remove, &entry.id) {
                        Ok(next) => {
                            let u = pool_ui_mut(s, slot);
                            u.state = Some(next);
                            u.message = Some(format!("{} removed.", entry.label));
                            u.error = None;
                            refresh_after_pool_change(s, slot);
                        }
                        Err(e) => {
                            let u = pool_ui_mut(s, slot);
                            u.message = None;
                            u.error = Some(if e.is_empty() { "Couldn’t remove the API key.".to_owned() } else { e });
                        }
                    }
                }),
                on_reset_cooldown: Rc::new(move |s: &mut H, entry| {
                    match s.web_search_key_pool_reset_cooldown(&pid_reset, &entry.id) {
                        Ok(next) => {
                            let u = pool_ui_mut(s, slot);
                            u.state = Some(next);
                            u.message = Some(format!("{} will be tried on the next {use_noun}.", entry.label));
                            u.error = None;
                            refresh_after_pool_change(s, slot);
                        }
                        Err(e) => {
                            let u = pool_ui_mut(s, slot);
                            u.message = None;
                            u.error = Some(if e.is_empty() { "Couldn’t clear the cooldown.".to_owned() } else { e });
                        }
                    }
                }),
            },
            look,
        );
        api_keys_body = api_keys_body.child(list_el);
    } else if ui.error.is_none() {
        api_keys_body = api_keys_body.child(styled("Loading saved keys…", Step::Small, Ink::Tertiary, p, t));
    }

    let label_input = input_submitting(
        &format!("{prefix}-label"),
        &format!("{provider_label} key label"),
        &ui.label_draft,
        match slot {
            KeyPoolSlot::SearchDialog => search_label_access::<H>,
            KeyPoolSlot::WebPageExtract => extract_label_access::<H>,
        },
        "Label (optional)",
        (false, full),
        Focus {
            focused: ui.label_focused,
            set: match slot {
                KeyPoolSlot::SearchDialog => |s: &mut H, on| {
                    s.settings_ui_mut().web_search.dialog_key_pool.label_focused = on;
                },
                KeyPoolSlot::WebPageExtract => |s: &mut H, on| {
                    s.settings_ui_mut().web_search.web_page.key_pool.label_focused = on;
                },
            },
        },
        Some(match slot {
            KeyPoolSlot::SearchDialog => |s: &mut H, _: &mut Tx| add_key(s, KeyPoolSlot::SearchDialog),
            KeyPoolSlot::WebPageExtract => |s: &mut H, _: &mut Tx| add_key(s, KeyPoolSlot::WebPageExtract),
        }),
        p,
        t,
    );

    let key_input = input_submitting(
        &format!("{prefix}-key"),
        &format!("{provider_label} API key to add"),
        &ui.key_draft,
        match slot {
            KeyPoolSlot::SearchDialog => search_key_access::<H>,
            KeyPoolSlot::WebPageExtract => extract_key_access::<H>,
        },
        if full { "The pool is full" } else { "Paste an API key" },
        (false, full),
        Focus {
            focused: ui.key_focused,
            set: match slot {
                KeyPoolSlot::SearchDialog => |s: &mut H, on| {
                    s.settings_ui_mut().web_search.dialog_key_pool.key_focused = on;
                },
                KeyPoolSlot::WebPageExtract => |s: &mut H, on| {
                    s.settings_ui_mut().web_search.web_page.key_pool.key_focused = on;
                },
            },
        },
        Some(match slot {
            KeyPoolSlot::SearchDialog => |s: &mut H, _: &mut Tx| add_key(s, KeyPoolSlot::SearchDialog),
            KeyPoolSlot::WebPageExtract => |s: &mut H, _: &mut Tx| add_key(s, KeyPoolSlot::WebPageExtract),
        }),
        p,
        t,
    );

    let add_btn = Button::<H>::new(format!("{prefix}-add"), "Add key")
        .variant(Variant::Accent)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .disabled(key_trimmed_empty || full || loaded_state.is_none())
        .reduced(look.m.reduced)
        .on_press(move |s: &mut H, _tx: &mut Tx| add_key(s, slot))
        .build(p, t);

    let add_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(label_input.grow(1.0).min_w(0.0))
        .child(key_input.grow(1.0).min_w(0.0))
        .child(add_btn);
    api_keys_body = api_keys_body.child(add_row);

    if let Some(state) = &loaded_state {
        api_keys_body = api_keys_body.child(styled(
            format!("{} of {} keys. Cooldowns reset when Aiden restarts.", state.entries.len(), state.max_entries),
            Step::Small,
            Ink::Tertiary,
            p,
            t,
        ));
    }

    let mut root = col().key(format!("{prefix}-editor")).w_full().gap(16.0).child(field_with(
        &format!("{prefix}-field"),
        "API keys",
        Some(info_hint(
            host,
            &format!("{prefix}-hint"),
            "API key rotation",
            "When a key is rejected or hits its quota, Aiden cools it down and tries the next one.",
            look,
        )),
        Some("Stored encrypted on this device and never shown again."),
        api_keys_body,
        FieldLayout::Vertical,
        Chrome::Default,
        p,
        t,
    ));

    if let Some(state) = &loaded_state
        && state.entries.len() > 1
    {
        let pid_strategy = provider_id.to_owned();
        let cards = vec![
            ChoiceCard {
                value: "ordered".to_owned(),
                title: "In order".to_owned(),
                description: "Always start with the first key. Later keys are used only when earlier ones fail."
                    .to_owned(),
                badge: None,
            },
            ChoiceCard {
                value: "round-robin".to_owned(),
                title: "Round robin".to_owned(),
                description: format!("Start each {use_noun} on the next key to spread usage evenly across the pool."),
                badge: None,
            },
        ];
        let rotation_group = radio_cards(
            &format!("{prefix}-rotation"),
            &format!("{provider_label} key rotation"),
            &cards,
            strategy_str(state.strategy),
            move |s: &mut H, val: &str| {
                let Some(strategy) = parse_strategy(val) else { return };
                match s.web_search_key_pool_set_strategy(&pid_strategy, strategy) {
                    Ok(next) => {
                        let u = pool_ui_mut(s, slot);
                        u.state = Some(next);
                        u.message = Some("Rotation saved.".to_owned());
                        u.error = None;
                        refresh_after_pool_change(s, slot);
                    }
                    Err(e) => {
                        let u = pool_ui_mut(s, slot);
                        u.message = None;
                        u.error = Some(if e.is_empty() { "Couldn’t change the rotation.".to_owned() } else { e });
                    }
                }
            },
            p,
            t,
        );
        root = root.child(field(
            &format!("{prefix}-rotation-field"),
            "Rotation",
            Some("Failover to the next key happens in both modes."),
            rotation_group,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    if let Some(msg) = &ui.message {
        root = root.child(styled(msg.clone(), Step::Small, Ink::Secondary, p, t).role("status"));
    }
    if let Some(err) = &ui.error {
        root = root.child(styled(err.clone(), Step::Small, Ink::Red, p, t).role("alert"));
    }

    root
}
