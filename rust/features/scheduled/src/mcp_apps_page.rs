//! Settings → Connections → Apps using Aiden (`renderer/components/settings/aiden-mcp-settings.tsx`).
//!
//! The page owns its UI state ([`McpAppsPage`]); the host only reads and changes the server
//! ([`McpAppsPageHost`]), as the React page owns its dialogs and calls `aidenMcpApi`.

use aiden_mcp_server::{
    AidenMcpAccessLevel, AidenMcpAppProjection, AidenMcpServerProblem, AidenMcpServerStatus, IssuedAidenMcpApp,
    aiden_mcp_client_snippets,
};
use aiden_settings_core::{DEFAULT_SAVE_ERROR_TITLE, save_failure_message};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::field::{Focus, field_error_key, input};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, SubmitOnEnter, alert_dialog, dialog,
    dialog_footer, dialog_footer_explained, dialog_submitting,
};
use aiden_ui::components::save_banner::{DISMISS_LABEL, SaveBanner, settings_save_banner};
use aiden_ui::components::settings::{Chrome, FieldLayout, FieldSetHead, field, field_set, field_set_with};
use aiden_ui::components::text::{BadgeColor, badge, empty_state};
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::host::ScheduledLook;

/// `MAX_APP_NAME_LENGTH`.
pub const MAX_APP_NAME_LENGTH: usize = 80;
/// `CopyButton`'s copied/failed state lasts 1.5 s.
const COPY_FEEDBACK_MS: i64 = 1_500;

