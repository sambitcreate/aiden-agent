//! `CustomModelOptionsEditor` (`renderer/components/settings/custom-model-options.tsx`) and the
//! `llama.cpp classification` switch inside the custom provider editor's Advanced → Model options
//! section.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};
use aiden_provider_prefs::custom_model_options::{custom_model_thinking_levels, parse_custom_model_options};
use aiden_provider_prefs::types::ProviderModelMetadata;
use aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::info_hint;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set, field_with};
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, Key, TextEdit, col, el, row, text, text_input};

use crate::Look;
use crate::host::{EditorUi, ProvidersHost};

/// Element key for the `"Add model ID"` textbox.
pub const ADD_MODEL_INPUT: &str = "provider-editor-add-model-id";
/// Element key for the `"Enable llama.cpp classification"` switch.
pub const LLAMA_CPP_CLASSIFIER_SWITCH: &str = "provider-editor-llama-cpp-classifier";

const NUMBER_FIELDS: [(&str, &str); 3] = [
    ("contextLength", "Context length (tokens)"),
    ("outputLimit", "Maximum output tokens"),
    ("maxImages", "Maximum images per message"),
];

const BOOL_FIELDS: [(&str, &str); 5] = [
    ("vision", "Vision"),
    ("reasoning", "Reasoning"),
    ("toolCall", "Tool calling"),
    ("openWeights", "Open weights"),
    ("video", "Video support (server)"),
];

fn effort_label(level: &str) -> &'static str {
    match level {
        "off" => "None",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        _ => "",
    }
}

fn editor_access(s: &mut impl ProvidersHost) -> &mut EditorUi {
    s.providers_ui_mut().editor.get_or_insert_with(EditorUi::default)
}

/// Seeds the editor's number text buffers from saved `model_metadata` overrides.
pub fn seed_number_edits(
    metadata: &BTreeMap<String, ProviderModelMetadata>,
) -> BTreeMap<(String, &'static str), TextEdit> {
    let mut edits = BTreeMap::new();
    for (id, entry) in metadata {
        let Some(obj) = entry.overrides.as_ref().and_then(Value::as_object) else { continue };
        for &(key, _) in &NUMBER_FIELDS {
            if let Some(n) = obj.get(key).and_then(Value::as_f64) {
                edits.insert((id.clone(), key), TextEdit::new(format!("{}", n as i64)));
            }
        }
    }
    edits
}

/// Returns the overrides object for `model_id` with live `number_edits` overlaid.
pub fn effective_overrides(e: &EditorUi, model_id: &str) -> Object {
    let mut obj = e
        .model_metadata
        .get(model_id)
        .and_then(|m| m.overrides.as_ref())
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for &(key, _) in &NUMBER_FIELDS {
        if let Some(edit) = e.number_edits.get(&(model_id.to_owned(), key)) {
            let trimmed = edit.text.trim();
            if trimmed.is_empty() {
                obj.remove(key);
            } else if let Ok(n) = trimmed.parse::<f64>() {
                obj.insert(key, Value::from(n));
            }
        }
    }
    obj
}

/// Commits live `number_edits` into `metadata` before saving or discovering.
pub fn sync_number_edits_into_metadata(e: &EditorUi, metadata: &mut BTreeMap<String, ProviderModelMetadata>) {
    for id in &e.models {
        let obj = effective_overrides(e, id);
        if obj.is_empty() {
            if let Some(entry) = metadata.get_mut(id) {
                entry.overrides = None;
            }
        } else {
            let entry = metadata.entry(id.clone()).or_insert_with(|| ProviderModelMetadata::new("provider"));
            entry.overrides = Some(Value::Object(obj));
        }
    }
}

/// Whether `model_id` currently has images enabled under its effective overrides.
pub fn model_images_enabled(e: &EditorUi, model_id: &str) -> bool {
    let overrides = effective_overrides(e, model_id);
    if overrides.get("maxImages").and_then(Value::as_f64) == Some(0.0) {
        return false;
    }
    overrides.get("vision").and_then(Value::as_bool).or_else(|| e.model_metadata.get(model_id).and_then(|m| m.vision))
        == Some(true)
}

