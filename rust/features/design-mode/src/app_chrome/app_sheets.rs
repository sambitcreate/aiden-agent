//! Choose apps and Connect running server sheets (`renderer/design/design-app-sheets.tsx`).

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppStatus, DesignAppsSnapshot, consent_display_text,
    design_app_problem_message, design_app_root_text,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::text::{Ink, Step, separator, styled};
use aiden_ui::layers::LayerStack;
use aiden_ui::motion::Motion;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

use crate::app_chrome::types::{
    ActionHandler, DesignAppRunningScan, DesignAppRunningServer, RunningServerWhy, StrActionHandler,
};

const CONNECT_FAILED: &str = "Aiden couldn't connect to that server.";
const CHOOSE_FAILED: &str = "Aiden couldn't start that app.";

/// Fixed explanation for each non-connectable server reason (`WHY` in `design-app-sheets.tsx`).
pub const fn connect_why_message(why: RunningServerWhy) -> &'static str {
    match why {
        RunningServerWhy::BeyondLoopback => {
            "It listens beyond this computer. Restart it bound to 127.0.0.1 (for example with --host 127.0.0.1 or --hostname 127.0.0.1), then refresh."
        }
        RunningServerWhy::OtherAddress => {
            "It listens on another loopback address, not 127.0.0.1 or ::1, so there's no address to show it at."
        }
        RunningServerWhy::OtherUser => {
            "Part of this server runs as another user, so Aiden can't check where it listens."
        }
        RunningServerWhy::AlreadyRunning => "Aiden already runs this app. Stop it first, then connect.",
    }
}

/// Whether `status` is running or on its way there (`busy` in `design-app-sheets.tsx`).
pub fn candidate_is_busy(status: Option<&DesignAppStatus>) -> bool {
    status.is_some_and(|s| !matches!(s.phase, DesignAppPhase::Stopped | DesignAppPhase::Crashed))
}

/// Display address for a scanned server row (`rowAddress`).
pub fn running_server_address(server: &DesignAppRunningServer) -> String {
    match server.origin.as_deref() {
        Some(origin) => origin.strip_prefix("http://").unwrap_or(origin).to_owned(),
        None => format!(":{}", server.port),
    }
}

/// Outcome of pressing `Run` in Choose apps when the choice did not go ahead (`DesignAppChooseOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignAppChooseOutcome {
    Problem { app_root: String, problem: DesignAppProblem },
    Message { app_root: String, message: String },
}

/// State of the Choose apps dialog.
#[derive(Debug, Clone, Default)]
pub struct DesignAppChooseSheetState {
    pub dialog: DialogState,
}

impl DesignAppChooseSheetState {
    /// Creates a closed Choose apps sheet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens the Choose apps sheet over `layers`, recording `opener` for focus return.
    pub fn open(&mut self, layers: &mut LayerStack, opener: Option<&str>) {
        self.dialog.open(layers, opener);
    }

    /// Closes the Choose apps sheet.
    pub fn close(&mut self, layers: &mut LayerStack) {
        self.dialog.close(layers);
    }

    /// Converts a `designApp:choose` answer or error into an optional chip outcome.
    pub fn settle_choose(app_root: &str, result: Result<DesignAppStatus, String>) -> Option<DesignAppChooseOutcome> {
        match result {
            Ok(status) => {
                if let Some(problem) = status.problem
                    && status.phase == DesignAppPhase::Stopped
                {
                    return Some(DesignAppChooseOutcome::Problem { app_root: app_root.to_owned(), problem });
                }
                None
            }
            Err(cause) => Some(DesignAppChooseOutcome::Message {
                app_root: app_root.to_owned(),
                message: if cause.is_empty() { CHOOSE_FAILED.to_owned() } else { cause },
            }),
        }
    }
}

/// Handlers for [`design_app_choose_sheet_view`].
pub struct ChooseSheetHandlers<S> {
    pub on_run: StrActionHandler<S>,
    pub on_close: ActionHandler<S>,
}

