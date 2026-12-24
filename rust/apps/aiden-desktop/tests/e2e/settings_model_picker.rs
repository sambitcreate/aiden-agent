//! port-of: tests/e2e/settings-model-picker.spec.ts

use aiden_core::Platform;
use aiden_e2e::{AppHarness, E2E_MODEL_DISPLAY_NAME, Options};
use aiden_feature_settings::appearance::MODE_GROUP_KEY;
use aiden_feature_settings::shell::{NAV_KEY, SEARCH_KEY};
use aiden_rune_test::Node;
use aiden_settings_core::SettingsSection;

const MODES: [&str; 3] = ["system", "light", "dark"];

fn sections() -> Vec<SettingsSection> {
    let mut sections = vec![
        SettingsSection::Providers,
        SettingsSection::AgentSlider,
        SettingsSection::Skills,
        SettingsSection::Mcp,
        SettingsSection::Websearch,
        SettingsSection::RemoteAccess,
        SettingsSection::ScheduledTasks,
    ];
    if cfg!(target_os = "macos") {
        sections.push(SettingsSection::ComputerUse);
    }
    sections.extend([
        SettingsSection::Voice,
        SettingsSection::Shortcut,
        SettingsSection::Appearance,
        SettingsSection::About,
    ]);
    sections
}

/// The Settings navigation's own button, not a page control of the same name.
fn nav_button(app: &AppHarness, name: &str) -> Option<Node> {
    let nav = format!("/{NAV_KEY}/");
    app.all("button").into_iter().find(|node| node.name() == Some(name) && node.info.path.contains(&nav))
}

fn open_section(app: &mut AppHarness, section: SettingsSection) {
    crate::open_settings_section(app, section);
    let page = aiden_settings_core::section::page_for(section);
    let key = aiden_feature_settings::shell::nav_key(page.id);
    // `aria-current="page"`.
    app.wait_until(&format!("{} is the current page", page.title), |a| {
        any_node(&a.h.a11y(), &|node| node["key"] == key.as_str() && node["current"] == "page")
    });
}

/// Whether the accessibility tree under `node` holds one that satisfies `pred`.
fn any_node(node: &serde_json::Value, pred: &dyn Fn(&serde_json::Value) -> bool) -> bool {
    pred(node) || node["children"].as_array().is_some_and(|children| children.iter().any(|child| any_node(child, pred)))
}

/// A page heading at `level` named `name`.
fn heading(app: &AppHarness, level: u64, name: &str) -> bool {
    any_node(&app.h.a11y(), &|node| {
        node["role"] == "heading" && node["name"] == name && node["level"].as_u64() == Some(level)
    })
}

fn focused_heading(app: &AppHarness, name: &str) -> bool {
    app.role("heading", name).is_some_and(|node| node.info.focused)
}

