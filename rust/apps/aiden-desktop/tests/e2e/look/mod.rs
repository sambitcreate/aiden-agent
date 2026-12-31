//! rust-only e2e: a walk through the pages, menus and dialogs that have no golden picture of
//! React. `rust/tools/reference-shots/stories/look/tour.json` says what a person does at every
//! stop; the Rust app must offer the same controls under the same names. With `AIDEN_SNAP_DIR`
//! every stop also writes a picture, to lay beside the one `tour.mjs` makes of Electron's app.
//! `AIDEN_LOOK_ONLY=a,b` walks only the stops whose names start so.

use std::path::Path;

use aiden_e2e::{AppHarness, Options};
use aiden_settings_core::section::parse_settings_section;
use aiden_ui::components::overlay::DialogSize;
use serde_json::Value;

mod live;
mod seed;
mod windows;

/// Writes `<name>-<theme>.png`, and the words on it as `.txt`, when `AIDEN_SNAP_DIR` is set.
fn snap(app: &mut AppHarness, stop: &Value, theme: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    drop(std::fs::create_dir_all(&dir));
    if stop["keepPointer"] != true {
        app.h.rt.pointer_move(1.0, 1.0);
    }
    for _ in 0..60 {
        app.pump();
    }
    app.h.settle();
    let file = Path::new(&dir).join(format!("{}-{theme}.png", stop["name"].as_str().unwrap_or("stop")));
    let words: Vec<String> = app.h.elements().into_iter().flat_map(|e| [e.text, e.label]).flatten().collect();
    drop(std::fs::write(file.with_extension("txt"), words.join("\n")));
    drop(app.h.snap_to(file));
}

fn size(stop: &Value, tour: &Value) -> (f32, f32) {
    let text = stop["size"].as_str().or(tour["size"].as_str()).expect("a size");
    let (width, height) = text.split_once('x').expect("WxH");
    (width.parse().expect("a width"), height.parse().expect("a height"))
}

fn launch(stop: &Value, tour: &Value, dark: bool) -> AppHarness {
    // Loopback only: the walk opens "Add device", which else scans the network and the tailnet.
    let mut options = Options {
        dark,
        viewport: size(stop, tour),
        ..Options::default().with_workspace("Aiden").golden().with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1")
    };
    if stop["seed"] == "full" {
        options.workspaces.push("Shop".to_owned());
    }
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    if stop["seed"] == "full" {
        app = seed::used_profile(app);
    }
    if stop["name"] == "voice-history" {
        seed::dictations(&mut app);
    }
    app.wait_for_toasts_to_clear();
    app
}

/// Goes where React's stop starts, the way a person gets there.
fn go(app: &mut AppHarness, path: &str) {
    if let Some(section) = path.strip_prefix("/settings?section=") {
        crate::open_settings_section(app, parse_settings_section(section).expect("a Settings section"));
    } else if path == "/chat/look-launch" {
        app.click_button("Plan the launch checklist");
    } else if path == "/scheduled" {
        app.click_button("Scheduled");
    } else if path == "/profile" {
        app.click_button("Profile");
    }
    app.pump();
}

/// The element a person would call `name`; a name that ends in "…*" is only its start.
fn find(app: &AppHarness, role: &str, name: &str) -> bool {
    match name.strip_suffix("…*") {
        _ if role == "text" => app.has_text(name),
        Some(start) => app.starting_with(role, start).is_some(),
        None => app.role(role, name).is_some(),
    }
}