fn set_override(e: &mut EditorUi, model_id: &str, mut f: impl FnMut(&mut Object, &mut EditorUi)) {
    let mut obj = effective_overrides(e, model_id);
    f(&mut obj, e);
    let entry = e.model_metadata.entry(model_id.to_owned()).or_insert_with(|| ProviderModelMetadata::new("provider"));
    entry.overrides = (!obj.is_empty()).then_some(Value::Object(obj));
}

fn add_manual_model<H: ProvidersHost>(s: &mut H) {
    let e = editor_access(s);
    let id = e.add_model_id.text.trim().to_owned();
    if id.is_empty() {
        return;
    }
    let stale = crate::dialogs::editor_stale_public(e);
    if stale {
        let mut retained = Vec::new();
        for existing in &e.manual_models {
            if !retained.contains(existing) {
                retained.push(existing.clone());
            }
        }
        if !retained.contains(&id) {
            retained.push(id.clone());
        }
        let mut next_meta = BTreeMap::new();
        for model_id in &retained {
            let mut entry =
                e.model_metadata.get(model_id).cloned().unwrap_or_else(|| ProviderModelMetadata::new("provider"));
            if entry.source.is_empty() {
                entry.source = "provider".to_owned();
            }
            entry.manually_added = Some(true);
            next_meta.insert(model_id.clone(), entry);
        }
        e.models = retained.clone();
        e.manual_models = retained;
        e.model_metadata = next_meta;
        if e.default_model.as_ref().is_none_or(|d| !e.models.contains(d)) {
            e.default_model = Some(id);
        }
        e.stale = false;
        e.discovered = Some(crate::dialogs::discovered_connection_public(e));
        e.notice = None;
    } else if !e.models.contains(&id) {
        e.models.push(id.clone());
        if !e.manual_models.contains(&id) {
            e.manual_models.push(id.clone());
        }
        e.model_metadata.entry(id.clone()).or_insert_with(|| ProviderModelMetadata {
            source: "provider".to_owned(),
            manually_added: Some(true),
            ..ProviderModelMetadata::default()
        });
        if e.default_model.is_none() {
            e.default_model = Some(id);
        }
    }
    e.add_model_id = TextEdit::new("");
}