fn assert_rendered(app: &mut AppHarness, section: SettingsSection) {
    match section {
        SettingsSection::Providers => {
            app.wait_until("Models & Providers heading", |a| heading(a, 1, "Models & Providers"));
            app.wait_until("Connect another AI", |a| a.button("Connect another AI").is_some());
        }
        SettingsSection::AgentSlider => {
            app.wait_until("Agent Slider tab", |a| a.has_state("tab", "Agent Slider", "selected"));
            assert!(heading(app, 1, "Models & Providers"));
            // Onboarding seeded the slider, so the editor shows its preview.
            assert!(app.role("slider", "Agent Slider").is_some(), "the seeded slider's preview");
        }
        SettingsSection::Skills => app.wait_until("the Skills page", |a| {
            heading(a, 1, "Skills & Connectors")
                && a.has_text_containing("Reusable instruction sets the assistant can invoke")
        }),
        SettingsSection::Mcp => {
            app.wait_until("the Connectors tab", |a| {
                heading(a, 1, "Skills & Connectors") && a.has_state("tab", "Connectors", "selected")
            });
            assert!(app.role("searchbox", "Search connectors").is_some());
        }
        SettingsSection::RemoteAccess => {
            app.wait_until("the Connections page", |a| heading(a, 1, "Connections"));
            assert!(app.button("Connect a device").is_some());
            // UI-14 (#1132): master Remote Access switch sits in the top computer FieldSet.
            app.wait_until("the Remote Access switch", |a| a.role("switch", "Enable Aiden Remote Access").is_some());
            assert!(!app.has_state("switch", "Enable Aiden Remote Access", "checked"), "Remote Access starts off");
            assert!(app.has_text("Off"));
        }
        SettingsSection::ComputerUse => {
            app.wait_until("the Devices & Bots page", |a| heading(a, 1, "Devices & Bots"));
            assert!(app.has_state("tab", "Computer Use", "selected"));
            if app.role("tab", "Bot computers").is_some() {
                app.click_role("tab", "Bot computers");
                app.wait_until("the Bot computers tab", |a| a.has_state("tab", "Bot computers", "selected"));
                assert!(heading(app, 1, "Devices & Bots"));
            }
        }
        SettingsSection::Voice => {
            app.wait_until("the voice rows", |a| heading(a, 2, "Use your voice"));
            app.click_role("tab", "Aiden Live");
            app.wait_until("the Beta badge", |a| a.has_text("Beta"));
            assert!(heading(app, 1, "Voice & Speech"));
        }
        other => {
            let title = aiden_settings_core::section::page_for(other).title;
            app.wait_until(title, |a| heading(a, 1, title));
        }
    }
}

/// `expectSquircleButtons`: every full-size button carries the shared control shape, so none of
/// them is drawn with square corners.
fn assert_button_shapes(app: &AppHarness, section: &str) {
    for button in app.all("button") {
        let [_, _, width, height] = button.info.rect;
        if width >= 40.0 && (28.0..=48.0).contains(&height) && button.info.fill.a > 0.0 {
            assert!(button.info.radius > 0.0, "{section}: {:?} has square corners", button.name());
        }
    }
}

/// Elements drawn inside the option `mode` of the Theme mode group.
fn inside_mode(app: &AppHarness, mode: &str) -> Vec<Node> {
    let option = app.h.by_key(&format!("{MODE_GROUP_KEY}-{mode}")).unwrap_or_else(|| panic!("the {mode} option"));
    let prefix = format!("{}/", option.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|info| !info.inert && !info.exiting && info.path.starts_with(&prefix))
        .map(|info| Node { info })
        .collect()
}

/// The preview pictures of a mode: one scene for Light and Dark, two for System.
fn scenes(app: &AppHarness, mode: &str) -> Vec<Node> {
    inside_mode(app, mode)
        .into_iter()
        .filter(|node| node.info.rect[2] > 40.0 && node.info.rect[3] > 40.0 && node.info.fill.a > 0.0)
        .collect()
}

fn scene_color(app: &AppHarness, mode: &str) -> rune::Color {
    scenes(app, mode).first().unwrap_or_else(|| panic!("the {mode} preview keeps its size")).info.fill
}

/// The fill behind a mode's label (its text's own row).
fn label_fill(app: &AppHarness, mode: &str) -> rune::Color {
    let nodes = inside_mode(app, mode);
    let label = nodes.iter().find(|node| node.info.text.is_some()).unwrap_or_else(|| panic!("the {mode} label"));
    let parent = label.info.path.rsplit_once('/').map(|(parent, _)| parent.to_owned()).unwrap_or_default();
    nodes.iter().find(|node| node.info.path == parent).unwrap_or_else(|| panic!("the {mode} label row")).info.fill
}

/// Every preview keeps its size, and exactly the selected mode's label is filled.
fn assert_resting_previews(app: &mut AppHarness, selected: &str) {
    app.advance_clock(400);
    for mode in MODES {
        assert!(!scenes(app, mode).is_empty(), "the {mode} preview keeps its size");
    }
    let fill = label_fill(app, selected);
    assert!(fill.a > 0.0, "the selected mode is filled");
    for mode in MODES.into_iter().filter(|mode| *mode != selected) {
        assert_ne!(label_fill(app, mode), fill, "{mode} is not drawn as selected");
    }
}

