//! The Appearance controls of a chat's settings cards, against the file Electron reads.

use aiden_json::{Value, json};
use aiden_settings_service::app_controls::{APP_CONTROLS, ControlKind, app_control_value};

use super::config_store_core::{field, harness, read_json, revision, settings_file, write_file};

/// main `config-store-core.ts:1290`: every Appearance control changes its own field, a color makes the
/// theme a custom one, and what this version does not know stays in the file.
#[test]
fn every_appearance_control_saves_its_own_field_and_reads_it_back() {
    let h = harness(None);
    h.store.set_settings(&json!({ "appControlPolicy": "safe" })).unwrap();
    let mut file = read_json(&settings_file(&h));
    let settings = file.as_object_mut().unwrap().get_mut("settings").unwrap().as_object_mut().unwrap();
    let mut appearance = aiden_theme::normalize(&Value::Null).to_value();
    appearance.as_object_mut().unwrap().insert("futureKey", json!("kept"));
    let dark = appearance.as_object_mut().unwrap().get_mut("dark").unwrap();
    dark.as_object_mut().unwrap().insert("futureDark", json!(true));
    settings.insert("appearance", appearance);
    write_file(&settings_file(&h), &file);

    for (control, kind) in APP_CONTROLS.iter().filter(|(id, _)| id.starts_with("appearance.")) {
        let wanted: Vec<Value> = match kind {
            ControlKind::Switch => vec![json!(true), json!(false)],
            ControlKind::Choice(options) => options.iter().map(|option| Value::from(*option)).collect(),
            ControlKind::Number(min, max) => [*min, *max].iter().map(|n| Value::from(n.to_string().as_str())).collect(),
            ControlKind::Color => readable_colors(control),
            ControlKind::Theme => vec![json!("moss"), json!("aiden")],
            ControlKind::Model => unreachable!("not an appearance control"),
        };
        for value in wanted {
            let before = h.store.get_settings().unwrap();
            let operation = json!({
                "control": *control,
                "value": value.clone(),
                "expectedRevision": revision(&before, control),
                "operationId": "op",
            });
            h.store.update_app_control(&operation, &|| true, false, None).unwrap();
            let after = h.store.get_settings().unwrap();
            assert_eq!(app_control_value(&after, None, control), value, "{control}");
            for (other, _) in APP_CONTROLS.iter().filter(|(other, _)| other != control) {
                let own_theme = *other == "appearance.theme" && *kind == ControlKind::Color;
                let variant = *kind == ControlKind::Theme && other.split('.').count() == 3;
                if !own_theme && !variant {
                    let value = |settings| app_control_value(settings, None, other);
                    assert_eq!(value(&after), value(&before), "{control} changed {other}");
                }
            }
        }
    }
    let saved = read_json(&settings_file(&h));
    let saved = field(&saved, &["settings", "appearance"]).unwrap();
    assert_eq!(field(saved, &["futureKey"]), Some(&json!("kept")));
    assert_eq!(field(saved, &["dark", "futureDark"]), Some(&json!(true)));
    assert_eq!(field(saved, &["uiFontSize"]), Some(&json!(18)), "a size is saved as a number");
    assert_eq!(field(saved, &["dark", "contrast"]), Some(&json!(100)));
    assert_eq!(field(saved, &["light", "preset"]), Some(&json!("custom")));
}

/// Two colors that keep the theme readable: [`aiden_theme`] refuses the others.
fn readable_colors(control: &str) -> Vec<Value> {
    let (light, dark) = ("#fefefe", "#010203");
    let paper = control.ends_with(".background") == control.contains(".light.");
    if paper { vec![json!("#fafafa"), json!(light)] } else { vec![json!("#0a0a0a"), json!(dark)] }
}

/// A font, the contrast or the sidebar can change under any theme, which stays the one it was. Main
/// resets them with the preset (`appearance.ts:537`), and the change is lost.
#[test]
fn a_change_to_a_preset_theme_is_kept() {
    let h = harness(None);
    h.store.set_settings(&json!({ "appControlPolicy": "safe" })).unwrap();
    let change = |control: &str, value: Value| {
        let state = h.store.get_settings().unwrap();
        let operation = json!({
            "control": control,
            "value": value,
            "expectedRevision": revision(&state, control),
            "operationId": "op",
        });
        h.store.update_app_control(&operation, &|| true, false, None).unwrap();
        h.store.get_settings().unwrap()
    };
    for preset in aiden_theme::PRESETS {
        let theme = json!(preset.id.as_str());
        change("appearance.theme", theme.clone());
        for (control, value) in [
            ("appearance.dark.uiFont", json!("rounded")),
            ("appearance.light.codeFont", json!("menlo")),
            ("appearance.light.contrast", json!("72")),
            ("appearance.dark.translucentSidebar", json!(false)),
        ] {
            let state = change(control, value.clone());
            assert_eq!(app_control_value(&state, None, control), value, "{control}");
            assert_eq!(app_control_value(&state, None, "appearance.theme"), theme, "{control}");
        }
    }
    let state = change("appearance.theme", json!("aiden"));
    assert_eq!(app_control_value(&state, None, "appearance.light.contrast"), json!("45"), "a new theme starts anew");
}
