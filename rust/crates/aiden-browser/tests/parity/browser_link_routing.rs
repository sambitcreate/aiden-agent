//! port-of: renderer/lib/browser-link-routing.test.ts

use aiden_browser::link_routing::{
    BrowserLinkOpening, LinkModifiers, LinkRoute, LinkRouteInput, is_loopback_host, resolve_link_open,
    workspace_relative_path,
};

const PLAIN: LinkModifiers = LinkModifiers { meta_key: false, ctrl_key: false };
const CMD: LinkModifiers = LinkModifiers { meta_key: true, ctrl_key: false };

fn route(href: &str, pref: BrowserLinkOpening, available: bool) -> Option<LinkRoute> {
    resolve_link_open(&LinkRouteInput {
        href,
        modifiers: PLAIN,
        preference: pref,
        browser_available: available,
        force_external: false,
        force_prompt: false,
        workspace_folder: None,
    })
}

/// ts: the preference decides a plain web link, and ask prompts with remember
#[test]
fn the_preference_decides_a_plain_web_link_and_ask_prompts_with_remember() {
    assert_eq!(
        route("https://example.com/", BrowserLinkOpening::Ask, true),
        Some(LinkRoute::Ask { url: "https://example.com/".to_owned(), remember: true, in_app: true })
    );
    assert_eq!(
        route("https://example.com/", BrowserLinkOpening::Browser, true),
        Some(LinkRoute::Browser { url: "https://example.com/".to_owned() })
    );
    assert_eq!(
        route("https://example.com/", BrowserLinkOpening::External, true),
        Some(LinkRoute::External { url: "https://example.com/".to_owned() })
    );
}

/// ts: cmd or ctrl flips the destination and never prompts
#[test]
fn cmd_or_ctrl_flips_the_destination_and_never_prompts() {
    let r = |preference, modifiers| {
        resolve_link_open(&LinkRouteInput {
            href: "https://example.com/",
            modifiers,
            preference,
            browser_available: true,
            force_external: false,
            force_prompt: false,
            workspace_folder: None,
        })
    };
    assert!(matches!(r(BrowserLinkOpening::Browser, CMD), Some(LinkRoute::External { .. })));
    assert!(matches!(r(BrowserLinkOpening::External, CMD), Some(LinkRoute::Browser { .. })));
    assert!(matches!(
        r(BrowserLinkOpening::Ask, LinkModifiers { meta_key: false, ctrl_key: true }),
        Some(LinkRoute::External { .. })
    ));
}

/// ts: loopback hosts open in Aiden whatever the preference, and cmd sends them out
#[test]
fn loopback_hosts_open_in_aiden_whatever_the_preference_and_cmd_sends_them_out() {
    for href in [
        "http://localhost:5173/",
        "http://app.localhost/",
        "http://127.0.0.1:3000/x",
        "http://[::1]:8080/",
        "http://0.0.0.0:4000/",
    ] {
        assert!(matches!(route(href, BrowserLinkOpening::External, true), Some(LinkRoute::Browser { .. })), "{href}");
        assert!(matches!(route(href, BrowserLinkOpening::Ask, true), Some(LinkRoute::Browser { .. })), "{href}");
        let flipped = resolve_link_open(&LinkRouteInput {
            href,
            modifiers: CMD,
            preference: BrowserLinkOpening::Ask,
            browser_available: true,
            force_external: false,
            force_prompt: false,
            workspace_folder: None,
        });
        assert!(matches!(flipped, Some(LinkRoute::External { .. })), "{href}");
    }
    assert!(!is_loopback_host("localhost.example.com"));
    assert!(!is_loopback_host("128.0.0.1"));
}

/// ts: loopback look-alike hosts are not treated as loopback and still prompt under ask
#[test]
fn loopback_look_alike_hosts_are_not_treated_as_loopback_and_still_prompt_under_ask() {
    for href in ["http://localhost.evil.com/", "http://127.0.0.1.nip.io/"] {
        let host = url::Url::parse(href).unwrap().host_str().unwrap().to_owned();
        assert!(!is_loopback_host(&host), "{href}");
        assert!(matches!(route(href, BrowserLinkOpening::Ask, true), Some(LinkRoute::Ask { .. })), "{href}");
    }
    assert_eq!(route("http://localhost@evil.com/", BrowserLinkOpening::Ask, true), None);
    assert!(!is_loopback_host("[::ffff:127.0.0.1]"));
}