/// Builds the Rune `DesignAppChooseSheet` dialog view. Returns `None` while closed.
pub fn design_app_choose_sheet_view<S: 'static>(
    state: &DesignAppChooseSheetState,
    snapshot: &DesignAppsSnapshot,
    viewport: (f32, f32),
    handlers: ChooseSheetHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.dialog.open {
        return None;
    }

    let mut list = col().key("choose-apps-list").role("list").label("Web apps in this workspace");
    for (index, candidate) in snapshot.candidates.iter().enumerate() {
        if index > 0 {
            list = list.child(separator(p).mx(12.0));
        }
        let status = snapshot.apps.iter().find(|app| app.app_root == candidate.app_root);
        let running = candidate_is_busy(status);
        let root_escaped = consent_display_text(&candidate.app_root);
        let heading = format!("{} · {root_escaped}", candidate.framework_label);

        let mut meta_parts = Vec::new();
        if let Some(name) = candidate.name.as_deref()
            && !name.is_empty()
        {
            meta_parts.push(consent_display_text(name));
        }
        if let Some(script) = candidate.script.as_deref()
            && !script.is_empty()
        {
            meta_parts.push(format!("runs {}", consent_display_text(script)));
        }
        let meta = if meta_parts.is_empty() { "No dev script found".to_owned() } else { meta_parts.join(" · ") };

        let aria = if running { format!("{root_escaped} is running") } else { format!("Run {root_escaped}") };
        let app_root = candidate.app_root.clone();
        let on_run = handlers.on_run.clone();

        let item = row()
            .key(format!("choose-app-row-{}", candidate.app_root))
            .role("listitem")
            .items_center()
            .gap(12.0)
            .px(12.0)
            .py(10.0)
            .child(
                col()
                    .min_w(0.0)
                    .grow(1.0)
                    .gap(2.0)
                    .child(styled(heading, Step::Strong, Ink::Primary, p, t).truncate())
                    .child(styled(meta, Step::Small, Ink::Tertiary, p, t).wrap()),
            )
            .child(
                Button::<S>::new(
                    format!("choose-app-run-{}", candidate.app_root),
                    if running { "Running" } else { "Run" },
                )
                .aria_label(aria)
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(running)
                .on_press(move |s, tx| on_run(s, &app_root, tx))
                .build(p, t),
            );
        list = list.child(item);
    }

    let close_footer = handlers.on_close.clone();
    let close_dismiss = handlers.on_close;
    let footer = dialog_footer(
        DialogActions {
            key: "design-app-choose-sheet",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s, tx| close_footer(s, tx)),
            on_confirm: Box::new(|_, _| {}),
        },
        &state.dialog,
        p,
        t,
    );

    Some(dialog(
        DialogFrame {
            key: "design-app-choose-sheet",
            title: "Choose apps",
            description: Some("Pick the apps design mode runs. The first run of each asks you on a card."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state.dialog,
        list,
        Some(footer),
        move |s, tx| close_dismiss(s, tx),
        m,
        p,
        t,
    ))
}

/// Scan phase for the Connect running server sheet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectScanState {
    #[default]
    Reading,
    Read(DesignAppRunningScan),
    Failed,
}

/// Token for an in-flight `designApp:connect` call, guarding against sheet close/reopen races.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectAttempt {
    pub key: String,
    pub port: u16,
    pub pid: u32,
    pub begun_lifetime: u64,
}

/// State of the Connect running server dialog (`DesignAppConnectSheet`).
#[derive(Debug, Clone, Default)]
pub struct DesignAppConnectSheetState {
    pub dialog: DialogState,
    pub scan_state: ConnectScanState,
    pub filter_root: Option<String>,
    pub show_all: bool,
    pub connecting: Option<String>,
    pub errors: BTreeMap<String, String>,
    reads: u64,
    lifetime: u64,
}

impl DesignAppConnectSheetState {
    /// Creates a closed Connect running server sheet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens the sheet, bumps `lifetime`, resets filters/connecting, and returns the scan read id.
    pub fn open(&mut self, layers: &mut LayerStack, opener: Option<&str>, filter_root: Option<String>) -> u64 {
        self.lifetime += 1;
        self.filter_root = filter_root;
        self.show_all = false;
        self.connecting = None;
        self.dialog.open(layers, opener);
        self.begin_scan()
    }

    /// Closes the sheet and bumps both `lifetime` and `reads` so in-flight calls settle into nothing.
    pub fn close(&mut self, layers: &mut LayerStack) {
        self.lifetime += 1;
        self.reads += 1;
        self.connecting = None;
        self.dialog.close(layers);
    }

    /// Starts a new `designApp:running` scan and returns its generation id.
    pub fn begin_scan(&mut self) -> u64 {
        self.reads += 1;
        self.scan_state = ConnectScanState::Reading;
        self.errors.clear();
        self.reads
    }

