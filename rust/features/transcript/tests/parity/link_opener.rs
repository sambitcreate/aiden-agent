//! port-of: renderer/lib/link-opener.test.tsx

use aiden_browser::link_opener::{LinkOpenerEffect, LinkOpenerState, OpenLinkOptions};
use aiden_browser::link_routing::{BrowserLinkOpening, LinkModifiers};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::link_open::{open_context_menu, open_link};
use aiden_transcript_core::effects::TranscriptEffect;
use rune::Key;
use serde_json::json;

use crate::support::{H, count, messages, mount, press};

fn opened(h: &H) -> Vec<String> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            TranscriptEffect::OpenLink(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

fn mount_opener(
    preference: BrowserLinkOpening,
    surfaces: usize,
    blocked: bool,
    workspace_folder: Option<&str>,
    href: &str,
) -> H {
    let mut fake = FakeHost::new(
        "chat-1",
        messages(
            json!([{ "id": "m-1", "role": "assistant", "content": format!("See [link]({href})."), "createdAt": 1 }]),
        ),
    );
    fake.ui.link_opener = LinkOpenerState::new(Some("ws-1".to_owned()), preference);
    fake.ui.link_opener.workspace_folder = workspace_folder.map(str::to_owned);
    for _ in 0..surfaces {
        fake.ui.link_opener.register_surface();
    }
    if blocked {
        fake.ui.link_opener.register_blocker();
    }
    mount(fake)
}

fn click_href(h: &mut H, href: &str, options: OpenLinkOptions) -> bool {
    let mut handled = false;
    h.update(|host, tx| {
        handled = open_link(host, href, options.clone(), tx);
    });
    handled
}

fn context_menu_href(h: &mut H, href: &str, force_external: bool) -> bool {
    let mut opened = false;
    h.update(|host, tx| {
        opened = open_context_menu(host, href, force_external, tx);
    });
    opened
}

fn visual_caller(url: &str, preference: BrowserLinkOpening, surfaces: usize) -> H {
    let visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-caller",
        "title": "Caller",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [{
                "t": "Button",
                "k": "0.0",
                "p": { "action": { "act": "open", "url": { "op": "lit", "v": url } } },
                "c": [{ "t": "#text", "k": "0.0.0", "s": "visual" }]
            }]
        },
        "fallbackText": "Caller"
    });
    let mut fake = FakeHost::new(
        "chat-1",
        messages(json!([{ "id": "m-1", "role": "assistant", "content": "", "createdAt": 1, "uiVisuals": [visual] }])),
    );
    fake.ui.link_opener = LinkOpenerState::new(Some("ws-1".to_owned()), preference);
    for _ in 0..surfaces {
        fake.ui.link_opener.register_surface();
    }
    mount(fake)
}

/// ts: first click asks; remembered Aiden choice is saved and opens in the panel
#[test]
fn first_click_asks_remembered_aiden_choice_is_saved_and_opens_in_the_panel() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, false, None, "https://example.com/");
    let link = h.by_role("link", "link").expect("link");
    h.click_node(&link);
    press(&mut h, "Open in Aiden browser");
    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::SavePreference { preference: BrowserLinkOpening::Browser },
            LinkOpenerEffect::OpenInBrowser {
                workspace_id: "ws-1".to_owned(),
                url: "https://example.com/".to_owned(),
                chat_id: None,
            },
        ]
    );
    // Saved choice applies to the next click with no prompt, and actually opens.
    let link = h.by_role("link", "link").expect("link");
    h.click_node(&link);
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(h.state().link_effects.len(), 3);
    assert_eq!(
        h.state().link_effects[2],
        LinkOpenerEffect::OpenInBrowser {
            workspace_id: "ws-1".to_owned(),
            url: "https://example.com/".to_owned(),
            chat_id: None,
        }
    );
}

/// ts: without a browser surface (Settings, Bots) links go out with no prompt and no tab
#[test]
fn without_a_browser_surface_settings_bots_links_go_out_with_no_prompt_and_no_tab() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 0, false, None, "https://example.com/");
    let link = h.by_role("link", "link").expect("the Markdown link");
    h.click_node(&link);
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(opened(&h), vec!["https://example.com/".to_owned()]);
}

/// ts: a failed in-app open falls back to the system browser
#[test]
fn a_failed_in_app_open_falls_back_to_the_system_browser() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 1, false, None, "https://example.com/");
    h.update(|host, _| {
        host.fail_browser_open = Some("Close a browser tab before opening more than 24.".to_owned());
    });
    let link = h.by_role("link", "link").unwrap();
    h.click_node(&link);
    assert!(matches!(h.state().link_effects[0], LinkOpenerEffect::OpenInBrowser { .. }));
    assert_eq!(h.state().link_effects[1], LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() });
}

