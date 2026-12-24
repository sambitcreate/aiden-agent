//! Settings → Approvals → the rules page (`approval-rules-settings.tsx`): every standing
//! answer on this computer in one place. Three groups — Always allow, Always ask and Blocked —
//! each row with an Allow / Ask / Block segmented control and Remove; then Allowed on this
//! Mac/computer (read and remove only), links to the other places that hold trust, and the
//! security lock note.

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_approvals::approval_mode::ApprovalMode;
use aiden_approvals::approval_rules::{
    ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleRowRef, ApprovalRuleTarget, approval_rule_decision_label,
    approval_rule_decisions_for, approval_rule_kind_label, normalize_approval_rule_host, normalize_approval_rule_text,
};
use aiden_approvals::rules_page::{ApprovalRulePickerOption, ApprovalRuleRow, ApprovalRuleRowGroup};
use aiden_json::Value;
use aiden_settings_core::SettingsSection;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::Choice;
use aiden_ui::components::field::hover_border;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    alert_dialog, dialog, dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::{
    Chrome, DisclosureOpenState, FieldLayout, FieldSetHead, SettingsDisclosureExtras, field_set_with,
    settings_disclosure_with,
};
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, icon, row, text, text_input};

use crate::Look;
use crate::host::{SettingsHost, computer_noun};

/// Element keys.
pub const RULES_LOADING_KEY: &str = "approval-rules-loading";
pub const RULES_ERROR_KEY: &str = "approval-rules-error";
pub const RULES_RETRY_KEY: &str = "approval-rules-retry";
pub const RULES_UNREADABLE_KEY: &str = "approval-rules-unreadable";
pub const RULES_REFRESH_KEY: &str = "approval-rules-refresh";
pub const RULES_SET_ASIDE_KEY: &str = "approval-rules-set-aside";
pub const RULES_NEVER_NOTE_KEY: &str = "approval-rules-never-note";
pub const RULES_MAC_HINT_KEY: &str = "approval-rules-mac-hint";
pub const RULES_MAC_HINT_TIP_KEY: &str = "approval-rules-mac-hint-tip";
pub const RULES_SECURITY_NOTE_KEY: &str = "approvals-security-note";
pub const WIDENING_DIALOG_KEY: &str = "approval-rules-widening-dialog";
pub const ADD_DIALOG_KEY: &str = "approval-rules-add-dialog";
pub const ADD_SEARCH_KEY: &str = "approval-rules-add-search";
pub const ADD_DECISION_KEY: &str = "approval-rules-add-decision";

/// Local UI state for the rules page and its dialogs.
#[derive(Debug, Clone)]
pub struct ApprovalRulesUi {
    /// A Bot site allowance about to become a Block for every action on that site.
    pub widening: Option<ApprovalRuleRow>,
    /// The `AlertDialog` state for `widening`.
    pub widening_state: DialogState,
    /// When `Some`, the Add rule dialog is open with this initial decision.
    pub adding: Option<ApprovalRuleDecision>,
    /// The `Dialog` state for Add rule.
    pub add_state: DialogState,
    /// Search text in the Add rule dialog.
    pub add_query: TextEdit,
    /// Whether the Add rule search input is focused.
    pub add_query_focused: bool,
    /// Selected picker option in the Add rule dialog.
    pub add_chosen: Option<ApprovalRulePickerOption>,
    /// Selected decision in the Add rule dialog.
    pub add_decision: ApprovalRuleDecision,
    /// Row key whose `More for <title>` menu is open.
    pub open_row_menu: Option<String>,
    /// Highlighted row in the open row menu.
    pub row_menu_highlight: Option<usize>,
    /// Whether the "About what you allowed" InfoHint tooltip is open.
    pub mac_hint_open: bool,
    /// The key of the Approvals page's open `InfoHint`.
    pub open_hint: Option<&'static str>,
    /// Disclosure fold states (`#1134`).
    pub empty_rules_fold: DisclosureOpenState,
    pub other_groups_fold: DisclosureOpenState,
    pub inert_allow_fold: DisclosureOpenState,
    pub inert_ask_fold: DisclosureOpenState,
    pub trust_links_fold: DisclosureOpenState,
    pub advanced_fold: DisclosureOpenState,
}

impl Default for ApprovalRulesUi {
    fn default() -> Self {
        Self {
            widening: None,
            widening_state: DialogState::default(),
            adding: None,
            add_state: DialogState::default(),
            add_query: TextEdit::new(""),
            add_query_focused: false,
            add_chosen: None,
            add_decision: ApprovalRuleDecision::Allow,
            open_row_menu: None,
            row_menu_highlight: None,
            mac_hint_open: false,
            open_hint: None,
            empty_rules_fold: DisclosureOpenState::default(),
            other_groups_fold: DisclosureOpenState::default(),
            inert_allow_fold: DisclosureOpenState::default(),
            inert_ask_fold: DisclosureOpenState::default(),
            trust_links_fold: DisclosureOpenState::default(),
            advanced_fold: DisclosureOpenState::default(),
        }
    }
}