/// The light and dark pictures show their own scheme whichever one the app wears.
fn assert_mode_previews(app: &mut AppHarness) {
    let shown = MODES
        .into_iter()
        .find(|mode| {
            let name = format!("{}{}", mode[..1].to_uppercase(), &mode[1..]);
            app.has_state("radio", &name, "checked")
        })
        .expect("one mode is checked");
    assert_resting_previews(app, shown);
    let before = (scene_color(app, "light"), scene_color(app, "dark"));
    assert_ne!(before.0, before.1);
    for (mode, name, dark) in [("dark", "Dark", true), ("light", "Light", false)] {
        app.click_role("radio", name);
        app.wait_until(name, |a| a.state().shell.dark == dark && a.has_state("radio", name, "checked"));
        assert_resting_previews(app, mode);
        assert_button_shapes(app, "Appearance");
        assert_eq!((scene_color(app, "light"), scene_color(app, "dark")), before, "{name} leaves the previews alone");
    }
}

fn assert_web_search_flow(app: &mut AppHarness) {
    const POLICY: &str = "Web Search routing policy";
    assert!(app.has_text("Current search setup"));
    assert!(app.role("radiogroup", POLICY).is_none());
    let routing = app.starting_with("button", "Routing options").expect("Routing options");
    let name = routing.name().unwrap_or_default().to_owned();
    assert!(!app.has_state("button", &name, "expanded"));
    app.click_starting("button", "Routing options");
    app.wait_until("the routing policy", |a| a.role("radiogroup", POLICY).is_some());
    app.click_starting("button", "Routing options");
    app.wait_until("the routing policy closes", |a| a.role("radiogroup", POLICY).is_none());

    // Each step down focuses the new heading, and each step back the control that led there.
    app.click_starting("button", "Browse providers");
    app.wait_until("Browse providers takes focus", |a| focused_heading(a, "Browse providers"));
    assert!(heading(app, 1, "Browse providers"));
    let exa = app.starting_with("button", "Exa").expect("the Exa row").key().to_owned();
    app.click_key(&exa);
    app.wait_until("Exa takes focus", |a| focused_heading(a, "Exa"));
    app.click_button("All providers");
    app.wait_until("focus returns to Exa", |a| a.h.focused().as_deref() == Some(exa.as_str()));
    app.click_button("Back to Web Search");
    app.wait_until("focus returns to Browse providers", |a| {
        a.h.focused_node().is_some_and(|node| node.name().is_some_and(|name| name.starts_with("Browse providers")))
    });
}

/// What Linux leaves out, and what it offers instead.
fn assert_linux_pages(app: &mut AppHarness) {
    open_section(app, SettingsSection::Providers);
    assert!(app.button("Refresh Apple Foundation Models status").is_none());
    open_section(app, SettingsSection::Appearance);
    assert!(!app.has_text("Dock icon"));
    open_section(app, SettingsSection::Voice);
    assert!(!app.has_text("Accessibility access"));
    let source = app.all("combobox").into_iter().next().expect("the voice source").key().to_owned();
    app.click_key(&source);
    app.click_role("option", "On this computer · Private");
    app.wait_until("the paste method", |a| a.role("combobox", "Dictation paste method").is_some());
    assert!(app.has_text("Paste tool"));
    open_section(app, SettingsSection::About);
    app.wait_until("Open releases", |a| a.role("link", "Open releases").is_some());
}

fn model_trigger(app: &AppHarness) -> Node {
    app.starting_with("button", "Selected model:").expect("the model button")
}

/// Opens the model popover and presses Enter on "Other models…".
fn open_other_models(app: &mut AppHarness) {
    let trigger = model_trigger(app).key().to_owned();
    app.click_key(&trigger);
    app.wait_until("Other models…", |a| a.starting_with("button", "Other models").is_some());
    let other = app.starting_with("button", "Other models").expect("Other models…").key().to_owned();
    app.h.focus(&other);
    app.press("Enter");
    app.wait_until("the filter takes focus", |a| {
        a.role("combobox", "Chat model").is_some_and(|node| node.info.focused)
    });
}