#[allow(clippy::too_many_arguments, reason = "one labelled spinbutton input")]
fn number_spinbutton<H: ProvidersHost + 'static>(
    key: String,
    label: String,
    edit: &TextEdit,
    placeholder: String,
    disabled: bool,
    focused: bool,
    model_id: String,
    field_key: &'static str,
    p: &Pal,
    t: &Type,
) -> El {
    let fill = if focused { p.control } else { p.input };
    let id_for_edit = model_id.clone();
    let id_for_focus = model_id;
    let field_el = text_input(edit, t.regular)
        .key(key.clone())
        .role("spinbutton")
        .label(label)
        .single_line()
        .placeholder(placeholder, p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(move |s: &mut H| {
            let e = editor_access(s);
            e.number_edits.entry((id_for_edit.clone(), field_key)).or_default()
        })
        .on_focus_change(move |s: &mut H, on, _| {
            let e = editor_access(s);
            if on {
                e.focused_number = Some((id_for_focus.clone(), field_key));
            } else if e.focused_number.as_ref() == Some(&(id_for_focus.clone(), field_key)) {
                e.focused_number = None;
            }
        });
    let mut shell = row()
        .key(format!("{key}-shell"))
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .fill(fill)
        .focus_within_flat()
        .child(field_el);
    if disabled {
        shell = shell.opacity(DISABLED_OPACITY).disabled(true);
    }
    shell
}

fn model_card<H: ProvidersHost + 'static>(e: &EditorUi, model_id: &str, disabled: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let meta = e.model_metadata.get(model_id);
    let overrides_obj = effective_overrides(e, model_id);
    let overrides_val = (!overrides_obj.is_empty()).then_some(Value::Object(overrides_obj.clone()));
    let parsed_overrides = parse_custom_model_options(overrides_val.as_ref()).ok().flatten();
    let effort_levels = custom_model_thinking_levels(parsed_overrides.as_ref()).unwrap_or_default();
    let supports_effort = e.kind == "openai";
    let expanded = e.expanded_models.contains(model_id);

    let title_text = meta.and_then(|m| m.name.as_deref()).unwrap_or(model_id);
    let images_on = model_images_enabled(e, model_id);
    let reasoning_on =
        overrides_obj.get("reasoning").and_then(Value::as_bool).or_else(|| meta.and_then(|m| m.reasoning))
            == Some(true);
    let mut summary_sub = if images_on { "Images enabled".to_owned() } else { "Text only".to_owned() };
    if reasoning_on {
        summary_sub.push_str(" · Reasoning");
    }
    if let Some(ctx) = overrides_obj.get("contextLength").and_then(Value::as_f64) {
        summary_sub.push_str(&format!(" · {} tokens", ctx as i64));
    }

    let id_for_toggle = model_id.to_owned();
    let summary_row = col()
        .key(format!("provider-model-summary-{model_id}"))
        .role("button")
        .label(title_text.to_owned())
        .expanded(expanded)
        .focusable(true)
        .focus_inset(p)
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(4.0)
        .child(text(title_text.to_owned()).font(t.small_strong).color(p.text).wrap())
        .child(text(summary_sub).font(t.small).color(p.text3).wrap())
        .on_press(move |s: &mut H| {
            let e = editor_access(s);
            if !e.expanded_models.remove(&id_for_toggle) {
                e.expanded_models.insert(id_for_toggle.clone());
            }
        });

    let mut card = col()
        .key(format!("provider-model-card-{model_id}"))
        .w_full()
        .min_w(0.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(summary_row);

    if !expanded {
        return card;
    }

    let mut body = col().w_full().min_w(0.0);

    // Boolean capability switches
    for &(field_key, label) in &BOOL_FIELDS {
        let checked = match field_key {
            "vision" => images_on,
            "reasoning" => reasoning_on,
            "toolCall" => {
                overrides_obj.get("toolCall").and_then(Value::as_bool).or_else(|| meta.and_then(|m| m.tool_call))
                    == Some(true)
            }
            "openWeights" => overrides_obj.get("openWeights").and_then(Value::as_bool) == Some(true),
            "video" => overrides_obj.get("video").and_then(Value::as_bool) == Some(true),
            _ => false,
        };
        let id_owned = model_id.to_owned();
        let next_checked = !checked;
        let mut sw = switch(
            &format!("provider-model-opt-{model_id}-{field_key}"),
            &format!("{model_id}: {label}"),
            checked,
            move |s: &mut H| {
                if disabled {
                    return;
                }
                let e = editor_access(s);
                set_override(e, &id_owned, |obj, ed| {
                    obj.insert(field_key, Value::Bool(next_checked));
                    if field_key == "vision"
                        && next_checked
                        && obj.get("maxImages").and_then(Value::as_f64) == Some(0.0)
                    {
                        obj.remove("maxImages");
                        ed.number_edits.insert((id_owned.clone(), "maxImages"), TextEdit::new(""));
                    }
                    if field_key == "reasoning" && !next_checked {
                        obj.remove("effortControl");
                        obj.remove("effortLevels");
                    }
                });
            },
            p,
        );
        if disabled {
            sw = sw.disabled(true).opacity(DISABLED_OPACITY);
        }
        body = body.child(field(
            &format!("provider-model-field-{model_id}-{field_key}"),
            label,
            None,
            sw,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ));
    }

    // Effort request format select
    let effort_control = overrides_obj.get("effortControl").and_then(Value::as_str);
    let effort_select_label = match effort_control {
        Some("glm") => "GLM / vLLM",
        Some("openai") => "OpenAI-compatible",
        _ => "Not configured",
    };
    let effort_select_open = e.open_effort_select.as_deref() == Some(model_id);
    let id_for_select = model_id.to_owned();
    let effort_trigger = select_trigger(
        &format!("provider-model-effort-control-{model_id}"),
        &format!("{model_id}: Effort request format"),
        effort_select_label,
        effort_select_open,
        (SelectSize::Small, disabled || !supports_effort),
        move |s: &mut H| {
            let e = editor_access(s);
            if e.open_effort_select.as_deref() == Some(id_for_select.as_str()) {
                e.open_effort_select = None;
            } else {
                e.open_effort_select = Some(id_for_select.clone());
                e.open_effort_levels = None;
            }
        },
        p,
        t,
    );
    let mut effort_box = col().w_full().min_w(0.0).gap(6.0).child(effort_trigger);
    if effort_select_open {
        let mut opts = col()
            .key(format!("provider-model-effort-options-{model_id}"))
            .role("listbox")
            .label(format!("{model_id}: Effort request format"))
            .padding(4.0)
            .radius(RADII.popover)
            .fill(p.popover);
        for s in Pal::shadows(p.elevation.popover) {
            opts = opts.box_shadow(s);
        }
        for (val, opt_label) in [("none", "Not configured"), ("openai", "OpenAI-compatible"), ("glm", "GLM / vLLM")] {
            let selected = effort_control.unwrap_or("none") == val;
            let id_opt = model_id.to_owned();
            opts = opts.child(
                row()
                    .key(format!("provider-model-effort-opt-{model_id}-{val}"))
                    .role("option")
                    .label(opt_label)
                    .focus_selected(selected)
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.menu)
                    .hover_fill(p.list_hover)
                    .child(text(opt_label).font(t.regular).color(p.text))
                    .on_press(move |s: &mut H| {
                        let e = editor_access(s);
                        e.open_effort_select = None;
                        // Radix's `onValueChange` runs on a change only.
                        if selected {
                            return;
                        }
                        set_override(e, &id_opt, |obj, _| {
                            if val == "none" {
                                obj.remove("effortControl");
                                obj.remove("effortLevels");
                            } else {
                                obj.insert("effortControl", Value::from(val));
                                obj.insert("reasoning", Value::Bool(true));
                            }
                        });
                    }),
            );
        }
        effort_box = effort_box.child(opts);
    }
    body = body.child(field(
        &format!("provider-model-effort-field-{model_id}"),
        "Effort request format",
        Some("Choose how your server accepts reasoning effort, then select its supported levels below."),
        effort_box,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));

    // Supported effort levels multiselect
    let levels_text = if effort_levels.is_empty() {
        "Select levels".to_owned()
    } else {
        effort_levels.iter().map(|l| effort_label(l)).collect::<Vec<_>>().join(", ")
    };
    let levels_disabled = disabled || !supports_effort || effort_control.is_none();
    let levels_open = e.open_effort_levels.as_deref() == Some(model_id);
    let id_for_levels = model_id.to_owned();
    let levels_btn =
        Button::new(format!("provider-model-effort-levels-{model_id}"), format!("{model_id}: Supported effort levels"))
            .size(Size::Small)
            .disabled(levels_disabled)
            .content(text(levels_text).font(t.button).color(p.text).w_full().min_w(0.0).wrap())
            .on_press(move |s: &mut H, tx| {
                let e = editor_access(s);
                if e.open_effort_levels.as_deref() == Some(id_for_levels.as_str()) {
                    e.open_effort_levels = None;
                } else {
                    e.open_effort_levels = Some(id_for_levels.clone());
                    e.open_effort_select = None;
                    // Radix `DropdownMenu` moves focus into the opened menu, so Escape closes the
                    // menu rather than the dialog behind it.
                    tx.focus(
                        format!("provider-model-effort-level-{id_for_levels}-{}", GENERATION_THINKING_LEVELS[0]),
                        false,
                    );
                }
            })
            .build(p, t)
            .has_popup(rune::HasPopup::Menu)
            .expanded(levels_open)
            .w_full()
            .min_w(0.0);

    let mut levels_box = col().w_full().min_w(0.0).gap(6.0).child(levels_btn);
    if levels_open {
        let trigger_for_menu = format!("provider-model-effort-levels-{model_id}");
        let mut menu = col()
            .key(format!("provider-model-effort-levels-menu-{model_id}"))
            .role("menu")
            .label(format!("{model_id}: Supported effort levels"))
            .padding(4.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .on_key({
                let trigger = trigger_for_menu.clone();
                move |s: &mut H, ev, tx| {
                    if ev.key == Key::Escape {
                        editor_access(s).open_effort_levels = None;
                        tx.focus(trigger.clone(), true);
                        return true;
                    }
                    false
                }
            });
        for s in Pal::shadows(p.elevation.popover) {
            menu = menu.box_shadow(s);
        }
        for level in GENERATION_THINKING_LEVELS {
            let is_checked = effort_levels.contains(&level);
            let lbl = effort_label(level);
            let id_toggle = model_id.to_owned();
            let current_levels: Vec<&'static str> = effort_levels.clone();
            let toggle_fn = move |s: &mut H| {
                let e = editor_access(s);
                let next_checked = !is_checked;
                let next_levels: Vec<Value> = GENERATION_THINKING_LEVELS
                    .iter()
                    .copied()
                    .filter(
                        |candidate| {
                            if *candidate == level { next_checked } else { current_levels.contains(candidate) }
                        },
                    )
                    .map(Value::from)
                    .collect();
                set_override(e, &id_toggle, |obj, _| {
                    obj.insert("effortLevels", Value::Array(next_levels.clone()));
                });
            };
            let toggle_key = toggle_fn.clone();
            let trigger_for_item = trigger_for_menu.clone();
            let mark = if is_checked {
                rune::icon(&aiden_icons::lucide::CHECK, 14.0).color(p.text).a11y_hidden()
            } else {
                el().size(14.0, 14.0)
            };
            menu = menu.child(
                row()
                    .key(format!("provider-model-effort-level-{model_id}-{level}"))
                    .role("menuitemcheckbox")
                    .label(lbl)
                    .checked(is_checked)
                    .focusable(true)
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.menu)
                    .hover_fill(p.list_hover)
                    .child(mark)
                    .child(text(lbl).font(t.regular).color(p.text))
                    .on_press(toggle_fn)
                    .on_key(move |s: &mut H, ev, tx| {
                        if ev.key == Key::Enter || matches!(&ev.key, Key::Text(t) if t == " ") {
                            toggle_key(s);
                            return true;
                        }
                        if ev.key == Key::Escape {
                            editor_access(s).open_effort_levels = None;
                            tx.focus(trigger_for_item.clone(), true);
                            return true;
                        }
                        false
                    }),
            );
        }
        levels_box = levels_box.child(menu);
    }
    body = body.child(field(
        &format!("provider-model-levels-field-{model_id}"),
        "Supported effort levels",
        Some("Select all levels this model supports. None disables thinking. Clear every choice to hide the composer selector."),
        levels_box,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));

    // Numeric spinbutton fields
    let empty_edit = TextEdit::new("");
    for &(field_key, label) in &NUMBER_FIELDS {
        let edit = e.number_edits.get(&(model_id.to_owned(), field_key)).unwrap_or(&empty_edit);
        let placeholder = match field_key {
            "contextLength" => meta
                .and_then(|m| m.context_length)
                .map(|n| format!("{}", n as i64))
                .unwrap_or_else(|| "Automatic".to_owned()),
            _ => "Automatic".to_owned(),
        };
        let desc = if field_key == "maxImages" {
            "Blank uses Aiden's attachment limit. Zero disables images."
        } else {
            "Leave blank to use detected limits."
        };
        let focused = e.focused_number.as_ref() == Some(&(model_id.to_owned(), field_key));
        let spin = number_spinbutton::<H>(
            format!("provider-model-num-{model_id}-{field_key}"),
            format!("{model_id}: {label}"),
            edit,
            placeholder,
            disabled,
            focused,
            model_id.to_owned(),
            field_key,
            p,
            t,
        );
        body = body.child(field(
            &format!("provider-model-num-field-{model_id}-{field_key}"),
            label,
            Some(desc),
            spin,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        ));
    }

    // Use detected capabilities reset button
    let has_overrides = !overrides_obj.is_empty() || meta.and_then(|m| m.overrides.as_ref()).is_some();
    let id_for_reset = model_id.to_owned();
    let reset_btn = Button::new(format!("provider-model-reset-{model_id}"), "Use detected capabilities")
        .size(Size::Small)
        .variant(Variant::Transparent)
        .disabled(disabled || !has_overrides)
        .on_press(move |s: &mut H, _| {
            let e = editor_access(s);
            if let Some(entry) = e.model_metadata.get_mut(&id_for_reset) {
                entry.overrides = None;
            }
            for &(key, _) in &NUMBER_FIELDS {
                e.number_edits.remove(&(id_for_reset.clone(), key));
            }
            if e.open_effort_select.as_deref() == Some(id_for_reset.as_str()) {
                e.open_effort_select = None;
            }
            if e.open_effort_levels.as_deref() == Some(id_for_reset.as_str()) {
                e.open_effort_levels = None;
            }
        })
        .build(p, t);
    body = body.child(el().px(16.0).py(12.0).child(reset_btn));

    card = card.child(body);
    card
}