/// Characters as Aiden counts them for a name: code points, so an emoji is one.
pub fn name_length(name: &str) -> usize {
    name.chars().count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpStatusTone {
    Gray,
    Green,
    Warning,
    Red,
}

impl McpStatusTone {
    fn badge(self) -> BadgeColor {
        match self {
            McpStatusTone::Gray => BadgeColor::Gray,
            McpStatusTone::Green => BadgeColor::Green,
            McpStatusTone::Warning => BadgeColor::Warning,
            McpStatusTone::Red => BadgeColor::Red,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AidenMcpStatusPresentation {
    pub label: String,
    pub tone: McpStatusTone,
    /// The server is on but not listening, so a retry may help.
    pub can_retry: bool,
    pub detail: String,
}

/// `aidenMcpStatusPresentation`: what the enable row says about the server.
pub fn aiden_mcp_status_presentation(status: &AidenMcpServerStatus, computer: &str) -> AidenMcpStatusPresentation {
    if !status.enabled {
        return AidenMcpStatusPresentation {
            label: "Off".to_string(),
            tone: McpStatusTone::Gray,
            can_retry: false,
            detail: "Apps you've added can't reach Aiden while this is off.".to_string(),
        };
    }
    if status.running
        && let Some(port) = status.port
    {
        return AidenMcpStatusPresentation {
            label: format!("Listening on port {port}"),
            tone: McpStatusTone::Green,
            can_retry: false,
            detail: format!("Only apps on this {computer} can connect, and each one needs its own token."),
        };
    }
    if status.problem == Some(AidenMcpServerProblem::PortInUse) {
        let port_text = status.port.map(|p| format!("port {p}")).unwrap_or_else(|| "Aiden's port".to_string());
        let label = status.port.map(|p| format!("Port {p} is in use")).unwrap_or_else(|| "Port in use".to_string());
        return AidenMcpStatusPresentation {
            label,
            tone: McpStatusTone::Warning,
            can_retry: true,
            detail: format!(
                "Another program is using {port_text}, so apps can't reach Aiden. Quit that program, then try again. Aiden keeps the same port so the apps you've set up keep working."
            ),
        };
    }
    if status.problem == Some(AidenMcpServerProblem::StartFailed) {
        return AidenMcpStatusPresentation {
            label: "Couldn't start".to_string(),
            tone: McpStatusTone::Red,
            can_retry: true,
            detail: "Aiden couldn't start its MCP server. Try again, or turn it off and on.".to_string(),
        };
    }
    AidenMcpStatusPresentation {
        label: "Starting…".to_string(),
        tone: McpStatusTone::Gray,
        can_retry: false,
        detail: "Aiden is starting its MCP server.".to_string(),
    }
}

/// `AIDEN_MCP_ACCESS_LABELS`.
pub fn access_label(access: AidenMcpAccessLevel) -> &'static str {
    match access {
        AidenMcpAccessLevel::Read => "Read only",
        AidenMcpAccessLevel::Supervised => "Supervised",
    }
}

/// `ACCESS_CHOICES`.
const ACCESS_CHOICES: [(AidenMcpAccessLevel, &str, &str); 2] = [
    (AidenMcpAccessLevel::Read, "read", "Can list and read your chats and workspaces. It can't send messages."),
    (
        AidenMcpAccessLevel::Supervised,
        "supervised",
        "Can also start chats and send messages. Their tools follow each workspace's approval mode, and approvals and questions wait for you here.",
    ),
];

/// `formatDate`: `toLocaleDateString(undefined, { month: "short", day: "numeric", year:
/// "numeric" })` in Aiden's en-US shape, on this computer's calendar (its time zone).
pub fn format_date(ms: i64) -> String {
    format_date_in(ms, &aiden_schedule::tz::system_timezone())
}

/// [`format_date`] on `tz`'s calendar (an IANA name; an unknown zone reads as UTC).
pub fn format_date_in(ms: i64, tz: &str) -> String {
    let offset_ms = i64::from(aiden_schedule::tz::utc_offset_secs(tz, ms.div_euclid(1_000)).unwrap_or(0)) * 1_000;
    let ms = ms + offset_ms;
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = ms.div_euclid(1_000).div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    let month = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
    format!("{month} {day}, {year}")
}

/// The add-app dialog's fields (`AddAppDialog`).
#[derive(Debug, Clone)]
pub struct AddAppDraft {
    pub name: TextEdit,
    pub name_focused: bool,
    pub access: AidenMcpAccessLevel,
    pub saving: bool,
    /// The failure and the name it was for: typing clears it, as `onChange` does.
    pub failure: Option<(String, String)>,
}

impl Default for AddAppDraft {
    fn default() -> Self {
        Self {
            name: TextEdit::new(""),
            name_focused: false,
            access: AidenMcpAccessLevel::Read,
            saving: false,
            failure: None,
        }
    }
}

/// The page's state (`AidenMcpSettingsView`'s queries and `useState`s).
#[derive(Debug, Clone)]
pub struct McpAppsPage {
    /// `capabilities.mcpServer`: without it the page renders nothing.
    pub supported: bool,
    /// `localComputerNoun(platform)`.
    pub computer_noun: String,
    /// `status.data` (`None`: it couldn't be read).
    pub status: Option<AidenMcpServerStatus>,
    /// `apps.data`, revoked apps left out (`aiden-mcp:list-apps`).
    pub apps: Vec<AidenMcpAppProjection>,
    /// `apps.isError`.
    pub apps_error: bool,
    /// The last switch of the server that failed (`serverSave`'s failure).
    pub switch_failed: Option<SwitchFailure>,
    /// `adding`: the add-app dialog is open.
    pub add: Option<AddAppDraft>,
    /// `issued`: the one-time credential dialog.
    pub issued: Option<IssuedAidenMcpApp>,
    /// `revoking`.
    pub revoking: Option<AidenMcpAppProjection>,
    pub revoke_busy: bool,
    /// The last `CopyButton` pressed: its key, whether the write landed, and when (host clock, ms).
    pub copied: Option<(String, bool, i64)>,
}

impl McpAppsPage {
    pub fn new(supported: bool, computer_noun: impl Into<String>) -> Self {
        Self {
            supported,
            computer_noun: computer_noun.into(),
            status: None,
            apps: Vec::new(),
            apps_error: false,
            switch_failed: None,
            add: None,
            issued: None,
            revoking: None,
            revoke_busy: false,
            copied: None,
        }
    }
}

/// A switch of the server that failed: what the save banner says, and what Retry runs again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchFailure {
    pub message: String,
    pub enabled: bool,
}

/// What the page asks of the host (`aidenMcpApi` + `toast`).
pub trait McpAppsPageHost: 'static {
    fn mcp_apps_page(&self) -> &McpAppsPage;
    fn mcp_apps_page_mut(&mut self) -> &mut McpAppsPage;
    /// `status.refetch()` + `apps.refetch()`: re-reads the server and its apps into the page.
    fn mcp_apps_refresh(&mut self);
    /// `aidenMcpApi.setEnabled`.
    fn mcp_apps_set_enabled(&mut self, enabled: bool) -> Result<AidenMcpServerStatus, String>;
    /// `aidenMcpApi.issueApp`.
    fn mcp_apps_issue(&mut self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String>;
    /// `aidenMcpApi.revokeApp`.
    fn mcp_apps_revoke(&mut self, app_id: &str) -> Result<bool, String>;
    /// The host's clock (ms): how long a `CopyButton` keeps its check.
    fn mcp_apps_now_ms(&self) -> i64;
    /// `toast.error`.
    fn mcp_apps_toast_error(&mut self, message: &str) {
        let _ = message;
    }
}

fn set_enabled<H: McpAppsPageHost>(h: &mut H, enabled: bool) {
    match h.mcp_apps_set_enabled(enabled) {
        Ok(status) => {
            let page = h.mcp_apps_page_mut();
            page.status = Some(status);
            page.switch_failed = None;
        }
        Err(error) => {
            let failure =
                if enabled { "Couldn't turn on the MCP server." } else { "Couldn't turn off the MCP server." };
            let message = save_failure_message(&error, failure);
            h.mcp_apps_page_mut().switch_failed = Some(SwitchFailure { message, enabled });
        }
    }
}

/// `<SettingsSaveBanner save={serverSave} />`.
fn switch_banner<H: McpAppsPageHost>(st: &McpAppsPage, look: &ScheduledLook) -> Option<El> {
    let failed = st.switch_failed.as_ref()?;
    let enabled = failed.enabled;
    Some(settings_save_banner(
        "aiden-mcp-save-banner",
        &SaveBanner {
            title: DEFAULT_SAVE_ERROR_TITLE,
            error: &failed.message,
            can_retry: true,
            retrying: false,
            mb: 28.0,
            dismiss_label: DISMISS_LABEL,
        },
        move |h: &mut H, _: &mut Tx| set_enabled(h, enabled),
        |h: &mut H, _: &mut Tx| h.mcp_apps_page_mut().switch_failed = None,
        &look.p,
        &look.t,
    ))
}

fn add_app<H: McpAppsPageHost>(h: &mut H) {
    let Some(draft) = h.mcp_apps_page().add.clone() else { return };
    let trimmed = draft.name.text.trim().to_owned();
    if trimmed.is_empty() || name_length(&trimmed) > MAX_APP_NAME_LENGTH || draft.saving {
        return;
    }
    if let Some(add) = h.mcp_apps_page_mut().add.as_mut() {
        add.saving = true;
    }
    let result = h.mcp_apps_issue(&trimmed, draft.access);
    match result {
        Ok(issued) => {
            let page = h.mcp_apps_page_mut();
            page.add = None;
            page.issued = Some(issued);
            h.mcp_apps_refresh();
        }
        Err(error) => {
            if let Some(add) = h.mcp_apps_page_mut().add.as_mut() {
                add.saving = false;
                let message = if error.is_empty() { "Couldn't add this app.".to_owned() } else { error };
                add.failure = Some((message, add.name.text.clone()));
            }
        }
    }
}

fn revoke<H: McpAppsPageHost>(h: &mut H) {
    let Some(app) = h.mcp_apps_page().revoking.clone() else { return };
    h.mcp_apps_page_mut().revoke_busy = true;
    let result = h.mcp_apps_revoke(&app.id);
    h.mcp_apps_page_mut().revoke_busy = false;
    match result {
        Ok(_) => {
            let page = h.mcp_apps_page_mut();
            page.apps.retain(|entry| entry.id != app.id);
            page.revoking = None;
            h.mcp_apps_refresh();
        }
        Err(error) => {
            h.mcp_apps_toast_error(if error.is_empty() { "Couldn't revoke this app." } else { &error });
        }
    }
}

/// `CopyButton`: the pill copy action that shows a check (or an alert) for 1.5 s.
fn copy_button<H: McpAppsPageHost>(page: &McpAppsPage, now_ms: i64, key: &str, copy: &str, label: &str, p: &Pal) -> El {
    let state = page
        .copied
        .as_ref()
        .filter(|(copied_key, _, at)| copied_key == key && now_ms - *at < COPY_FEEDBACK_MS)
        .map(|(_, ok, _)| *ok);
    let glyph = match state {
        Some(true) => &aiden_icons::lucide::CHECK,
        Some(false) => &aiden_icons::lucide::CIRCLE_ALERT,
        None => &aiden_icons::lucide::COPY,
    };
    let aria = match state {
        Some(true) => "Copied".to_owned(),
        Some(false) => "Copy failed".to_owned(),
        None => label.to_owned(),
    };
    let ink = p.text3;
    let id = key.to_owned();
    let value = copy.to_owned();
    el().key(key.to_owned())
        .role("button")
        .label(aria)
        .focusable(true)
        .items_center()
        .justify_center()
        .px(6.0)
        .py(4.0)
        .radius(RADII.pill)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .color(ink)
        .child(icon(glyph, 14.0).color(ink))
        .press_on_return()
        .on_press(move |_s: &mut H, tx: &mut Tx| {
            let id = id.clone();
            tx.copy_then(value.clone(), move |s: &mut H, result, tx: &mut Tx| {
                let now = s.mcp_apps_now_ms();
                s.mcp_apps_page_mut().copied = Some((id, result.is_ok(), now));
                // A frame once the feedback lapses, so the icon turns back.
                tx.wake_after(std::time::Duration::from_millis(COPY_FEEDBACK_MS.unsigned_abs()));
            });
        })
}

/// `CodeLine`.
fn code_line<H: McpAppsPageHost>(
    page: &McpAppsPage,
    now_ms: i64,
    key: &str,
    line: &str,
    copy_label: &str,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .items_center()
        .gap(10.0)
        .radius(RADII.control)
        .fill(p.well)
        .py(8.0)
        .pl(12.0)
        .pr(6.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .scroll_x()
                .scroll_edge_fade(16.0)
                .pr(4.0)
                .child(text(line.to_owned()).font(t.small.family(t.code.family)).color(p.text).nowrap()),
        )
        .child(copy_button::<H>(page, now_ms, &format!("{key}-copy"), line, copy_label, p))
}

fn app_row<H: McpAppsPageHost>(app: &AidenMcpAppProjection, p: &Pal, t: &Type) -> El {
    let used = if app.last_seen_at > 0 {
        format!("Last used {}", format_date(app.last_seen_at))
    } else {
        "Not used yet".to_owned()
    };
    let target = app.clone();
    row()
        .key(format!("aiden-mcp-app-{}", app.id))
        .w_full()
        .items_center()
        .gap(12.0)
        .padding(16.0)
        .child(icon(&aiden_icons::lucide::APP_WINDOW, 16.0).color(p.text2))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(app.name.clone()).font(t.small_strong).color(p.text).truncate())
                .child(text(format!("Added {} · {used}", format_date(app.created_at))).font(t.small).color(p.text2)),
        )
        .child(badge(
            access_label(app.access),
            if app.access == AidenMcpAccessLevel::Supervised { BadgeColor::Blue } else { BadgeColor::Gray },
            false,
            p,
            t,
        ))
        .child(
            Button::<H>::new(format!("aiden-mcp-revoke-{}", app.id), "Revoke")
                .aria_label(format!("Revoke {}", app.name))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h, _| h.mcp_apps_page_mut().revoking = Some(target.clone()))
                .build(p, t),
        )
}