impl ApprovalRulesUi {
    /// Opens the Add rule dialog with `initial_decision`, resetting search and selection.
    pub fn open_add(&mut self, initial_decision: ApprovalRuleDecision) {
        self.adding = Some(initial_decision);
        self.add_state = DialogState::default();
        self.add_query = TextEdit::new("");
        self.add_query_focused = false;
        self.add_chosen = None;
        self.add_decision = initial_decision;
    }

    /// Closes the Add rule dialog.
    pub fn close_add(&mut self) {
        self.adding = None;
        self.add_state.busy = false;
    }

    /// Opens the site-block confirmation for `row`.
    pub fn open_widening(&mut self, row: ApprovalRuleRow) {
        self.widening = Some(row);
        self.widening_state = DialogState::default();
    }

    /// Closes the site-block confirmation.
    pub fn close_widening(&mut self) {
        self.widening = None;
        self.widening_state.busy = false;
    }
}

struct GroupSpec {
    group: ApprovalRuleRowGroup,
    key: &'static str,
    title: &'static str,
    empty: &'static str,
    decision: ApprovalRuleDecision,
}

const GROUPS: [GroupSpec; 3] = [
    GroupSpec {
        group: ApprovalRuleRowGroup::Allow,
        key: "approval-rules-group-allow",
        title: "Always allow",
        empty: "Nothing yet. Choose Always on a card, or add a rule, to stop a question you keep answering.",
        decision: ApprovalRuleDecision::Allow,
    },
    GroupSpec {
        group: ApprovalRuleRowGroup::Ask,
        key: "approval-rules-group-ask",
        title: "Always ask",
        empty: "Add a rule to be asked before something that would otherwise run.",
        decision: ApprovalRuleDecision::Ask,
    },
    GroupSpec {
        group: ApprovalRuleRowGroup::Block,
        key: "approval-rules-group-block",
        title: "Blocked",
        empty: "Add a rule to stop something in every mode.",
        decision: ApprovalRuleDecision::Block,
    },
];

struct TrustLink {
    section: SettingsSection,
    key: &'static str,
    label: &'static str,
    description: &'static str,
}

const TRUST_LINKS: [TrustLink; 4] = [
    TrustLink {
        section: SettingsSection::Hooks,
        key: "approval-rules-trust-hooks",
        label: "Hooks",
        description: "Commands you approved that can allow, ask or block before a tool runs.",
    },
    TrustLink {
        section: SettingsSection::RemoteAccess,
        key: "approval-rules-trust-folders",
        label: "Approved folders",
        description: "Folders paired phones and Macs may start work in.",
    },
    TrustLink {
        section: SettingsSection::RemoteAccess,
        key: "approval-rules-trust-devices",
        label: "Paired devices",
        description: "Phones and Macs that can answer approvals from afar.",
    },
    TrustLink {
        section: SettingsSection::Bots,
        key: "approval-rules-trust-bots",
        label: "Bot messaging",
        description: "Let Bots ask each other for help and bring the answer back to their chat.",
    },
];

/// A row's stable key (`JSON.stringify(ref)`), also the pending marker while it saves.
pub fn approval_rule_row_key(row_ref: &ApprovalRuleRowRef) -> String {
    aiden_json::to_string(&row_ref.to_value())
}

fn target_key(target: &ApprovalRuleTarget) -> String {
    aiden_approvals::approval_rules::approval_rule_target_key(target)
}

fn scope_text(row: &ApprovalRuleRow) -> String {
    match row.scope.kind.as_str() {
        "mac" => "Every Bot and workspace".to_owned(),
        "workspace" => {
            let label = row.scope.label.as_deref().unwrap_or("a workspace");
            // Its Block and Ask rules also answer in the worktrees made from it; Allow never does.
            if matches!(row.group, ApprovalRuleRowGroup::Ask | ApprovalRuleRowGroup::Block) && !row.legacy {
                format!("In {label} and its worktrees")
            } else {
                format!("Only in {label}")
            }
        }
        "bot" => format!("Only for {}", row.scope.label.as_deref().unwrap_or("a Bot")),
        "chat" => format!("{} · one chat", row.scope.label.as_deref().unwrap_or("A Bot")),
        _ => "Every Bot and workspace".to_owned(),
    }
}

fn added_text(created_at: Option<&str>) -> String {
    let Some(raw) = created_at else {
        return String::new();
    };
    let date_part = raw.split('T').next().unwrap_or("");
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    let (Ok(year), Ok(month), Ok(day)) = (y.parse::<i32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return String::new();
    };
    let month_name = match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => return String::new(),
    };
    if !(1..=31).contains(&day) {
        return String::new();
    }
    format!(" · Added {month_name} {day}, {year}")
}

/// The picker's options for what the person typed: a site, or a Bot rule in their words.
pub fn typed_rule_options(query: &str) -> Vec<ApprovalRulePickerOption> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut options = Vec::new();
    let host = if trimmed.chars().any(char::is_whitespace) {
        None
    } else {
        normalize_approval_rule_host(&Value::from(trimmed))
    };
    if let Some(ref host) = host {
        options.push(ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Site { host: host.clone() },
            label: host.clone(),
            group: "Site".to_owned(),
            description: Some("This site and its subdomains".to_owned()),
        });
    }
    let words = normalize_approval_rule_text(&Value::from(trimmed));
    if let Some(words) = words
        && host.is_none()
    {
        options.push(ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Text { text: words.clone() },
            label: format!("When a Bot wants to {words}"),
            group: "In your words".to_owned(),
            description: Some("Bots match this against what they're about to do".to_owned()),
        });
    }
    options
}

