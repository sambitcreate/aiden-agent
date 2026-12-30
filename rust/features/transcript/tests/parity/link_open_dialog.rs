//! port-of: renderer/components/link-open-dialog.test.tsx

use aiden_browser::link_opener::{LinkOpenChoice, LinkOpenTarget};
use aiden_feature_transcript::link_open::link_open_dialog;
use aiden_markdown::MarkdownTheme;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use rune::{Cx, El, Key};

struct DialogHarness {
    url: String,
    rememberable: bool,
    in_app: bool,
    remember: bool,
    choices: Vec<LinkOpenChoice>,
    copied: Vec<String>,
    cancelled: usize,
}

fn view(s: &DialogHarness, _cx: &mut Cx<DialogHarness>) -> El {
    let theme = MarkdownTheme::fallback(Scheme::Light);
    link_open_dialog::<DialogHarness>(
        &s.url,
        s.rememberable,
        s.in_app,
        s.remember,
        &theme,
        (900.0, 700.0),
        |s| s.remember = !s.remember,
        |s, choice, _| s.choices.push(choice),
        |s, url, _| s.copied.push(url),
        |s, _| s.cancelled += 1,
    )
}

fn setup(rememberable: bool, in_app: bool) -> Harness<DialogHarness> {
    let mut h = Harness::mount(
        DialogHarness {
            url: "https://docs.example.com/guide?x=1".to_owned(),
            rememberable,
            in_app,
            remember: true,
            choices: Vec::new(),
            copied: Vec::new(),
            cancelled: 0,
        },
        view,
        (900.0, 700.0),
        false,
    );
    h.update(|_, _| {});
    h
}

fn all_text(h: &Harness<DialogHarness>) -> String {
    h.elements().into_iter().filter_map(|e| e.text.or(e.label)).collect::<Vec<_>>().join("\n")
}

/// ts: shows the host and full URL and remembers by default
#[test]
fn shows_the_host_and_full_url_and_remembers_by_default() {
    let mut h = setup(true, true);
    assert!(h.by_role("dialog", "Open this link?").is_some());
    let text = all_text(&h);
    assert!(text.contains("docs.example.com"), "{text}");
    assert!(text.contains("https://docs.example.com/guide?x=1"), "{text}");
    let _remember = h.by_role("checkbox", "Remember my choice").expect("remember checkbox");
    assert!(h.state().remember);
    assert!(text.contains("You can change this in Settings → Preferences → Appearance."), "{text}");
    let btn = h.by_role("button", "Open in Aiden browser").expect("Open in Aiden browser");
    h.click_node(&btn);
    assert_eq!(h.state().choices, vec![LinkOpenChoice { target: LinkOpenTarget::Browser, remember: true }]);
}

/// ts: unchecking remember and choosing the system browser reports a one-off choice
#[test]
fn unchecking_remember_and_choosing_the_system_browser_reports_a_one_off_choice() {
    let mut h = setup(true, true);
    let remember = h.by_role("checkbox", "Remember my choice").unwrap();
    h.click_node(&remember);
    let btn = h.by_role("button", "Open in system browser").unwrap();
    h.click_node(&btn);
    assert_eq!(h.state().choices, vec![LinkOpenChoice { target: LinkOpenTarget::External, remember: false }]);
}

/// ts: model-generated links get no remember checkbox and Escape opens nothing
#[test]
fn model_generated_links_get_no_remember_checkbox_and_escape_opens_nothing() {
    let mut h = setup(false, true);
    assert!(h.by_role("checkbox", "Remember my choice").is_none());
    h.rt.key(Key::Escape.into());
    h.settle();
    assert!(h.state().choices.is_empty());
    assert_eq!(h.state().cancelled, 1);
}

/// ts: without the panel only the system browser is offered
#[test]
fn without_the_panel_only_the_system_browser_is_offered() {
    let mut h = setup(false, false);
    assert!(h.by_role("button", "Open in Aiden browser").is_none());
    let btn = h.by_role("button", "Open in system browser").unwrap();
    h.click_node(&btn);
    assert_eq!(h.state().choices, vec![LinkOpenChoice { target: LinkOpenTarget::External, remember: false }]);
}

/// ts: copy link copies the URL without choosing
#[test]
fn copy_link_copies_the_url_without_choosing() {
    let mut h = setup(true, true);
    let btn = h.by_role("button", "Copy link").unwrap();
    h.click_node(&btn);
    assert_eq!(h.state().copied, vec!["https://docs.example.com/guide?x=1".to_owned()]);
    assert!(h.state().choices.is_empty());
}