/// ts: without a visible browser panel every web link goes out with no prompt
#[test]
fn without_a_visible_browser_panel_every_web_link_goes_out_with_no_prompt() {
    assert!(matches!(
        route("https://example.com/", BrowserLinkOpening::Browser, false),
        Some(LinkRoute::External { .. })
    ));
    assert!(matches!(
        route("http://localhost:3000/", BrowserLinkOpening::Ask, false),
        Some(LinkRoute::External { .. })
    ));
    assert_eq!(route("report.html", BrowserLinkOpening::Ask, false), None);
}

/// ts: explicitly external and mailto links skip the prompt
#[test]
fn explicitly_external_and_mailto_links_skip_the_prompt() {
    let forced = resolve_link_open(&LinkRouteInput {
        href: "https://example.com/",
        modifiers: PLAIN,
        preference: BrowserLinkOpening::Browser,
        browser_available: true,
        force_external: true,
        force_prompt: false,
        workspace_folder: None,
    });
    assert!(matches!(forced, Some(LinkRoute::External { .. })));
    assert_eq!(
        route("mailto:hi@example.com", BrowserLinkOpening::Ask, true),
        Some(LinkRoute::External { url: "mailto:hi@example.com".to_owned() })
    );
}

/// ts: model-generated links always prompt, without remember, unless cmd-clicked
#[test]
fn model_generated_links_always_prompt_without_remember_unless_cmd_clicked() {
    let prompt = |href, preference, browser_available, modifiers| {
        resolve_link_open(&LinkRouteInput {
            href,
            modifiers,
            preference,
            browser_available,
            force_external: false,
            force_prompt: true,
            workspace_folder: None,
        })
    };
    assert_eq!(
        prompt("https://example.com/", BrowserLinkOpening::Browser, true, PLAIN),
        Some(LinkRoute::Ask { url: "https://example.com/".to_owned(), remember: false, in_app: true })
    );
    assert_eq!(
        prompt("http://localhost:3000/", BrowserLinkOpening::Ask, true, PLAIN),
        Some(LinkRoute::Ask { url: "http://localhost:3000/".to_owned(), remember: false, in_app: true })
    );
    assert_eq!(
        prompt("https://example.com/", BrowserLinkOpening::Ask, false, PLAIN),
        Some(LinkRoute::Ask { url: "https://example.com/".to_owned(), remember: false, in_app: false })
    );
    assert!(matches!(
        prompt("https://example.com/", BrowserLinkOpening::Browser, true, CMD),
        Some(LinkRoute::External { .. })
    ));
    // Rust-only: a mail link asks too, and Aiden's browser cannot open it.
    assert_eq!(
        prompt("mailto:hi@example.com", BrowserLinkOpening::Browser, true, PLAIN),
        Some(LinkRoute::Ask { url: "mailto:hi@example.com".to_owned(), remember: false, in_app: false })
    );
}

/// ts: workspace HTML and PDF links preview in Aiden; other files open in Files
#[test]
fn workspace_html_and_pdf_links_preview_in_aiden_other_files_open_in_files() {
    let folder = "/Users/me/prompt-lab";
    let file = |href| {
        resolve_link_open(&LinkRouteInput {
            href,
            modifiers: PLAIN,
            preference: BrowserLinkOpening::Ask,
            browser_available: true,
            force_external: false,
            force_prompt: false,
            workspace_folder: Some(folder),
        })
    };
    assert_eq!(
        file("docs/My%20Report.html#top"),
        Some(LinkRoute::File {
            path: "docs/My Report.html".to_owned(),
            preview: true,
            workspace_path: Some("docs/My Report.html".to_owned())
        })
    );
    assert_eq!(
        file("out.pdf?page=2"),
        Some(LinkRoute::File { path: "out.pdf".to_owned(), preview: true, workspace_path: Some("out.pdf".to_owned()) })
    );
    assert_eq!(
        file("./thermostat/style.css"),
        Some(LinkRoute::File {
            path: "./thermostat/style.css".to_owned(),
            preview: false,
            workspace_path: Some("thermostat/style.css".to_owned())
        })
    );
    assert_eq!(
        file("thermostat/glm-dgx/"),
        Some(LinkRoute::File {
            path: "thermostat/glm-dgx/".to_owned(),
            preview: false,
            workspace_path: Some("thermostat/glm-dgx".to_owned())
        })
    );
    assert_eq!(
        file("script.js:12"),
        Some(LinkRoute::File {
            path: "script.js".to_owned(),
            preview: false,
            workspace_path: Some("script.js".to_owned())
        })
    );
    assert_eq!(
        file("src/app.ts:12:4"),
        Some(LinkRoute::File {
            path: "src/app.ts".to_owned(),
            preview: false,
            workspace_path: Some("src/app.ts".to_owned())
        })
    );
}