/// The `"Model options"` expanded section inside the custom provider editor's Advanced disclosure.
pub fn model_options_section<H: ProvidersHost + 'static>(e: &EditorUi, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let disabled = e.save.is_some() || e.discover.is_some();
    let classifier_disabled = disabled || e.kind != "openai" || e.deployment != "local";
    let mut classifier_sw = switch(
        LLAMA_CPP_CLASSIFIER_SWITCH,
        "Enable llama.cpp classification",
        e.llama_cpp_classifier_enabled,
        move |s: &mut H| {
            if classifier_disabled {
                return;
            }
            let e = editor_access(s);
            e.llama_cpp_classifier_enabled = !e.llama_cpp_classifier_enabled;
        },
        p,
    );
    if classifier_disabled {
        classifier_sw = classifier_sw.disabled(true).opacity(DISABLED_OPACITY);
    }

    let classifier_hint = info_hint(
        "provider-editor-classifier-hint",
        (
            "llama.cpp classification",
            "Enable only for an existing llama-server. No models are downloaded or loaded by this option.",
        ),
        &e.open_hint,
        |s: &mut H| &mut editor_access(s).open_hint,
        &look.m,
        p,
        t,
    );
    let classifier_set = field_set(
        "provider-editor-classifier-set",
        "",
        None,
        vec![field_with(
            "provider-editor-classifier-field",
            "llama.cpp classification",
            Some(classifier_hint),
            Some("Makes saved models available to the classifier tool with your approval. Does not load models."),
            classifier_sw,
            FieldLayout::Split,
            Chrome::Default,
            p,
            t,
        )],
        Chrome::Default,
        p,
        t,
    );

    let add_input = input(
        ADD_MODEL_INPUT,
        "Model ID",
        &e.add_model_id,
        |s: &mut H| &mut editor_access(s).add_model_id,
        "",
        (false, disabled),
        Focus { focused: e.add_model_focused, set: |s: &mut H, on| editor_access(s).add_model_focused = on },
        p,
        t,
    );
    let trimmed = e.add_model_id.text.trim();
    let add_disabled = disabled
        || trimmed.is_empty()
        || (!crate::dialogs::editor_stale_public(e) && e.models.iter().any(|m| m == trimmed));
    let add_btn = Button::new("provider-editor-add-model-btn", "Add")
        .size(Size::Small)
        .disabled(add_disabled)
        .on_press(|s: &mut H, _| add_manual_model(s))
        .build(p, t);
    let add_row = row().w_full().min_w(0.0).gap(8.0).child(add_input).child(add_btn);
    let add_field = field(
        "provider-editor-add-model-field",
        "Add model ID",
        Some("Enter the exact model ID if it is missing from discovery."),
        add_row,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    );

    let note = text(
        "Enable only the capabilities your server supports. Image and reasoning controls apply to this connection, not a similarly named public model. Changes apply when you save.",
    )
    .font(t.small)
    .color(p.text3)
    .wrap();

    let mut section = col()
        .key("custom-model-options")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .pb(16.0)
        .gap(16.0)
        .child(classifier_set)
        .child(add_field)
        .child(note);

    for model_id in &e.models {
        section = section.child(model_card::<H>(e, model_id, disabled, look));
    }

    section
}
