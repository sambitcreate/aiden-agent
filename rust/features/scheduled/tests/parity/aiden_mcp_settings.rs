//! port-of: renderer/components/settings/aiden-mcp-settings.test.tsx

use std::process::Command;

use aiden_feature_scheduled::mcp_apps_page::{McpAppsPage, McpAppsPageHost, overlays, page};
use aiden_mcp_server::{
    AidenMcpAccessLevel, AidenMcpAppProjection, AidenMcpServerProblem, AidenMcpServerStatus, IssuedAidenMcpApp,
    aiden_mcp_client_snippets,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

use crate::support::{VIEWPORT, click_named, has_text, has_text_containing, is_checked, is_disabled, look, texts};

const TOKEN: &str = "SENTINELtokenSENTINELtokenSENTINELtoken0000";

struct MockMcpAppsHost {
    page: McpAppsPage,
    status_calls: usize,
    list_calls: usize,
    set_enabled_calls: Vec<bool>,
    issue_calls: Vec<(String, AidenMcpAccessLevel)>,
    revoke_calls: Vec<String>,
    toasts: Vec<String>,
    set_enabled_error: Option<String>,
    issue_error: Option<String>,
    now_ms: i64,
}

impl MockMcpAppsHost {
    fn new(supported: bool) -> Self {
        let mut page = McpAppsPage::new(supported, "Mac");
        if supported {
            page.status = Some(AidenMcpServerStatus {
                supported: true,
                enabled: false,
                running: false,
                port: None,
                url: None,
                problem: None,
            });
        }
        Self {
            page,
            status_calls: 0,
            list_calls: 0,
            set_enabled_calls: Vec::new(),
            issue_calls: Vec::new(),
            revoke_calls: Vec::new(),
            toasts: Vec::new(),
            set_enabled_error: None,
            issue_error: None,
            now_ms: 1_760_000_000_000,
        }
    }
}

impl McpAppsPageHost for MockMcpAppsHost {
    fn mcp_apps_page(&self) -> &McpAppsPage {
        &self.page
    }

    fn mcp_apps_page_mut(&mut self) -> &mut McpAppsPage {
        &mut self.page
    }

    fn mcp_apps_refresh(&mut self) {
        self.status_calls += 1;
        self.list_calls += 1;
    }

    fn mcp_apps_set_enabled(&mut self, enabled: bool) -> Result<AidenMcpServerStatus, String> {
        self.set_enabled_calls.push(enabled);
        if let Some(err) = &self.set_enabled_error {
            return Err(err.clone());
        }
        Ok(if enabled {
            AidenMcpServerStatus {
                supported: true,
                enabled: true,
                running: true,
                port: Some(49_400),
                url: Some("http://127.0.0.1:49400/mcp".to_owned()),
                problem: None,
            }
        } else {
            AidenMcpServerStatus {
                supported: true,
                enabled: false,
                running: false,
                port: Some(49_400),
                url: Some("http://127.0.0.1:49400/mcp".to_owned()),
                problem: None,
            }
        })
    }

    fn mcp_apps_issue(&mut self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String> {
        self.issue_calls.push((name.to_owned(), access));
        if let Some(err) = &self.issue_error {
            return Err(err.clone());
        }
        let app = AidenMcpAppProjection {
            id: format!("device_{}", self.page.apps.len() + 1),
            name: name.to_owned(),
            access,
            created_at: 1_794_355_200_000,
            last_seen_at: 0,
            revoked_at: None,
        };
        self.page.apps.insert(0, app.clone());
        Ok(IssuedAidenMcpApp { credential: TOKEN.to_owned(), app })
    }

    fn mcp_apps_revoke(&mut self, app_id: &str) -> Result<bool, String> {
        self.revoke_calls.push(app_id.to_owned());
        let before = self.page.apps.len();
        self.page.apps.retain(|a| a.id != app_id);
        Ok(self.page.apps.len() < before)
    }

    fn mcp_apps_now_ms(&self) -> i64 {
        self.now_ms
    }

    fn mcp_apps_toast_error(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }
}

fn view(host: &MockMcpAppsHost, _cx: &mut Cx<MockMcpAppsHost>) -> El {
    let look = look();
    let mut root = col().w_full().h_full().child(page(host, &look));
    for ov in overlays(host, &look) {
        root = root.child(ov);
    }
    root
}

fn mount(host: MockMcpAppsHost) -> Harness<MockMcpAppsHost> {
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    h.settle();
    h
}

fn codex_app() -> AidenMcpAppProjection {
    AidenMcpAppProjection {
        id: "device_codex".to_owned(),
        name: "Codex".to_owned(),
        access: AidenMcpAccessLevel::Read,
        created_at: 1_793_491_200_000,
        last_seen_at: 1_794_268_800_000,
        revoked_at: None,
    }
}

fn rendered_surface(h: &Harness<MockMcpAppsHost>) -> String {
    let mut parts = texts(h);
    for e in h.elements() {
        if let Some(k) = e.key {
            parts.push(k);
        }
        if let Some(t) = e.text {
            parts.push(t);
        }
        if let Some(l) = e.label {
            parts.push(l);
        }
    }
    parts.join("\n")
}

/// ts: a computer without the MCP server shows nothing and asks main nothing
#[test]
fn a_computer_without_the_mcp_server_shows_nothing_and_asks_main_nothing() {
    let h = mount(MockMcpAppsHost::new(false));
    assert!(h.by_role("switch", "Let apps use Aiden").is_none());
    assert!(h.by_role("button", "Add app").is_none());
    assert_eq!(h.state().status_calls, 0);
    assert_eq!(h.state().list_calls, 0);
}

/// ts: turning the server on shows the port and the address apps connect to
#[test]
fn turning_the_server_on_shows_the_port_and_the_address_apps_connect_to() {
    let mut h = mount(MockMcpAppsHost::new(true));
    assert!(has_text(&h, "Off"));
    click_named(&mut h, "switch", "Let apps use Aiden");
    assert!(has_text(&h, "Listening on port 49400"));
    assert_eq!(h.state().set_enabled_calls, vec![true]);
    assert!(has_text(&h, "http://127.0.0.1:49400/mcp"));
    click_named(&mut h, "button", "Copy address");
    assert!(h.by_role("button", "Copy address").is_some() || h.by_role("button", "Copied").is_some());
}

/// ts: a failed switch puts it back and says why
#[test]
fn a_failed_switch_puts_it_back_and_says_why() {
    let mut host = MockMcpAppsHost::new(true);
    host.set_enabled_error = Some("This computer cannot run Aiden's MCP server.".to_owned());
    let mut h = mount(host);
    click_named(&mut h, "switch", "Let apps use Aiden");
    assert!(h.state().toasts.is_empty(), "the banner says it, not a toast");
    let said = "Couldn't turn on the MCP server. This computer cannot run Aiden's MCP server.";
    assert!(has_text(&h, said));
    assert!(!is_checked(&h, "switch", "Let apps use Aiden"));
    assert!(has_text(&h, "Off"));

    // Retry turns it on; the banner goes.
    h.update(|s, _| s.set_enabled_error = None);
    click_named(&mut h, "button", "Retry");
    assert!(!has_text(&h, said));
    assert!(has_text(&h, "Listening on port 49400"));
    assert_eq!(h.state().set_enabled_calls, vec![true, true]);
}

/// ts: a port held by another program says so and can try the same port again
#[test]
fn a_port_held_by_another_program_says_so_and_can_try_the_same_port_again() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.status = Some(AidenMcpServerStatus {
        supported: true,
        enabled: true,
        running: false,
        port: Some(49_400),
        url: Some("http://127.0.0.1:49400/mcp".to_owned()),
        problem: Some(AidenMcpServerProblem::PortInUse),
    });
    let mut h = mount(host);
    assert!(has_text(&h, "Port 49400 is in use"));
    click_named(&mut h, "button", "Try again");
    assert!(has_text(&h, "Listening on port 49400"));
    assert_eq!(h.state().set_enabled_calls, vec![true]);
}

/// ts: adding an app shows its token once, with setup that reads it from the environment
#[test]
fn adding_an_app_shows_its_token_once_with_setup_that_reads_it_from_the_environment() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.status = Some(AidenMcpServerStatus {
        supported: true,
        enabled: true,
        running: true,
        port: Some(49_400),
        url: Some("http://127.0.0.1:49400/mcp".to_owned()),
        problem: None,
    });
    let mut h = mount(host);
    assert!(has_text(&h, "No apps yet"));
    click_named(&mut h, "button", "Add app");
    assert!(has_text(&h, "Add an app"));
    assert!(is_disabled(&h, "button", "Add app"), "an app needs a name");

    h.focus("aiden-mcp-add-name");
    h.type_text("Claude Code");
    h.settle();
    assert_eq!(h.state().page.add.as_ref().unwrap().access, AidenMcpAccessLevel::Read);

    h.click("aiden-mcp-access-supervised");
    h.settle();
    assert_eq!(h.state().page.add.as_ref().unwrap().access, AidenMcpAccessLevel::Supervised);

    h.click("aiden-mcp-add-dialog-confirm");
    h.settle();

    assert!(has_text(&h, "Connect Claude Code"));
    assert_eq!(h.state().issue_calls, vec![("Claude Code".to_owned(), AidenMcpAccessLevel::Supervised)]);
    let all_texts = texts(&h);
    assert!(all_texts.iter().any(|t| t == TOKEN));
    let commands: Vec<&String> =
        all_texts.iter().filter(|line| line.starts_with("claude ") || line.starts_with("codex ")).collect();
    assert_eq!(commands.len(), 2);
    for command in commands {
        assert!(!command.contains(TOKEN), "a client command keeps the token out of its saved config");
        assert!(command.contains("AIDEN_MCP_TOKEN_CLAUDE_CODE_1"), "the command reads this app's own variable");
        assert!(command.contains("http://127.0.0.1:49400/mcp"));
    }
    assert!(all_texts.iter().any(|t| t == &format!("export AIDEN_MCP_TOKEN_CLAUDE_CODE_1='{TOKEN}'")));

    click_named(&mut h, "button", "Copy token");
    click_named(&mut h, "button", "Done");
    assert!(!has_text(&h, "Connect Claude Code"));
    assert!(!rendered_surface(&h).contains(TOKEN), "closing the sheet forgets the token");
    assert!(has_text(&h, "Claude Code"));
    assert!(has_text(&h, "Supervised"));
    assert!(has_text_containing(&h, "Not used yet"));
}