/// ts: absolute paths and file:// links resolve against the workspace folder
#[test]
fn absolute_paths_and_file_links_resolve_against_the_workspace_folder() {
    let folder = "/Users/me/prompt-lab";
    let file = |href| {
        resolve_link_open(&LinkRouteInput {
            href,
            modifiers: PLAIN,
            preference: BrowserLinkOpening::Ask,
            browser_available: true,
            force_external: false,
            force_prompt: false,
            workspace_folder: Some(folder),
        })
    };
    assert_eq!(
        file("file:///Users/me/prompt-lab/thermostat/index.html"),
        Some(LinkRoute::File {
            path: "/Users/me/prompt-lab/thermostat/index.html".to_owned(),
            preview: true,
            workspace_path: Some("thermostat/index.html".to_owned()),
        })
    );
    assert_eq!(
        file("file:///Users/me/prompt-lab/a%20b/script.js"),
        Some(LinkRoute::File {
            path: "/Users/me/prompt-lab/a b/script.js".to_owned(),
            preview: false,
            workspace_path: Some("a b/script.js".to_owned()),
        })
    );
    assert_eq!(
        file("/Users/me/prompt-lab/thermostat"),
        Some(LinkRoute::File {
            path: "/Users/me/prompt-lab/thermostat".to_owned(),
            preview: false,
            workspace_path: Some("thermostat".to_owned()),
        })
    );
    assert_eq!(
        file("file://localhost/Users/me/prompt-lab/"),
        Some(LinkRoute::File {
            path: "/Users/me/prompt-lab/".to_owned(),
            preview: false,
            workspace_path: Some(String::new()),
        })
    );
    assert_eq!(
        file("file:///etc/hosts"),
        Some(LinkRoute::File { path: "/etc/hosts".to_owned(), preview: false, workspace_path: None })
    );
    assert_eq!(
        file("/Users/me/prompt-lab-old/x.css"),
        Some(LinkRoute::File {
            path: "/Users/me/prompt-lab-old/x.css".to_owned(),
            preview: false,
            workspace_path: None
        })
    );
    assert_eq!(
        file("../secrets.txt"),
        Some(LinkRoute::File { path: "../secrets.txt".to_owned(), preview: false, workspace_path: None })
    );
    assert_eq!(
        file("~/notes.md"),
        Some(LinkRoute::File { path: "~/notes.md".to_owned(), preview: false, workspace_path: None })
    );
    assert_eq!(file("file://fileserver/share/x.html"), None);
}

/// ts: anchors, app routes, and other schemes are left to the app
#[test]
fn anchors_app_routes_and_other_schemes_are_left_to_the_app() {
    for href in [
        "#section",
        "/settings",
        "//cdn.example.com/x",
        "javascript:alert(1)",
        "https://",
        "https://user:pw@example.com/",
        "bad%zz.html",
    ] {
        let got = resolve_link_open(&LinkRouteInput {
            href,
            modifiers: PLAIN,
            preference: BrowserLinkOpening::Ask,
            browser_available: true,
            force_external: false,
            force_prompt: false,
            workspace_folder: Some("/Users/me/prompt-lab"),
        });
        assert_eq!(got, None, "{href}");
    }
    assert_eq!(route("/settings", BrowserLinkOpening::Ask, true), None);
}

/// ts: workspace paths stay inside the folder
#[test]
fn workspace_paths_stay_inside_the_folder() {
    assert_eq!(workspace_relative_path("a/./b/../c.ts", Some("/w")).as_deref(), Some("a/c.ts"));
    assert_eq!(workspace_relative_path("a/../../c.ts", Some("/w")), None);
    assert_eq!(workspace_relative_path("/w/a/../../c.ts", Some("/w")), None);
    assert_eq!(workspace_relative_path("/w", Some("/w/")).as_deref(), Some(""));
    assert_eq!(workspace_relative_path("/wx/a", Some("/w")), None);
    assert_eq!(workspace_relative_path("/w/a", None), None);
}