fn segmented_control<H: SettingsHost + 'static>(
    key: &str,
    label: &str,
    options: &[Choice],
    value: &str,
    disabled: bool,
    on_select: impl Fn(&mut H, &str) + 'static,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut track = aiden_ui::components::controls::segmented(
        key,
        label,
        options,
        value,
        move |s: &mut H, v: &str| {
            if !disabled {
                on_select(s, v);
            }
        },
        p,
        t,
    );
    if disabled {
        track = track.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    track
}

fn rule_row<H: SettingsHost + 'static>(
    host: &H,
    item: &ApprovalRuleRow,
    dimmed: bool,
    pending: bool,
    busy: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let row_key = approval_rule_row_key(&item.row_ref);
    let decision = match item.group {
        ApprovalRuleRowGroup::Allow => Some(ApprovalRuleDecision::Allow),
        ApprovalRuleRowGroup::Ask => Some(ApprovalRuleDecision::Ask),
        ApprovalRuleRowGroup::Block => Some(ApprovalRuleDecision::Block),
        ApprovalRuleRowGroup::Mac => None,
    };
    let description = format!(
        "{} · {}{}{}",
        item.kind,
        scope_text(item),
        if item.hand_off == Some(true) { " · You do it yourself" } else { "" },
        added_text(item.created_at.as_deref()),
    );
    let mut controls = row().items_center().justify_end().gap(8.0);
    if let Some(current) = decision
        && item.decisions.len() > 1
    {
        let choices: Vec<Choice> = item
            .decisions
            .iter()
            .map(|d| Choice { value: d.as_str().to_owned(), label: approval_rule_decision_label(*d).to_owned() })
            .collect();
        let row_for_decide = item.clone();
        controls = controls.child(segmented_control(
            &format!("approval-rule-decision-{row_key}"),
            &format!("Decision for {}", item.title),
            &choices,
            current.as_str(),
            busy,
            move |s: &mut H, next: &str| {
                let next_decision = match next {
                    "allow" => ApprovalRuleDecision::Allow,
                    "ask" => ApprovalRuleDecision::Ask,
                    "block" => ApprovalRuleDecision::Block,
                    _ => return,
                };
                if next_decision == current {
                    return;
                }
                // A remembered action on one site becomes a Block for every action there: say so first.
                if matches!(row_for_decide.row_ref, ApprovalRuleRowRef::BotAllow { .. })
                    && row_for_decide.kind == "Site"
                    && next_decision == ApprovalRuleDecision::Block
                {
                    s.settings_ui_mut().approval_rules.open_widening(row_for_decide.clone());
                } else {
                    s.approval_rules_decide(&row_for_decide, next_decision);
                }
            },
            look,
        ));
    }
    if let Some(hand_off_on) = item.hand_off {
        let menu_key = format!("approval-rule-more-{row_key}");
        let open = !busy && host.settings_ui().approval_rules.open_row_menu.as_deref() == Some(row_key.as_str());
        let row_key_toggle = row_key.clone();
        let mut more_btn = Button::<H>::new(menu_key.clone(), format!("More for {}", item.title))
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .disabled(busy)
            .on_press(move |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().approval_rules;
                ui.open_row_menu = if ui.open_row_menu.as_deref() == Some(row_key_toggle.as_str()) {
                    None
                } else {
                    Some(row_key_toggle.clone())
                };
                ui.row_menu_highlight = None;
            })
            .build(p, t);
        if busy {
            more_btn = more_btn.disabled(true);
        }
        let mut more_wrap = row().child(more_btn);
        if open {
            let entries = vec![
                MenuEntry::Checkbox {
                    item: MenuItem::new("handoff", "Do it myself"),
                    checked: hand_off_on,
                    sublabel: None,
                },
                MenuEntry::Separator,
                MenuEntry::Item(MenuItem::new("remove", "Remove")),
            ];
            let row_for_menu = item.clone();
            more_wrap = more_wrap.child(menu(
                &format!("{menu_key}-menu"),
                &menu_key,
                &entries,
                host.settings_ui().approval_rules.row_menu_highlight,
                MenuHandlers {
                    select: Rc::new(move |s: &mut H, id: &str, _tx: &mut Tx| {
                        let ui = &mut s.settings_ui_mut().approval_rules;
                        ui.open_row_menu = None;
                        ui.row_menu_highlight = None;
                        match id {
                            "handoff" => s.approval_rules_hand_off(&row_for_menu, !hand_off_on),
                            "remove" => s.approval_rules_remove(&row_for_menu),
                            _ => {}
                        }
                    }),
                    highlight: Rc::new(|s: &mut H, idx: Option<usize>| {
                        s.settings_ui_mut().approval_rules.row_menu_highlight = idx;
                    }),
                    dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                        let ui = &mut s.settings_ui_mut().approval_rules;
                        ui.open_row_menu = None;
                        ui.row_menu_highlight = None;
                    }),
                },
                &look.m,
                p,
                t,
            ));
        }
        controls = controls.child(more_wrap);
    } else {
        let row_for_remove = item.clone();
        let btn_text = if pending { "Removing…" } else { "Remove" };
        let mut remove_btn = Button::<H>::new(format!("approval-rule-remove-{row_key}"), btn_text)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(move |s: &mut H, _tx: &mut Tx| s.approval_rules_remove(&row_for_remove))
            .build(p, t)
            .label(format!("Remove: {}", item.title));
        if busy {
            remove_btn = remove_btn.disabled(true);
        }
        controls = controls.child(remove_btn);
    }
    let mut row_el = crate::widgets::field(
        &format!("approval-rule-row-{row_key}"),
        &item.title,
        Some(&description),
        controls,
        FieldLayout::Split,
        look,
    );
    if dimmed {
        row_el = row_el.opacity(0.55);
    }
    row_el
}