/// ts: Add app waits until the server has an address for the setup commands
#[test]
fn add_app_waits_until_the_server_has_an_address_for_the_setup_commands() {
    let mut h = mount(MockMcpAppsHost::new(true));
    assert!(is_disabled(&h, "button", "Add app"));
    assert!(has_text_containing(&h, "Turn on Let apps use Aiden, then add"));
    click_named(&mut h, "switch", "Let apps use Aiden");
    assert!(!is_disabled(&h, "button", "Add app"));
    assert!(has_text_containing(&h, "Add Claude Code, Codex or another MCP app"));
}

/// ts: two apps set up in one shell profile each connect with their own token
#[test]
fn two_apps_set_up_in_one_shell_profile_each_connect_with_their_own_token() {
    let url = "http://127.0.0.1:49400/mcp";
    let apps = [
        ("device_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "Claude Code", "first-token"),
        ("device_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "Claude Code", "second'token"),
        ("device_cccccccccccccccccccccccccccccccc", "\u{1F916}\u{1F916}", "third-token"),
    ];
    let mut export_lines = Vec::new();
    let mut commands = Vec::new();
    for (id, name, token) in apps {
        let snippets = aiden_mcp_client_snippets(url, token, id, name);
        let mut uniq_exports: Vec<String> = snippets.iter().map(|s| s.export_line.clone()).collect();
        uniq_exports.dedup();
        assert_eq!(uniq_exports.len(), 1);
        export_lines.extend(uniq_exports);
        commands.extend(snippets.into_iter().map(|s| s.command));
    }
    assert_eq!(export_lines.len(), apps.len(), "each app sets one variable for both clients");

    let mut script_lines = export_lines;
    for cmd in &commands {
        let var = if let Some(rest) = cmd.split("${").nth(1) {
            rest.split('}').next().expect("closing brace")
        } else if let Some(rest) = cmd.split("--bearer-token-env-var ").nth(1) {
            rest.split_whitespace().next().expect("var name")
        } else {
            panic!("no variable in {cmd}");
        };
        script_lines.push(format!("printf '%s\\n' \"${var}\""));
    }
    let script = script_lines.join("\n");
    let out = Command::new("/bin/sh").args(["-c", &script]).output().expect("/bin/sh");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let got: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().trim_end().split('\n').collect();
    let expected: Vec<&str> = apps.iter().flat_map(|(_, _, tok)| [*tok, *tok]).collect();
    assert_eq!(got, expected);
}

/// ts: a failed add keeps the sheet open with the reason
#[test]
fn a_failed_add_keeps_the_sheet_open_with_the_reason() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.status = Some(AidenMcpServerStatus {
        supported: true,
        enabled: true,
        running: true,
        port: Some(49_400),
        url: Some("http://127.0.0.1:49400/mcp".to_owned()),
        problem: None,
    });
    host.issue_error = Some("You can connect at most 16 apps.".to_owned());
    let mut h = mount(host);
    click_named(&mut h, "button", "Add app");
    h.focus("aiden-mcp-add-name");
    h.type_text("Codex");
    h.settle();
    h.click("aiden-mcp-add-dialog-confirm");
    h.settle();
    assert!(has_text(&h, "You can connect at most 16 apps."));
    assert!(h.by_role("alert", "You can connect at most 16 apps.").is_some());
    assert!(
        h.a11y().to_string().contains(r#""description":"You can connect at most 16 apps.""#),
        "the name field is read with its error"
    );
    assert!(!has_text(&h, "Connect Codex"));
}

/// ts: a name counts characters as Aiden does, so 80 emoji fit and 81 do not
#[test]
fn a_name_counts_characters_as_aiden_does_so_80_emoji_fit_and_81_do_not() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.status = Some(AidenMcpServerStatus {
        supported: true,
        enabled: true,
        running: true,
        port: Some(49_400),
        url: Some("http://127.0.0.1:49400/mcp".to_owned()),
        problem: None,
    });
    let mut h = mount(host);
    click_named(&mut h, "button", "Add app");
    h.update(|s, _| {
        s.page.add.as_mut().unwrap().name = rune::TextEdit::new("🤖".repeat(81));
    });
    h.settle();
    assert!(is_disabled(&h, "button", "Add app"), "81 characters are too many");
    assert!(has_text_containing(&h, "up to 80 characters"));

    h.update(|s, _| {
        s.page.add.as_mut().unwrap().name = rune::TextEdit::new("🤖".repeat(80));
    });
    h.settle();
    assert!(!is_disabled(&h, "button", "Add app"), "80 emoji are 160 UTF-16 units but 80 characters");
    h.click("aiden-mcp-add-dialog-confirm");
    h.settle();
    assert!(has_text_containing(&h, "Connect 🤖"));
    assert_eq!(h.state().issue_calls, vec![("🤖".repeat(80), AidenMcpAccessLevel::Read)]);
}

/// ts: the page names this computer as the platform does
#[test]
fn the_page_names_this_computer_as_the_platform_does() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.status = Some(AidenMcpServerStatus {
        supported: true,
        enabled: true,
        running: true,
        port: Some(49_400),
        url: Some("http://127.0.0.1:49400/mcp".to_owned()),
        problem: None,
    });
    let h = mount(host);
    assert!(has_text(&h, "Apps on this Mac connect here."));
    assert!(has_text(&h, "Only apps on this Mac can connect, and each one needs its own token."));
}

/// ts: revoking an app asks first, and Cancel leaves it connected
#[test]
fn revoking_an_app_asks_first_and_cancel_leaves_it_connected() {
    let mut host = MockMcpAppsHost::new(true);
    host.page.apps = vec![codex_app()];
    let mut h = mount(host);
    assert!(has_text(&h, "Codex"));
    assert!(has_text_containing(&h, "Last used"));

    click_named(&mut h, "button", "Revoke Codex");
    assert!(has_text(&h, "Revoke Codex?"));
    click_named(&mut h, "button", "Cancel");
    assert!(!has_text(&h, "Revoke Codex?"));
    assert!(h.state().revoke_calls.is_empty());
    assert!(has_text(&h, "Codex"));

    click_named(&mut h, "button", "Revoke Codex");
    assert!(has_text(&h, "Revoke Codex?"));
    h.click("aiden-mcp-revoke-dialog-confirm");
    h.settle();
    assert!(!has_text(&h, "Codex"));
    assert_eq!(h.state().revoke_calls, vec!["device_codex"]);
    assert!(has_text(&h, "No apps yet"));
}