/// ts: every Settings destination renders and a one-model local inventory stays usable
#[test]
fn every_settings_destination_renders_and_a_one_model_local_inventory_stays_usable() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let linux = Platform::current() == Platform::Linux;
    if linux {
        assert!(app.button("Bots").is_some());
    }

    app.click_button("Settings");
    app.wait_until("Search settings", |a| a.role("searchbox", "Search settings").is_some());
    app.fill(SEARCH_KEY, "not-a-real-settings-section");
    app.wait_until("no match", |a| a.has_text_containing("No settings match “not-a-real-settings-section”"));
    app.press("Escape");
    app.wait_until("Escape clears the search", |a| nav_button(a, "Models & Providers").is_some());
    assert!(app.state().settings_ui.search.text.is_empty());
    if linux {
        assert!(nav_button(&app, "Computers & VMs").is_none() && nav_button(&app, "Computer Use").is_none());
    }

    for section in sections() {
        open_section(&mut app, section);
        assert_rendered(&mut app, section);
        assert_button_shapes(&app, section.id());
        match section {
            SettingsSection::Appearance => assert_mode_previews(&mut app),
            SettingsSection::Websearch => assert_web_search_flow(&mut app),
            _ => {}
        }
    }
    if linux {
        assert_linux_pages(&mut app);
    }

    // The local connection's editor: its address, no key field, and focus back where it was.
    open_section(&mut app, SettingsSection::Providers);
    let manage = "provider-manage-custom:lmstudio";
    app.click_key(manage);
    let dialog = "Configure LM Studio (local)";
    app.wait_until(dialog, |a| a.role("dialog", dialog).is_some());
    let base_url = app.provider.base_url();
    assert!(app.role("group", "Base URL").is_some() || app.has_text("Base URL"));
    assert!(app.has_text(&base_url), "the editor shows {base_url}");
    assert!(app.has_text("No authentication"));
    assert!(app.role("textbox", "API key").is_none(), "no key field without authentication");
    assert!(app.button("Discover models").is_some());
    app.press("Escape");
    app.wait_until("the editor closes", |a| a.role("dialog", dialog).is_none());
    assert_eq!(app.h.focused().as_deref(), Some(manage));

    app.click_button("Back to app");
    app.wait_until("the model button", |a| a.starting_with("button", "Selected model:").is_some());

    // Escape steps back to the slider, then closes the popover.
    open_other_models(&mut app);
    app.type_text("this-model-does-not-exist");
    app.wait_until("No models found.", |a| a.has_text("No models found."));
    app.press("Escape");
    app.wait_until("back on the slider", |a| a.role("combobox", "Chat model").is_none());
    app.press("Escape");
    app.wait_until("focus returns to the model button", |a| model_trigger(a).info.focused);

    open_other_models(&mut app);
    let options = app.all("option");
    assert_eq!(options.len(), 1, "one model, one row");
    let row = options[0].name().unwrap_or_default().to_owned();
    assert!(row.contains(E2E_MODEL_DISPLAY_NAME), "{row}");
    assert!(app.has_state("option", &row, "selected"), "the only model is highlighted");
    app.press("Enter");
    app.wait_until("the model stays chosen", |a| {
        a.role("combobox", "Chat model").is_none()
            && a.starting_with("button", "Selected model:").is_some_and(|node| {
                let name = node.name().unwrap_or_default();
                let rest = name.strip_prefix(&format!("Selected model: {E2E_MODEL_DISPLAY_NAME}"));
                rest.and_then(|rest| rest.strip_suffix(". Choose a model."))
                    .is_some_and(|extra| extra.is_empty() || extra.ends_with(" on the Agent Slider"))
            })
    });

    // A mode chosen in Appearance is still chosen after visiting another page.
    app.click_button("Settings");
    app.wait_until("Settings", |a| nav_button(a, "Preferences").is_some());
    open_section(&mut app, SettingsSection::Appearance);
    app.click_role("radio", "Dark");
    app.wait_until("Dark", |a| a.has_state("radio", "Dark", "checked"));
    open_section(&mut app, SettingsSection::Providers);
    open_section(&mut app, SettingsSection::Appearance);
    assert!(app.has_state("radio", "Dark", "checked"));
}