/// ts: loopback opens in Aiden even when the preference is external; auth links go out
#[test]
fn loopback_opens_in_aiden_even_when_the_preference_is_external_auth_links_go_out() {
    let mut h = mount_opener(BrowserLinkOpening::External, 1, false, None, "http://localhost:5173/");
    assert!(click_href(&mut h, "http://localhost:5173/", OpenLinkOptions::default()));
    assert!(click_href(
        &mut h,
        "https://accounts.example.com/",
        OpenLinkOptions { force_external: true, ..OpenLinkOptions::default() }
    ));
    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::OpenInBrowser {
                workspace_id: "ws-1".to_owned(),
                url: "http://localhost:5173/".to_owned(),
                chat_id: None,
            },
            LinkOpenerEffect::OpenExternal { url: "https://accounts.example.com/".to_owned() },
        ]
    );
}

/// ts: app routes and modified clicks are left alone
#[test]
fn app_routes_and_modified_clicks_are_left_alone() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 1, false, None, "https://example.com/");
    assert!(!click_href(
        &mut h,
        "https://example.com/",
        OpenLinkOptions { ignored_click: true, ..OpenLinkOptions::default() }
    ));
    assert!(!click_href(&mut h, "/settings", OpenLinkOptions::default()));
    assert!(h.state().link_effects.is_empty());
}

/// ts: a link-preference event updates how the next click routes, without relaunch
#[test]
fn a_link_preference_event_updates_how_the_next_click_routes_without_relaunch() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 0, false, None, "https://example.com/");
    h.update(|host, _| {
        host.ui.link_opener.on_preference_event(BrowserLinkOpening::External);
    });
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(h.state().link_effects, vec![LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() }]);
}

/// ts: right-click offers both destinations and copy
#[test]
fn right_click_offers_both_destinations_and_copy() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, false, None, "https://example.com/");
    assert!(context_menu_href(&mut h, "https://example.com/", false));
    assert!(h.by_role("menuitem", "Open in Aiden browser").is_some());
    assert!(h.by_role("menuitem", "Copy link").is_some());
    let ext = h.by_role("menuitem", "Open in system browser").expect("Open in system browser");
    h.click_node(&ext);
    assert_eq!(h.state().link_effects, vec![LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() }]);
}

/// ts: a link with a registered surface still goes external with no prompt while a blocker (onboarding) is active
#[test]
fn a_link_with_a_registered_surface_still_goes_external_with_no_prompt_while_a_blocker_onboarding_is_active() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, true, None, "https://example.com/");
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(h.state().link_effects, vec![LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() }]);
}

/// ts: deactivating the browser surface sends later links out with no prompt
#[test]
fn deactivating_the_browser_surface_sends_later_links_out_with_no_prompt() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 1, false, None, "https://example.com/");
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    h.update(|host, _| host.ui.link_opener.unregister_surface());
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::OpenInBrowser {
                workspace_id: "ws-1".to_owned(),
                url: "https://example.com/".to_owned(),
                chat_id: None,
            },
            LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() },
        ]
    );
}

/// ts: unmounting the only registered surface sends later links out with no prompt
#[test]
fn unmounting_the_only_registered_surface_sends_later_links_out_with_no_prompt() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 1, false, None, "https://example.com/");
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    h.update(|host, _| host.ui.link_opener.unregister_surface());
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::OpenInBrowser {
                workspace_id: "ws-1".to_owned(),
                url: "https://example.com/".to_owned(),
                chat_id: None,
            },
            LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() },
        ]
    );
}

/// ts: with two registered surfaces, one unmounting leaves the panel available
#[test]
fn with_two_registered_surfaces_one_unmounting_leaves_the_panel_available() {
    let mut h = mount_opener(BrowserLinkOpening::Browser, 2, false, None, "https://example.com/");
    h.update(|host, _| host.ui.link_opener.unregister_surface());
    assert!(click_href(&mut h, "https://example.com/", OpenLinkOptions::default()));
    assert_eq!(
        h.state().link_effects,
        vec![LinkOpenerEffect::OpenInBrowser {
            workspace_id: "ws-1".to_owned(),
            url: "https://example.com/".to_owned(),
            chat_id: None,
        }]
    );
}

/// ts: useLinkOpener outside the provider sends http(s) and mailto out, and leaves other hrefs alone
#[test]
fn use_link_opener_outside_the_provider_sends_http_s_and_mailto_out_and_leaves_other_hrefs_alone() {
    let plain = LinkModifiers::default();
    assert_eq!(
        LinkOpenerState::open_link_outside_provider("https://example.com/", plain),
        Some(LinkOpenerEffect::OpenExternal { url: "https://example.com/".to_owned() })
    );
    assert_eq!(
        LinkOpenerState::open_link_outside_provider("mailto:a@example.com", plain),
        Some(LinkOpenerEffect::OpenExternal { url: "mailto:a@example.com".to_owned() })
    );
    assert_eq!(LinkOpenerState::open_link_outside_provider("/settings", plain), None);
}

/// ts: Cancel on the dialog opens nothing
#[test]
fn cancel_on_the_dialog_opens_nothing() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, false, None, "https://example.com/");
    let link = h.by_role("link", "link").unwrap();
    h.click_node(&link);
    assert!(h.by_role("dialog", "Open this link?").is_some());
    press(&mut h, "Cancel");
    assert!(h.by_role("dialog", "Open this link?").is_none());
    assert!(h.state().link_effects.is_empty());
}