/// The rules section mounted standalone (includes the locked security note at the bottom).
pub fn section<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    section_with(host, true, look)
}

/// The rules section mounted inside Settings → Approvals (locked security note renders below
/// `Advanced` via [`approval_locked_callout`], matching `#1134`).
pub fn section_without_locked_note<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    section_with(host, false, look)
}

/// The locked security callout (`ApprovalLockedCallout`, always shown at the bottom of Approvals).
pub fn approval_locked_callout(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    row()
        .key(RULES_SECURITY_NOTE_KEY)
        .role("note")
        .items_start()
        .gap(12.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .py(16.0)
        .mb(28.0)
        .child(icon(&aiden_icons::lucide::LOCK, 16.0).color(p.text2).mt(2.0).a11y_hidden())
        .child(text(crate::approvals::copy::SECURITY_NOTE).font(t.small).color(p.text2).wrap().min_w(0.0).grow(1.0))
}

fn add_rule_button<H: SettingsHost + 'static>(
    key: String,
    decision: ApprovalRuleDecision,
    aria_label: String,
    busy: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut btn = Button::<H>::new(key, "Add rule")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            s.settings_ui_mut().approval_rules.open_add(decision);
            s.approval_rules_open_add(decision);
        })
        .build(p, t)
        .label(aria_label);
    if busy {
        btn = btn.disabled(true);
    }
    btn
}

fn empty_group_field<H: SettingsHost + 'static>(spec: &GroupSpec, never: bool, busy: bool, look: &Look) -> El {
    let add_btn = add_rule_button::<H>(
        format!("{}-add", spec.key),
        spec.decision,
        format!("Add a rule to {}", spec.title),
        busy,
        look,
    );
    let mut row_el = crate::widgets::field(
        &format!("{}-empty", spec.key),
        spec.title,
        Some(spec.empty),
        add_btn,
        FieldLayout::Trailing,
        look,
    );
    if never && spec.group != ApprovalRuleRowGroup::Block {
        row_el = row_el.opacity(0.55);
    }
    row_el
}