fn alert_row(key: &str, message: &str, retry: El, t: &Type, p: &Pal) -> El {
    row()
        .key(key.to_owned())
        .role("alert")
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .padding(16.0)
        .child(text(message.to_owned()).font(t.small).color(p.text))
        .child(retry)
}

/// Settings → Connections → Apps using Aiden.
pub fn page<H: McpAppsPageHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.mcp_apps_page();
    let mut root = col().key("aiden-mcp-settings-page").w_full();
    // `if (!capabilities.mcpServer) return null`.
    if !st.supported {
        return root;
    }
    let Some(server) = st.status.clone() else {
        let retry = Button::<H>::new("aiden-mcp-status-retry", "Try again")
            .size(Size::Small)
            .on_press(|h, _| h.mcp_apps_refresh())
            .build(p, t);
        return root.child(field_set(
            "aiden-mcp-status-error",
            "Apps using Aiden",
            None,
            vec![alert_row("aiden-mcp-status-alert", "Couldn't read the MCP server's status.", retry, t, p)],
            Chrome::Settings,
            p,
            t,
        ));
    };
    let presentation = aiden_mcp_status_presentation(&server, &st.computer_noun);
    let enabled = server.enabled;

    // FieldSet "MCP server".
    let mut server_rows = vec![field(
        "aiden-mcp-enable-row",
        "Let apps use Aiden",
        Some(&presentation.detail),
        row()
            .items_center()
            .justify_end()
            .gap(12.0)
            .child(badge(presentation.label.clone(), presentation.tone.badge(), false, p, t))
            .child(switch::<H>(
                "aiden-mcp-enable-switch",
                "Let apps use Aiden",
                enabled,
                move |h| set_enabled(h, !enabled),
                p,
            )),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if enabled && let Some(url) = &server.url {
        server_rows.push(field(
            "aiden-mcp-address-row",
            "Address",
            Some(&format!("Apps on this {} connect here.", st.computer_noun)),
            row()
                .items_center()
                .justify_end()
                .gap(8.0)
                .child(text(url.clone()).font(t.small.family(t.code.family)).color(p.text2).truncate().min_w(0.0))
                .child(copy_button::<H>(st, host.mcp_apps_now_ms(), "aiden-mcp-copy-address", url, "Copy address", p)),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    if presentation.can_retry {
        server_rows.push(field(
            "aiden-mcp-retry-row",
            "Start again",
            Some("Aiden tries the same port again."),
            Button::<H>::new("aiden-mcp-retry", "Try again")
                .icon(&aiden_icons::lucide::ROTATE_CW)
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|h, _| set_enabled(h, true))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    root = root.children(switch_banner::<H>(st, look));
    root = root.child(field_set("aiden-mcp-server-section", "MCP server", None, server_rows, Chrome::Settings, p, t));

    // FieldSet "Apps": an app's token is shown only once, so Add app waits for the address its
    // setup commands need.
    let add_action = Button::<H>::new("aiden-mcp-add-app", "Add app")
        .icon(&aiden_icons::lucide::PLUS)
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(server.url.is_none())
        .on_press(|h, _| h.mcp_apps_page_mut().add = Some(AddAppDraft::default()))
        .build(p, t);
    let app_rows: Vec<El> = if st.apps_error {
        let retry = Button::<H>::new("aiden-mcp-apps-retry", "Try again")
            .size(Size::Small)
            .on_press(|h, _| h.mcp_apps_refresh())
            .build(p, t);
        vec![alert_row("aiden-mcp-apps-alert", "Couldn't load your apps. Their access hasn't changed.", retry, t, p)]
    } else if st.apps.is_empty() {
        let description = if server.url.is_some() {
            "Add Claude Code, Codex or another MCP app to let it read your chats here."
        } else {
            "Turn on Let apps use Aiden, then add Claude Code, Codex or another MCP app."
        };
        vec![empty_state("No apps yet", Some(description.to_owned()), None, true, p, t).key("aiden-mcp-apps-empty")]
    } else {
        st.apps.iter().map(|app| app_row::<H>(app, p, t)).collect()
    };
    root = root.child(field_set_with(
        "aiden-mcp-apps-section",
        "Apps",
        FieldSetHead { hint: None, action: Some(add_action) },
        None,
        app_rows,
        Chrome::Settings,
        p,
        t,
    ));
    // `-mt-4 mb-7 px-4`: the note sits under the Apps card.
    root = root.child(
        text("Apps never answer approvals or questions; those wait for you in Aiden. A Supervised app's turns follow the workspace's approval mode like your own: in Auto a model approves routine actions, in Never ask almost everything runs without asking, and in Ask only what you've allowed in that workspace does.")
            .key("aiden-mcp-approvals-note")
            .font(t.small)
            .color(p.text2)
            .wrap()
            .mt(-16.0)
            .mb(28.0)
            .px(16.0),
    );

    root
}

/// The page's dialogs (add, one-time token, revoke confirmation). The host mounts them at the
/// window root, like Radix's portal, so they centre in the window and dim the whole app.
pub fn overlays<H: McpAppsPageHost>(host: &H, look: &ScheduledLook) -> Vec<El> {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let st = host.mcp_apps_page();
    let mut out = Vec::new();
    if !st.supported {
        return out;
    }
    if let Some(draft) = &st.add {
        out.push(add_app_dialog::<H>(draft, look));
    }
    if let Some(issued) = &st.issued {
        let url = st.status.as_ref().and_then(|status| status.url.as_deref());
        out.push(credential_dialog::<H>(st, host.mcp_apps_now_ms(), issued, url, look));
    }
    if let Some(target) = &st.revoking {
        let mut state = DialogState::new();
        state.open = true;
        state.busy = st.revoke_busy;
        let footer = dialog_footer(
            DialogActions::<H> {
                key: "aiden-mcp-revoke-dialog",
                cancel_label: None,
                confirm_label: Some("Revoke"),
                confirm_hidden: false,
                confirm_disabled: st.revoke_busy,
                confirm_destructive: true,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.mcp_apps_page_mut().revoking = None),
                on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| revoke(h)),
            },
            &state,
            p,
            t,
        );
        let title = format!("Revoke {}?", target.name);
        out.push(alert_dialog(
            AlertFrame {
                key: "aiden-mcp-revoke-dialog",
                title: &title,
                description: Some(
                    "Its token stops working immediately, and its active runs stop. Add it again to issue a new token.",
                ),
                layer: DialogLayer::Modal,
                viewport: look.viewport,
            },
            &state,
            None,
            footer,
            |h: &mut H, _tx: &mut Tx| {
                if !h.mcp_apps_page().revoke_busy {
                    h.mcp_apps_page_mut().revoking = None;
                }
            },
            m,
            p,
            t,
        ));
    }
    out
}

fn draft_name<H: McpAppsPageHost>(h: &mut H) -> &mut TextEdit {
    &mut h.mcp_apps_page_mut().add.get_or_insert_with(AddAppDraft::default).name
}

fn set_name_focus<H: McpAppsPageHost>(h: &mut H, on: bool) {
    if let Some(add) = h.mcp_apps_page_mut().add.as_mut() {
        add.name_focused = on;
    }
}

/// `AddAppDialog`.
fn add_app_dialog<H: McpAppsPageHost>(draft: &AddAppDraft, look: &ScheduledLook) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let trimmed = draft.name.text.trim();
    let too_long = name_length(trimmed) > MAX_APP_NAME_LENGTH;
    let failure =
        draft.failure.as_ref().filter(|(_, for_name)| *for_name == draft.name.text).map(|(message, _)| message.clone());
    let red = p.status(Tone::Red).ink;
    let name_input = input(
        "aiden-mcp-add-name",
        "Name",
        &draft.name,
        draft_name::<H>,
        "Claude Code",
        (failure.is_some() || too_long, draft.saving),
        Focus { focused: draft.name_focused, set: set_name_focus::<H> },
        p,
        t,
    );
    let cards: Vec<ChoiceCard> = ACCESS_CHOICES
        .iter()
        .map(|(access, value, description)| ChoiceCard {
            value: (*value).to_owned(),
            title: access_label(*access).to_owned(),
            description: (*description).to_owned(),
            badge: None,
        })
        .collect();
    let selected = if draft.access == AidenMcpAccessLevel::Supervised { "supervised" } else { "read" };
    let mut body = col()
        .gap(16.0)
        .child(col().gap(6.0).child(text("Name").font(t.small_strong).color(p.text)).child(name_input))
        .child(col().gap(6.0).child(text("Access").font(t.small_strong).color(p.text)).child(radio_cards(
            "aiden-mcp-access",
            "Access",
            &cards,
            selected,
            |h: &mut H, value: &str| {
                if let Some(add) = h.mcp_apps_page_mut().add.as_mut() {
                    add.access =
                        if value == "supervised" { AidenMcpAccessLevel::Supervised } else { AidenMcpAccessLevel::Read };
                }
            },
            p,
            t,
        )));
    if too_long {
        body = body.child(
            text(format!("Give the app a name of up to {MAX_APP_NAME_LENGTH} characters."))
                .key(field_error_key("aiden-mcp-add-name"))
                .role("alert")
                .font(t.small)
                .color(red),
        );
    } else if let Some(failure) = failure {
        body =
            body.child(text(failure).key(field_error_key("aiden-mcp-add-name")).role("alert").font(t.small).color(red));
    }
    let mut state = DialogState::new();
    state.open = true;
    state.busy = draft.saving;
    let too_long_reason = format!("Use {MAX_APP_NAME_LENGTH} characters or fewer.");
    let blocked = if trimmed.is_empty() {
        Some("Enter an app name to add this app.")
    } else if too_long {
        Some(too_long_reason.as_str())
    } else {
        None
    };
    let footer = dialog_footer_explained(
        DialogActions::<H> {
            key: "aiden-mcp-add-dialog",
            cancel_label: None,
            confirm_label: Some("Add app"),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.mcp_apps_page_mut().add = None),
            on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| add_app(h)),
        },
        blocked,
        &state,
        p,
        t,
    );
    let submit = SubmitOnEnter::new(|h: &mut H, _tx: &mut Tx| add_app(h));
    dialog_submitting(
        (blocked.is_none() && !draft.saving).then_some(submit),
        None,
        DialogFrame {
            key: "aiden-mcp-add-dialog",
            title: "Add an app",
            description: Some("Aiden makes a token for this app. You'll copy it into the app next."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &state,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| {
            if !h.mcp_apps_page().add.as_ref().is_some_and(|add| add.saving) {
                h.mcp_apps_page_mut().add = None;
            }
        },
        m,
        p,
        t,
    )
}

/// `CredentialDialog`: shown once, right after an app is added. Closing it forgets the token.
fn credential_dialog<H: McpAppsPageHost>(
    page: &McpAppsPage,
    now_ms: i64,
    issued: &IssuedAidenMcpApp,
    url: Option<&str>,
    look: &ScheduledLook,
) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let snippets = url
        .map(|url| aiden_mcp_client_snippets(url, &issued.credential, &issued.app.id, &issued.app.name))
        .unwrap_or_default();
    let mut body = col().gap(20.0).child(
        col().gap(6.0).child(text("Token").font(t.small_strong).color(p.text)).child(code_line::<H>(
            page,
            now_ms,
            "aiden-mcp-token",
            &issued.credential,
            "Copy token",
            p,
            t,
        )),
    );
    if snippets.is_empty() {
        body = body.child(
            text("Turn on Let apps use Aiden to get the address your app connects to.").font(t.small).color(p.text2),
        );
    }
    for snippet in &snippets {
        let client = &snippet.client;
        body = body.child(
            col()
                .key(format!("aiden-mcp-snippet-{}", snippet.id))
                .gap(6.0)
                .child(text(client.to_string()).font(t.small_strong).color(p.text))
                .child(
                    text(format!("Set the token in the shell you start {client} from, or in your shell profile:"))
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(code_line::<H>(
                    page,
                    now_ms,
                    &format!("aiden-mcp-{}-export", snippet.id),
                    &snippet.export_line,
                    &format!("Copy the {client} token line"),
                    p,
                    t,
                ))
                .child(
                    text(format!("Then add Aiden. {client} reads the token from that variable:"))
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(code_line::<H>(
                    page,
                    now_ms,
                    &format!("aiden-mcp-{}-command", snippet.id),
                    &snippet.command,
                    &format!("Copy the {client} command"),
                    p,
                    t,
                )),
        );
    }
    let mut state = DialogState::new();
    state.open = true;
    let footer = dialog_footer(
        DialogActions::<H> {
            key: "aiden-mcp-credential-dialog",
            cancel_label: Some("Done"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.mcp_apps_page_mut().issued = None),
            on_confirm: Box::new(|_h: &mut H, _tx: &mut Tx| {}),
        },
        &state,
        p,
        t,
    );
    let title = format!("Connect {}", issued.app.name);
    dialog(
        DialogFrame {
            key: "aiden-mcp-credential-dialog",
            title: &title,
            description: Some("Copy the token now. Aiden keeps only a fingerprint of it, so it won't be shown again."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &state,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| h.mcp_apps_page_mut().issued = None,
        m,
        p,
        t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_as_short_month_day_year() {
        assert_eq!(format_date_in(0, "UTC"), "Jan 1, 1970");
        // 2026-12-08T12:00:00Z.
        assert_eq!(format_date_in(1_796_731_200_000, "UTC"), "Dec 8, 2026");
    }

    /// rust-only (S-final2): `toLocaleDateString(undefined, …)` reads the local calendar, so a
    /// late-evening use in New York is still that day there, not the next UTC day.
    #[test]
    fn dates_read_on_the_local_calendar_not_utc() {
        // 2026-12-09T03:00:00Z is 22:00 on Dec 8 in New York and 12:00 on Dec 9 in Tokyo.
        let at = 1_796_785_200_000;
        assert_eq!(format_date_in(at, "UTC"), "Dec 9, 2026");
        assert_eq!(format_date_in(at, "America/New_York"), "Dec 8, 2026");
        assert_eq!(format_date_in(at, "Asia/Tokyo"), "Dec 9, 2026");
    }
}
