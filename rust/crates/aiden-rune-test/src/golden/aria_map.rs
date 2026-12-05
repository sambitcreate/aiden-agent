//! The checked-in ARIA → Rune (AccessKit) role and state table (master plan 5.6). Chromium's
//! `getFullAXTree` roles on the left, the `El::role` strings Aiden's components set on the right.
//! Documented gaps: `aria-current` maps to `selected`; roles with no Rune element (`generic`,
//! `none`, `StaticText`, `InlineTextBox`, `RootWebArea`) are skipped on both sides; a
//! `<details>` `<summary>` (`DisclosureTriangle`) is a Rune `button` with `expanded`.

/// `(aria role, rune role)`.
pub const ROLES: &[(&str, &str)] = &[
    ("alert", "alert"),
    ("alertdialog", "alertdialog"),
    ("button", "button"),
    ("checkbox", "checkbox"),
    ("columnheader", "columnheader"),
    ("combobox", "combobox"),
    ("dialog", "dialog"),
    ("DisclosureTriangle", "button"),
    ("group", "group"),
    ("heading", "heading"),
    ("img", "image"),
    ("image", "image"),
    ("link", "link"),
    ("list", "list"),
    ("listbox", "listbox"),
    ("listitem", "listitem"),
    ("menu", "menu"),
    ("menuitem", "menuitem"),
    ("menuitemcheckbox", "menuitemcheckbox"),
    ("menuitemradio", "menuitemradio"),
    ("option", "option"),
    ("progressbar", "progressbar"),
    ("radio", "radio"),
    ("radiogroup", "radiogroup"),
    ("row", "row"),
    ("cell", "cell"),
    ("gridcell", "cell"),
    ("scrollbar", "scrollbar"),
    ("searchbox", "searchbox"),
    ("separator", "separator"),
    ("slider", "slider"),
    ("status", "status"),
    ("switch", "switch"),
    ("tab", "tab"),
    ("table", "table"),
    ("tablist", "tablist"),
    ("tabpanel", "tabpanel"),
    ("textbox", "textbox"),
    ("toolbar", "toolbar"),
    ("tooltip", "tooltip"),
];

/// ARIA states the comparator keeps, mapped to AccessKit state names.
pub const STATES: &[(&str, &str)] = &[
    ("checked", "checked"),
    ("selected", "selected"),
    ("current", "selected"),
    // A toggle button's `aria-pressed`: AccessKit reports it as toggled, which Rune's tree
    // reads as `checked`.
    ("pressed", "checked"),
    ("expanded", "expanded"),
    ("disabled", "disabled"),
    ("focused", "focused"),
];

/// The AccessKit states the comparator reads on the Rune side. `focused` is reported on its own
/// (`Harness::tree`'s `focused`), and `current` has no AccessKit state: Chromium reports neither
/// for the stories, so neither is compared.
pub const COMPARED_RUNE_STATES: &[&str] = &["checked", "disabled", "expanded", "selected"];

/// The Rune role for an ARIA role, `None` for skipped roles.
pub fn rune_role(aria: &str) -> Option<&'static str> {
    ROLES.iter().find(|(a, _)| *a == aria).map(|(_, r)| *r)
}

/// Whether a Rune role has an ARIA counterpart in [`ROLES`]; the rest (`text`, `label`, `code`,
/// `generic`) are skipped, as `StaticText`, `LabelText` and `generic` are on the React side.
pub fn compared_rune_role(rune: &str) -> bool {
    ROLES.iter().any(|(_, r)| *r == rune)
}

/// The kept state for an ARIA state, `None` for masked ones.
pub fn rune_state(aria: &str) -> Option<&'static str> {
    STATES.iter().find(|(a, _)| *a == aria).map(|(_, r)| *r)
}