fn section_with<H: SettingsHost + 'static>(host: &H, show_locked_note: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let rows = host.approval_rules_rows();
    let error = host.approval_rules_error();
    let unreadable = host.approval_rules_unreadable();
    let pending = host.approval_rules_pending();
    let busy = pending.is_some();
    let mode = crate::approvals::mode(host);
    let never = mode == ApprovalMode::Never;
    let computer = computer_noun(host);
    let ui = &host.settings_ui().approval_rules;

    let mut root = col().key("approval-rules-section").w_full();

    match rows {
        None => {
            let body = if let Some(err) = error {
                col()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .gap(8.0)
                    .items_start()
                    .child(callout(err, None, Some(Tone::Red), p, t).key(RULES_ERROR_KEY).role("alert"))
                    .child(
                        Button::<H>::new(RULES_RETRY_KEY, "Try again")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(|s: &mut H, _tx: &mut Tx| s.approval_rules_retry())
                            .build(p, t),
                    )
            } else {
                col().w_full().px(16.0).py(12.0).child(
                    text("Reading your rules…").key(RULES_LOADING_KEY).role("status").font(t.small).color(p.text2),
                )
            };
            root = root.child(crate::widgets::settings_group(
                "approval-rules-group-loading",
                "Rules",
                None,
                vec![body],
                look,
            ));
        }
        Some(rows) => {
            if never {
                root = root.child(
                    text("In Never ask, only Block rules apply. The others take effect again in Ask and Auto.")
                        .key(RULES_NEVER_NOTE_KEY)
                        .font(t.small)
                        .color(p.text2)
                        .px(16.0)
                        .mb(12.0)
                        .wrap(),
                );
            }
            if unreadable {
                let mut retry_btn = Button::<H>::new(RULES_REFRESH_KEY, "Try again")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(|s: &mut H, _tx: &mut Tx| s.approval_rules_refresh())
                    .build(p, t);
                if busy {
                    retry_btn = retry_btn.disabled(true);
                }
                let mut aside_btn = Button::<H>::new(RULES_SET_ASIDE_KEY, "Start over")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(|s: &mut H, _tx: &mut Tx| s.approval_rules_set_aside())
                    .build(p, t);
                if busy {
                    aside_btn = aside_btn.disabled(true);
                }
                let unreadable_body = col()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .gap(12.0)
                    .items_start()
                    .child(
                        callout(
                            "Your rules file couldn’t be read, so its rules aren’t shown. Until it can be, every action asks first and Bots don’t act.",
                            None,
                            Some(Tone::Red),
                            p,
                            t,
                        )
                        .key(RULES_UNREADABLE_KEY)
                        .role("alert"),
                    )
                    .child(
                        text("Fix approval-rules.json in Aiden’s data folder and try again, or start over. Starting over keeps the old file beside the new one.")
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                    )
                    .child(row().gap(8.0).child(retry_btn).child(aside_btn));
                root = root.child(crate::widgets::settings_group(
                    "approval-rules-group-unreadable",
                    "Rules",
                    None,
                    vec![unreadable_body],
                    look,
                ));
            } else {
                let grouped: Vec<(&GroupSpec, Vec<&ApprovalRuleRow>)> =
                    GROUPS.iter().map(|spec| (spec, rows.iter().filter(|r| r.group == spec.group).collect())).collect();
                let render_rule = |item: &ApprovalRuleRow| {
                    let key = approval_rule_row_key(&item.row_ref);
                    let dimmed = never
                        && item.group != ApprovalRuleRowGroup::Block
                        && item.group != ApprovalRuleRowGroup::Mac
                        && item.hand_off != Some(true);
                    rule_row(host, item, dimmed, pending == Some(key.as_str()), busy, look)
                };
                if never {
                    // Never ask: Blocked stays expanded; Allow/Ask fold as inert disclosures (#1134).
                    if let Some((block_spec, block_items)) =
                        grouped.iter().find(|(s, _)| s.group == ApprovalRuleRowGroup::Block)
                    {
                        let add_btn = add_rule_button::<H>(
                            format!("{}-add", block_spec.key),
                            block_spec.decision,
                            format!("Add a rule to {}", block_spec.title),
                            busy,
                            look,
                        );
                        let block_rows: Vec<El> = if block_items.is_empty() {
                            vec![
                                col()
                                    .key(format!("{}-empty", block_spec.key))
                                    .w_full()
                                    .px(aiden_theme::generated::SETTINGS.row_inset)
                                    .py(12.0)
                                    .min_h(64.0)
                                    .child(
                                        text(block_spec.empty).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap(),
                                    ),
                            ]
                        } else {
                            block_items.iter().copied().map(&render_rule).collect()
                        };
                        root = root.child(field_set_with(
                            block_spec.key,
                            block_spec.title,
                            FieldSetHead { hint: None, action: Some(add_btn) },
                            None,
                            block_rows,
                            Chrome::Settings,
                            p,
                            t,
                        ));
                    }
                    for (spec, items) in grouped.iter().filter(|(s, _)| s.group != ApprovalRuleRowGroup::Block) {
                        let summary = if items.is_empty() {
                            "No rules yet · Not applied in Never ask".to_owned()
                        } else {
                            let noun = if items.len() == 1 { "rule" } else { "rules" };
                            format!("{} {noun} · Not applied in Never ask", items.len())
                        };
                        let is_allow = spec.group == ApprovalRuleRowGroup::Allow;
                        let open = if is_allow {
                            ui.inert_allow_fold.is_open(false, false)
                        } else {
                            ui.inert_ask_fold.is_open(false, false)
                        };
                        let add_btn = add_rule_button::<H>(
                            format!("{}-add", spec.key),
                            spec.decision,
                            format!("Add a rule to {}", spec.title),
                            busy,
                            look,
                        );
                        let body = if items.is_empty() {
                            col()
                                .key(format!("{}-empty", spec.key))
                                .w_full()
                                .px(aiden_theme::generated::SETTINGS.row_inset)
                                .py(12.0)
                                .min_h(64.0)
                                .opacity(0.55)
                                .child(text(spec.empty).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap())
                        } else {
                            col().w_full().children(items.iter().copied().map(&render_rule))
                        };
                        root = root.child(settings_disclosure_with(
                            spec.key,
                            spec.title,
                            Some(&summary),
                            None,
                            SettingsDisclosureExtras { action: Some(add_btn), ..Default::default() },
                            open,
                            body,
                            move |s: &mut H| {
                                let rules_ui = &mut s.settings_ui_mut().approval_rules;
                                if is_allow {
                                    rules_ui.inert_allow_fold.toggle(false, false);
                                } else {
                                    rules_ui.inert_ask_fold.toggle(false, false);
                                }
                            },
                            Chrome::Settings,
                            p,
                            t,
                        ));
                    }
                } else {
                    let populated: Vec<_> = grouped.iter().filter(|(_, items)| !items.is_empty()).collect();
                    let empty: Vec<_> = grouped.iter().filter(|(_, items)| items.is_empty()).collect();
                    if populated.is_empty() {
                        // Zero standing rules: collapse to one Rules fold with Add rule in header (#1134).
                        let open = ui.empty_rules_fold.is_open(false, false);
                        let header_add = add_rule_button::<H>(
                            "approval-rules-header-add".to_owned(),
                            ApprovalRuleDecision::Ask,
                            "Add rule".to_owned(),
                            busy,
                            look,
                        );
                        let body = col()
                            .w_full()
                            .children(empty.iter().map(|(spec, _)| empty_group_field::<H>(spec, false, busy, look)));
                        root = root.child(settings_disclosure_with(
                            "approval-rules-empty-fold",
                            "Rules",
                            Some("No standing rules yet · Add allow, ask, or block rules"),
                            None,
                            SettingsDisclosureExtras { action: Some(header_add), ..Default::default() },
                            open,
                            body,
                            |s: &mut H| {
                                s.settings_ui_mut().approval_rules.empty_rules_fold.toggle(false, false);
                            },
                            Chrome::Settings,
                            p,
                            t,
                        ));
                    } else {
                        for (spec, items) in populated {
                            let add_btn = add_rule_button::<H>(
                                format!("{}-add", spec.key),
                                spec.decision,
                                format!("Add a rule to {}", spec.title),
                                busy,
                                look,
                            );
                            let group_rows: Vec<El> = items.iter().copied().map(&render_rule).collect();
                            root = root.child(field_set_with(
                                spec.key,
                                spec.title,
                                FieldSetHead { hint: None, action: Some(add_btn) },
                                None,
                                group_rows,
                                Chrome::Settings,
                                p,
                                t,
                            ));
                        }
                        if !empty.is_empty() {
                            let summary = format!(
                                "{} · No rules yet",
                                empty.iter().map(|(s, _)| s.title).collect::<Vec<_>>().join(", ")
                            );
                            let open = ui.other_groups_fold.is_open(false, false);
                            let body = col().w_full().children(
                                empty.iter().map(|(spec, _)| empty_group_field::<H>(spec, false, busy, look)),
                            );
                            root = root.child(settings_disclosure_with(
                                "approval-rules-other-groups-fold",
                                "Other rule groups",
                                Some(&summary),
                                None,
                                SettingsDisclosureExtras::default(),
                                open,
                                body,
                                |s: &mut H| {
                                    s.settings_ui_mut().approval_rules.other_groups_fold.toggle(false, false);
                                },
                                Chrome::Settings,
                                p,
                                t,
                            ));
                        }
                    }
                }
            }

            let mac_rows: Vec<&ApprovalRuleRow> =
                rows.iter().filter(|r| r.group == ApprovalRuleRowGroup::Mac).collect();
            if !mac_rows.is_empty() {
                let hint_open = host.settings_ui().approval_rules.mac_hint_open;
                let hint_body = if host.approval_rules_computer_use() {
                    "Commands, file changes and Computer Use you allowed for a workspace, a Bot or a chat. Remove one to be asked again in Ask and Auto; Never ask goes ahead without them."
                } else {
                    "Commands and file changes you allowed for a workspace, a Bot or a chat. Remove one to be asked again in Ask and Auto; Never ask goes ahead without them."
                };
                let trigger =
                    info_hint_trigger(RULES_MAC_HINT_KEY, "what you allowed", hint_open, p).on_press(|s: &mut H| {
                        let open = &mut s.settings_ui_mut().approval_rules.mac_hint_open;
                        *open = !*open;
                    });
                let mut hint_slot = row().items_center().child(trigger);
                if hint_open {
                    hint_slot = hint_slot.child(info_hint_content(
                        RULES_MAC_HINT_TIP_KEY,
                        RULES_MAC_HINT_KEY,
                        hint_body,
                        &look.m,
                        p,
                        t,
                    ));
                }
                let rendered: Vec<El> = mac_rows
                    .into_iter()
                    .map(|item| {
                        let key = approval_rule_row_key(&item.row_ref);
                        rule_row(host, item, false, pending == Some(key.as_str()), busy, look)
                    })
                    .collect();
                let mac_title = format!("Allowed on this {computer}");
                root = root.child(field_set_with(
                    "approval-rules-group-mac",
                    &mac_title,
                    FieldSetHead { hint: Some(hint_slot), action: None },
                    None,
                    rendered,
                    Chrome::Settings,
                    p,
                    t,
                ));
            }

            if let Some(err) = error {
                root = root.child(
                    col()
                        .w_full()
                        .mb(28.0)
                        .child(callout(err, None, Some(Tone::Red), p, t).key(RULES_ERROR_KEY).role("alert")),
                );
            }
        }
    }

    // "Also decides what runs" folded behind a disclosure (#1134, #1140).
    let show_bots = host.settings_capabilities().bots != Some(false);
    let active_trust_links: Vec<&TrustLink> =
        TRUST_LINKS.iter().filter(|l| l.section != SettingsSection::Bots || show_bots).collect();
    let trust_labels: Vec<&str> = active_trust_links.iter().map(|l| l.label).collect();
    let trust_summary = if trust_labels.len() > 1 {
        let last = trust_labels[trust_labels.len() - 1];
        format!("{}, and {last}", trust_labels[..trust_labels.len() - 1].join(", "))
    } else {
        trust_labels.first().copied().unwrap_or("").to_owned()
    };
    let trust_open = ui.trust_links_fold.is_open(false, false);
    let trust_body = col().w_full().children(active_trust_links.into_iter().map(|link| {
        let target = link.section;
        let open_btn = Button::<H>::new(format!("{}-btn", link.key), "Open")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .aria_label(format!("Open {}", link.label))
            .trailing_icon(&aiden_icons::lucide::CHEVRON_RIGHT)
            .on_press(move |s: &mut H, tx: &mut Tx| s.approval_rules_open_section(target, tx))
            .build(p, t);
        crate::widgets::field(link.key, link.label, Some(link.description), open_btn, FieldLayout::Split, look)
    }));
    root = root.child(settings_disclosure_with(
        "approval-rules-trust-links",
        "Also decides what runs",
        Some(&trust_summary),
        None,
        SettingsDisclosureExtras::default(),
        trust_open,
        trust_body,
        |s: &mut H| {
            s.settings_ui_mut().approval_rules.trust_links_fold.toggle(false, false);
        },
        Chrome::Settings,
        p,
        t,
    ));

    if show_locked_note { root.child(approval_locked_callout(look)) } else { root }
}