/// ts: right-click: the Aiden item is disabled with no surface, and absent for mailto
#[test]
fn right_click_the_aiden_item_is_disabled_with_no_surface_and_absent_for_mailto() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 0, false, None, "https://example.com/");
    assert!(context_menu_href(&mut h, "https://example.com/", false));
    assert!(h.by_role("menuitem", "Open in Aiden browser").is_some(), "Open in Aiden browser");
    assert!(
        crate::support::has_state(&h, "menuitem", "Open in Aiden browser", "disabled"),
        "Aiden browser item must be disabled with no surface"
    );
    h.rt.key(Key::Escape.into());
    h.settle();

    assert!(context_menu_href(&mut h, "mailto:a@example.com", false));
    assert!(h.by_role("menuitem", "Open in system browser").is_some());
    assert!(h.by_role("menuitem", "Open in Aiden browser").is_none());
    assert!(h.state().link_effects.is_empty());
}

/// ts: openLink with forcePrompt asks even when a preference is saved, without remember
#[test]
fn open_link_with_force_prompt_asks_even_when_a_preference_is_saved_without_remember() {
    let mut h = visual_caller("https://example.com/x", BrowserLinkOpening::Browser, 1);
    press(&mut h, "visual");
    assert_eq!(count(&h, "dialog", "Open this link?"), 1);
    assert_eq!(count(&h, "checkbox", "Remember my choice"), 0);
    assert!(opened(&h).is_empty(), "nothing opens before the reader chooses");
    press(&mut h, "Open in system browser");
    assert_eq!(opened(&h), vec!["https://example.com/x".to_owned()]);
}

/// ts: chat links to local files: HTML previews in Aiden, other files and folders open in Files
#[test]
fn chat_links_to_local_files_html_previews_in_aiden_other_files_and_folders_open_in_files() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, false, Some("/Users/me/prompt-lab"), "https://example.com/");
    assert!(click_href(&mut h, "file:///Users/me/prompt-lab/thermostat/index.html", OpenLinkOptions::default()));
    assert!(click_href(&mut h, "thermostat/style.css", OpenLinkOptions::default()));
    assert!(click_href(&mut h, "/Users/me/prompt-lab/thermostat/", OpenLinkOptions::default()));
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::PreviewFile {
                workspace_id: "ws-1".to_owned(),
                path: "/Users/me/prompt-lab/thermostat/index.html".to_owned(),
                chat_id: None,
            },
            LinkOpenerEffect::OpenInFiles { workspace_path: "thermostat/style.css".to_owned() },
            LinkOpenerEffect::OpenInFiles { workspace_path: "thermostat".to_owned() },
        ]
    );
    // File outside workspace explains why instead of silently doing nothing.
    assert!(click_href(&mut h, "file:///etc/hosts", OpenLinkOptions::default()));
    assert_eq!(
        h.state().link_effects.last(),
        Some(&LinkOpenerEffect::ToastError("Aiden can only open files inside this workspace.".to_owned()))
    );
}

/// ts: right-click on a chat file link offers the Aiden browser, the system browser, Files and Copy path
#[test]
fn right_click_on_a_chat_file_link_offers_the_aiden_browser_the_system_browser_files_and_copy_path() {
    let mut h = mount_opener(BrowserLinkOpening::Ask, 1, false, Some("/Users/me/prompt-lab"), "https://example.com/");

    assert!(context_menu_href(&mut h, "file:///Users/me/prompt-lab/thermostat/index.html", false));
    let ext = h.by_role("menuitem", "Open in system browser").unwrap();
    h.click_node(&ext);

    assert!(context_menu_href(&mut h, "file:///Users/me/prompt-lab/thermostat/index.html", false));
    let aiden = h.by_role("menuitem", "Open in Aiden browser").unwrap();
    h.click_node(&aiden);

    assert_eq!(
        h.state().link_effects,
        vec![
            LinkOpenerEffect::OpenFileExternal {
                workspace_id: "ws-1".to_owned(),
                workspace_path: "thermostat/index.html".to_owned(),
            },
            LinkOpenerEffect::PreviewFile {
                workspace_id: "ws-1".to_owned(),
                path: "/Users/me/prompt-lab/thermostat/index.html".to_owned(),
                chat_id: None,
            },
        ]
    );

    // Non-HTML files open in Files; system browser is offered only for documents it can show.
    assert!(context_menu_href(&mut h, "file:///Users/me/prompt-lab/thermostat/style.css", false));
    assert!(h.by_role("menuitem", "Copy path").is_some());
    assert!(h.by_role("menuitem", "Open in system browser").is_none());
    let files = h.by_role("menuitem", "Open in Files").unwrap();
    h.click_node(&files);
    assert_eq!(
        h.state().link_effects[2],
        LinkOpenerEffect::OpenInFiles { workspace_path: "thermostat/style.css".to_owned() }
    );
}