    /// Settles a `designApp:running` scan if its `read_id` is still current.
    pub fn finish_scan(&mut self, read_id: u64, result: Result<DesignAppRunningScan, String>) {
        if read_id != self.reads {
            return;
        }
        match result {
            Ok(scan) if scan.ok => self.scan_state = ConnectScanState::Read(scan),
            _ => self.scan_state = ConnectScanState::Failed,
        }
    }

    /// Shows every scanned server, clearing any active `filter_root` filtering.
    pub fn show_all_servers(&mut self) {
        self.show_all = true;
    }

    /// Begins connecting to `server`, returning a [`ConnectAttempt`] guard token.
    pub fn begin_connect(&mut self, server: &DesignAppRunningServer) -> ConnectAttempt {
        let key = format!("{}:{}", server.port, server.pid);
        self.connecting = Some(key.clone());
        self.errors.remove(&key);
        ConnectAttempt { key, port: server.port, pid: server.pid, begun_lifetime: self.lifetime }
    }

    /// Settles a [`ConnectAttempt`]. Returns `true` when the connect succeeded and closed the sheet.
    pub fn finish_connect(
        &mut self,
        attempt: &ConnectAttempt,
        result: Result<DesignAppStatus, String>,
        layers: &mut LayerStack,
    ) -> bool {
        if attempt.begun_lifetime != self.lifetime {
            return false;
        }
        self.connecting = None;
        let message = match result {
            Ok(status) => {
                if let Some(problem) = status.problem {
                    Some(design_app_problem_message(&problem, false))
                } else if status.phase != DesignAppPhase::Running {
                    Some(CONNECT_FAILED.to_owned())
                } else {
                    None
                }
            }
            Err(cause) => Some(if cause.is_empty() { CONNECT_FAILED.to_owned() } else { cause }),
        };
        if let Some(msg) = message {
            self.errors.insert(attempt.key.clone(), msg);
            false
        } else {
            self.close(layers);
            true
        }
    }
}

/// Callback invoked when the user presses Connect on a scanned running server.
pub type ServerConnectHandler<S> = Rc<dyn Fn(&mut S, DesignAppRunningServer, &mut Tx)>;

/// Handlers for [`design_app_connect_sheet_view`].
pub struct ConnectSheetHandlers<S> {
    pub on_connect: ServerConnectHandler<S>,
    pub on_refresh: ActionHandler<S>,
    pub on_show_all: ActionHandler<S>,
    pub on_close: ActionHandler<S>,
}

fn skeleton_row(key: &str, p: &Pal) -> El {
    row()
        .key(key.to_owned())
        .items_center()
        .gap(12.0)
        .px(12.0)
        .py(12.0)
        .a11y_hidden()
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .gap(8.0)
                .child(el().h(10.0).w(120.0).radius(RADII.pill).fill(p.control))
                .child(el().h(8.0).w(180.0).radius(RADII.pill).fill(p.control)),
        )
        .child(el().h(28.0).w(64.0).radius(RADII.control).fill(p.control))
}