fn step(app: &mut AppHarness, step: &Value) -> Result<(), String> {
    let of = |kind: &str| {
        let words = step[kind].as_array()?;
        Some((words[0].as_str()?.to_owned(), words[1].as_str()?.to_owned()))
    };
    if step["only"] == "react" || step.get("emit").is_some() {
        return Ok(());
    }
    for kind in ["click", "rightClick", "hover", "wait", "fill"] {
        let Some((role, name)) = of(kind) else { continue };
        if !app.try_wait_until(3_000, &|a| find(a, &role, &name)) {
            let mut there: Vec<String> = app.all(&role).iter().filter_map(|n| n.name().map(str::to_owned)).collect();
            there.dedup();
            return Err(format!("no {role} {name:?}; there are {there:?}"));
        }
        match kind {
            // A link is a run of words inside its paragraph.
            "click" if role == "link" => {
                let node = app.role(&role, &name).ok_or("gone again")?;
                app.h.click_node(&node);
            }
            "click" | "fill" => match name.strip_suffix("…*") {
                Some(start) => app.click_starting(&role, start),
                None => app.click_role(&role, &name),
            },
            "rightClick" | "hover" => {
                let node = app.role(&role, &name).ok_or("gone again")?;
                let (x, y) = node.center();
                app.h.hover_at(x, y);
                if kind == "rightClick" {
                    app.h.rt.secondary_down(x, y);
                    app.h.rt.secondary_up(x, y);
                    app.h.rt.frame(0.0);
                }
            }
            _ => {}
        }
        if kind == "fill" {
            app.press("mod+a");
            app.type_text(step["fill"][2].as_str().unwrap_or_default());
        }
    }
    if let Some((role, name)) = of("gone")
        && !app.try_wait_until(3_000, &|a| !find(a, &role, &name))
    {
        return Err(format!("{role} {name:?} is still there"));
    }
    if let Some(text) = step["type"].as_str() {
        app.type_text(text);
    }
    if let Some(chord) = step["press"].as_str() {
        app.press(&chord.to_lowercase().replace("escape", "Escape").replace("enter", "Enter"));
    }
    app.pump();
    Ok(())
}

/// A dialog of the shared sizes stands whole in the middle of the window.
fn dialog_trouble(app: &AppHarness) -> Option<String> {
    let (width, height) = app.options().viewport;
    let widths = [DialogSize::Default, DialogSize::Large, DialogSize::Wide].map(|size| size.width(width));
    app.h.elements().into_iter().filter(|e| e.role == "dialog" && !e.exiting).find_map(|e| {
        let [x, y, w, h] = e.rect;
        if !widths.iter().any(|known| (known - w).abs() < 0.5) {
            return None;
        }
        let centred = (x + w / 2.0 - width / 2.0).abs() < 1.0 && (y + h / 2.0 - height / 2.0).abs() < 1.0;
        let whole = y >= 0.0 && y + h <= height;
        (!centred || !whole).then(|| format!("{:?} is at {:?} in {width}x{height}", e.label, e.rect))
    })
}

fn walk(dark: bool, theme: &str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/reference-shots/stories/look/tour.json");
    let tour: Value = serde_json::from_str(&std::fs::read_to_string(file).expect("tour.json")).expect("JSON");
    let only = crate::snap_env("AIDEN_LOOK_ONLY");
    let mut missed = Vec::new();
    let mut settings: Option<AppHarness> = None;
    for stop in tour["stops"].as_array().expect("stops") {
        let name = stop["name"].as_str().expect("a name");
        // `windows.rs`, `live.rs` and the tests of the updater and of pairing picture these.
        if stop["window"].is_string() {
            continue;
        }
        if only.as_deref().is_some_and(|only| !only.split(',').any(|start| name.starts_with(start))) {
            continue;
        }
        // The plain Settings pages share one app: opening them one after the other is a check too.
        let steps = stop["steps"].as_array().cloned().unwrap_or_default();
        let plain = name.starts_with("settings-") && stop["seed"].is_null() && steps.is_empty();
        let mut app = match settings.take() {
            Some(app) if plain => app,
            _ => launch(stop, &tour, dark),
        };
        go(&mut app, stop["path"].as_str().unwrap_or("/"));
        for one in &steps {
            if let Err(why) = step(&mut app, one) {
                missed.push(format!("{name}: {why}"));
                break;
            }
        }
        snap(&mut app, stop, theme);
        missed.extend(dialog_trouble(&app).map(|trouble| format!("{name}: {trouble}")));
        settings = plain.then_some(app);
    }
    assert!(missed.is_empty(), "stops the walk could not reach, and dialogs out of place:\n{}", missed.join("\n"));
}

#[test]
fn every_page_and_dialog_of_the_walk_opens_by_its_name_in_electron() {
    walk(false, "light");
}

#[test]
fn the_walk_in_dark_colours() {
    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        walk(true, "dark");
    }
}