fn search_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().approval_rules.add_query
}

/// Overlays for the rules page: the site-block confirmation `AlertDialog` and `AddApprovalRuleDialog`.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().approval_rules;
    let mut out = Vec::new();

    if let Some(target) = &ui.widening {
        let bot_label = target.scope.label.as_deref().unwrap_or("This Bot");
        let description = format!(
            "{bot_label} will be blocked from every action on this site and its subdomains, not only “{}”.",
            target.title
        );
        let confirm_target = target.clone();
        let footer = dialog_footer(
            DialogActions {
                key: WIDENING_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Block site"),
                confirm_destructive: true,
                confirm_hidden: false,
                confirm_disabled: false,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| s.settings_ui_mut().approval_rules.close_widening()),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    s.settings_ui_mut().approval_rules.close_widening();
                    s.approval_rules_decide(&confirm_target, ApprovalRuleDecision::Block);
                }),
            },
            &ui.widening_state,
            p,
            t,
        );
        out.push(alert_dialog(
            AlertFrame {
                key: WIDENING_DIALOG_KEY,
                title: "Block the whole site?",
                description: Some(&description),
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.widening_state,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| s.settings_ui_mut().approval_rules.close_widening(),
            &look.m,
            p,
            t,
        ));
    }

    if ui.adding.is_some() {
        let query = ui.add_query.text.trim();
        let query_lower = query.to_lowercase();
        let typed = typed_rule_options(&ui.add_query.text);
        let picker_options = host.approval_rules_picker_options();
        let mut groups: BTreeMap<String, Vec<ApprovalRulePickerOption>> = BTreeMap::new();
        let mut group_order: Vec<String> = Vec::new();
        for opt in typed {
            if !groups.contains_key(&opt.group) {
                group_order.push(opt.group.clone());
            }
            groups.entry(opt.group.clone()).or_default().push(opt);
        }
        if let Some(opts) = picker_options {
            for opt in opts {
                if !query_lower.is_empty() {
                    let hay = format!(
                        "{} {} {}",
                        opt.label,
                        opt.description.as_deref().unwrap_or(""),
                        target_key(&opt.target)
                    )
                    .to_lowercase();
                    if !hay.contains(&query_lower) {
                        continue;
                    }
                }
                if !groups.contains_key(&opt.group) {
                    group_order.push(opt.group.clone());
                }
                groups.entry(opt.group.clone()).or_default().push(opt.clone());
            }
        }

        let search_input = text_input(&ui.add_query, t.regular)
            .key(ADD_SEARCH_KEY)
            .role("combobox")
            .label("Find what the rule is about")
            .single_line()
            .placeholder("Search tools and apps, or type a site or a sentence", p.text2)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .no_focus_ring()
            .grow(1.0)
            .on_edit(search_access::<H>)
            .on_focus_change(|s: &mut H, on: bool, _tx: &mut Tx| {
                s.settings_ui_mut().approval_rules.add_query_focused = on;
            });
        let search_shell = row()
            .items_center()
            .w_full()
            .h(36.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(hover_border(p))
            .fill(if ui.add_query_focused { p.control } else { p.input })
            .focus_within_flat()
            .child(search_input);

        let mut list = col().w_full().max_h(240.0).gap(4.0).padding(6.0);
        if picker_options.is_none() {
            list = list.child(text("Loading…").role("status").font(t.small).color(p.text2).px(8.0).py(12.0));
        } else if group_order.is_empty() {
            list = list.child(
                text("Type a site like example.com, or what a Bot shouldn’t do.")
                    .font(t.small)
                    .color(p.text2)
                    .px(8.0)
                    .py(12.0)
                    .wrap(),
            );
        } else {
            let chosen_key = ui.add_chosen.as_ref().map(|c| target_key(&c.target));
            for group_name in group_order {
                let Some(items) = groups.remove(&group_name) else {
                    continue;
                };
                let mut g = col()
                    .w_full()
                    .gap(2.0)
                    .child(text(group_name.clone()).font(t.small_strong).color(p.text3).px(8.0).py(4.0));
                for opt in items {
                    let key = target_key(&opt.target);
                    let selected = chosen_key.as_deref() == Some(key.as_str());
                    let opt_for_click = opt.clone();
                    let mut item_col =
                        col().min_w(0.0).child(text(opt.label.clone()).font(t.regular).color(p.text).truncate());
                    if let Some(desc) = &opt.description {
                        item_col = item_col.child(text(desc.clone()).font(t.small).color(p.text2).truncate());
                    }
                    g = g.child(
                        row()
                            .key(format!("approval-rule-picker-{key}"))
                            .role("option")
                            .label(opt.label.clone())
                            .focus_selected(selected)
                            .focusable(true)
                            .w_full()
                            .px(8.0)
                            .py(6.0)
                            .radius(RADII.control)
                            .fill(if selected { p.list_selection } else { aiden_ui::pal::CLEAR })
                            .hover_fill(if selected { p.list_selection } else { p.list_hover })
                            .focus_default(p)
                            .on_press(move |s: &mut H| {
                                s.settings_ui_mut().approval_rules.add_chosen = Some(opt_for_click.clone());
                            })
                            .child(item_col),
                    );
                }
                list = list.child(g);
            }
        }

        let command_box =
            col().w_full().radius(RADII.card).fill(p.well).padding(8.0).gap(8.0).child(search_shell).child(list);

        let mut body = col().w_full().gap(16.0).child(command_box);
        let decisions: &[ApprovalRuleDecision] = match &ui.add_chosen {
            Some(c) => approval_rule_decisions_for(&c.target),
            None => &[ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
        };
        let effective = if decisions.contains(&ui.add_decision) { ui.add_decision } else { decisions[0] };

        if let Some(chosen) = &ui.add_chosen {
            let choices: Vec<Choice> = decisions
                .iter()
                .map(|d| Choice { value: d.as_str().to_owned(), label: approval_rule_decision_label(*d).to_owned() })
                .collect();
            let seg = segmented_control(
                ADD_DECISION_KEY,
                "Decision",
                &choices,
                effective.as_str(),
                ui.add_state.busy,
                |s: &mut H, next: &str| {
                    s.settings_ui_mut().approval_rules.add_decision = match next {
                        "allow" => ApprovalRuleDecision::Allow,
                        "ask" => ApprovalRuleDecision::Ask,
                        "block" => ApprovalRuleDecision::Block,
                        _ => return,
                    };
                },
                look,
            );
            let kind_label = approval_rule_kind_label(chosen.target.kind());
            body = body.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        row()
                            .gap(4.0)
                            .min_w(0.0)
                            .child(text(format!("{kind_label}:")).font(t.small).color(p.text2))
                            .child(text(chosen.label.clone()).font(t.small).color(p.text).truncate()),
                    )
                    .child(seg),
            );
        }

        let chosen_for_confirm = ui.add_chosen.clone();
        let footer = dialog_footer(
            DialogActions {
                key: ADD_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Add rule"),
                confirm_destructive: false,
                confirm_hidden: false,
                confirm_disabled: ui.add_chosen.is_none(),
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| s.settings_ui_mut().approval_rules.close_add()),
                on_confirm: Box::new(move |s: &mut H, tx: &mut Tx| {
                    let Some(chosen) = chosen_for_confirm.clone() else {
                        return;
                    };
                    let label = match chosen.target {
                        ApprovalRuleTarget::Tool { .. } | ApprovalRuleTarget::Connector { .. } => {
                            Some(chosen.label.clone())
                        }
                        _ => None,
                    };
                    let input = ApprovalRuleAddInput {
                        target: chosen.target,
                        decision: effective,
                        owner: None,
                        hand_off: false,
                        label,
                    };
                    match s.approval_rules_add(input) {
                        Ok(()) => {
                            s.settings_ui_mut().approval_rules.close_add();
                            // The rules list re-renders around the new rule: focus goes to its
                            // group's Add rule (`returnFocus` in `approval-rules-settings.tsx`).
                            if let Some(group) = GROUPS.iter().find(|g| g.decision == effective) {
                                tx.return_focus(format!("{}-add", group.key), tx.focus_visible());
                            }
                        }
                        Err(msg) => {
                            let message = if msg.is_empty() { "Couldn’t add that rule." } else { &msg };
                            s.toast_error(message, None);
                        }
                    }
                }),
            },
            &ui.add_state,
            p,
            t,
        );

        out.push(dialog(
            DialogFrame {
                key: ADD_DIALOG_KEY,
                title: "Add rule",
                description: Some("Pick a tool, a connected app or a site, or describe what a Bot wants to do."),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.add_state,
            body,
            Some(footer),
            |s: &mut H, _tx: &mut Tx| s.settings_ui_mut().approval_rules.close_add(),
            &look.m,
            p,
            t,
        ));
    }

    out
}