/// Builds the Rune `DesignAppConnectSheet` dialog view. Returns `None` while closed.
pub fn design_app_connect_sheet_view<S: 'static>(
    state: &DesignAppConnectSheetState,
    viewport: (f32, f32),
    handlers: ConnectSheetHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.dialog.open {
        return None;
    }

    let body = match &state.scan_state {
        ConnectScanState::Reading => col()
            .key("connect-servers-reading")
            .role("status")
            .label("Reading running servers")
            .busy(true)
            .child(skeleton_row("connect-skeleton-1", p))
            .child(separator(p).mx(12.0))
            .child(skeleton_row("connect-skeleton-2", p)),
        ConnectScanState::Failed | ConnectScanState::Read(_) => {
            let (servers, incomplete) = match &state.scan_state {
                ConnectScanState::Read(scan) => (scan.servers.as_slice(), scan.incomplete),
                _ => (&[][..], false),
            };
            let filtered = state.filter_root.is_some() && !state.show_all;
            let shown: Vec<&DesignAppRunningServer> = if let Some(filter) = state.filter_root.as_deref()
                && !state.show_all
            {
                servers.iter().filter(|s| s.app_root == filter).collect()
            } else {
                servers.iter().collect()
            };

            let mut content = col().gap(8.0);
            if matches!(state.scan_state, ConnectScanState::Failed) {
                content = content.child(
                    styled("Aiden couldn't read the running servers.", Step::Small, Ink::Secondary, p, t).px(12.0),
                );
            } else if shown.is_empty() {
                let empty_msg = match state.filter_root.as_deref() {
                    Some(root) if filtered => {
                        format!("No server of yours is running for {}.", consent_display_text(root))
                    }
                    _ => "No server of yours is running in this workspace's folder.".to_owned(),
                };
                content = content.child(styled(empty_msg, Step::Small, Ink::Secondary, p, t).px(12.0));
            } else {
                let mut list = col().key("connect-servers-list").role("list").label("Running servers");
                for (index, server) in shown.iter().enumerate() {
                    if index > 0 {
                        list = list.child(separator(p).mx(12.0));
                    }
                    let key = format!("{}:{}", server.port, server.pid);
                    let address = running_server_address(server);
                    let process_line = format!(
                        "{} · {}",
                        consent_display_text(&server.process_name),
                        design_app_root_text(&server.folder)
                    );
                    let app_line = format!("App {}", design_app_root_text(&server.app_root));
                    let why_text = (!server.connectable).then_some(server.why).flatten().map(connect_why_message);
                    let error = state.errors.get(&key);

                    let mut left = col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(address.clone()).font(t.code).color(p.text))
                        .child(styled(process_line, Step::Small, Ink::Secondary, p, t).wrap())
                        .child(styled(app_line, Step::Small, Ink::Tertiary, p, t).wrap());
                    if let Some(why) = why_text {
                        left = left.child(
                            styled(why, Step::Small, Ink::Secondary, p, t)
                                .key(format!("design-app-server-{key}"))
                                .mt(4.0)
                                .wrap(),
                        );
                    }
                    if let Some(err) = error {
                        left = left.child(
                            text(err.clone())
                                .key(format!("design-app-server-error-{key}"))
                                .role("alert")
                                .font(t.small)
                                .color(p.status(Tone::Red).ink)
                                .mt(4.0)
                                .wrap(),
                        );
                    }

                    let srv_clone = (*server).clone();
                    let on_connect = handlers.on_connect.clone();
                    let btn_label =
                        if state.connecting.as_deref() == Some(key.as_str()) { "Connecting…" } else { "Connect" };
                    let mut btn = Button::<S>::new(format!("connect-server-btn-{key}"), btn_label)
                        .aria_label(format!("Connect to {address}"))
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(!server.connectable || state.connecting.is_some())
                        .on_press(move |s, tx| on_connect(s, srv_clone.clone(), tx))
                        .build(p, t);
                    if let Some(why) = why_text {
                        btn = btn.description(why);
                    }

                    list = list.child(
                        row()
                            .key(format!("connect-server-row-{key}"))
                            .role("listitem")
                            .items_start()
                            .gap(12.0)
                            .px(12.0)
                            .py(10.0)
                            .child(left)
                            .child(btn),
                    );
                }
                content = content.child(list);
            }

            if incomplete {
                content =
                    content.child(styled("Some servers may be missing.", Step::Small, Ink::Tertiary, p, t).px(12.0));
            }

            let show_all_btn = filtered && servers.len() > shown.len();
            let show_refresh_btn = matches!(state.scan_state, ConnectScanState::Failed) || shown.is_empty();
            if show_all_btn || show_refresh_btn {
                let mut actions_row = row().items_center().gap(6.0).px(6.0);
                if show_all_btn {
                    let on_show_all = handlers.on_show_all.clone();
                    actions_row = actions_row.child(
                        Button::<S>::new("connect-show-all-servers", "Show all servers")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s, tx| on_show_all(s, tx))
                            .build(p, t),
                    );
                }
                if show_refresh_btn {
                    let on_refresh = handlers.on_refresh.clone();
                    actions_row = actions_row.child(
                        Button::<S>::new("connect-refresh-servers", "Refresh")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s, tx| on_refresh(s, tx))
                            .build(p, t),
                    );
                }
                content = content.child(actions_row);
            }
            content
        }
    };

    let close_footer = handlers.on_close.clone();
    let close_dismiss = handlers.on_close;
    let footer = dialog_footer(
        DialogActions {
            key: "design-app-connect-sheet",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s, tx| close_footer(s, tx)),
            on_confirm: Box::new(|_, _| {}),
        },
        &state.dialog,
        p,
        t,
    );

    Some(dialog(
        DialogFrame {
            key: "design-app-connect-sheet",
            title: "Connect running server",
            description: Some("Servers you started from this workspace's folder that listen only on this computer."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state.dialog,
        body,
        Some(footer),
        move |s, tx| close_dismiss(s, tx),
        m,
        p,
        t,
    ))
}
