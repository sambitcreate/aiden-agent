//! Design-app consent cards (`launch`, `attach`, `scaffold`, `board`) and person-started problem
//! toasts (`renderer/design/design-app-consent.tsx` and `design-app-consent-store.ts`).

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_design_core::design_app::{
    ConsentScriptPart, DESIGN_APP_ATTACH_SCOPE, DESIGN_APP_BOARD_BUNDLED_CONSENT_SCOPE,
    DESIGN_APP_BOARD_BUNDLED_INSTALL_CONSENT_SCOPE, DESIGN_APP_BOARD_CONSENT_SCOPE, DESIGN_APP_CONSENT_SCOPE,
    DESIGN_APP_INSTALL_NOTE, DESIGN_APP_SAVES_CHOICE, DESIGN_APP_SCAFFOLD_NETWORK, DESIGN_APP_SCAFFOLD_NO_SCRIPTS,
    DesignAppPhase, DesignAppProblem, DesignAppsSnapshot, consent_display_text, consent_script_parts,
    design_app_problem_message, design_app_root_text,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::toast::{ToastKind, ToastSpec, ToastStack};
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, icon, row, text};
use serde_json::Value;

use crate::app_chrome::types::{
    DesignAppAttachRequest, DesignAppConsentAnswer, DesignAppConsentRequest, DesignAppLaunchReason,
    DesignAppLaunchRequest, DesignAppScaffoldRequest, DesignBoardConsentReason, DesignBoardConsentRequest,
    DesignBoardRuntime, DesignMockKind, parse_design_app_consent_request,
};

/// Maximum scaffold files displayed before `"and N more"`.
pub const SCAFFOLD_FILES_SHOWN: usize = 40;

const ANSWER_FAILED: &str = "Aiden couldn't send your answer.";
const CRASHED: &str = "The app's dev server stopped.";

/// Returns `true` when `problem` should never raise a toast (the person saw it in place or caused it).
pub fn is_quiet_problem(problem: &DesignAppProblem) -> bool {
    matches!(
        problem,
        DesignAppProblem::ConsentDeclined
            | DesignAppProblem::ConsentUnanswered
            | DesignAppProblem::ConsentUnavailable
            | DesignAppProblem::DesktopOnly
            | DesignAppProblem::AttachNotLoopback
            | DesignAppProblem::AttachUnreachable
            | DesignAppProblem::AttachNotInApp
            | DesignAppProblem::AttachUrlInvalid
            | DesignAppProblem::AlreadyRunning { .. }
    )
}

/// The scaffold card's question (3d S102): React mocks of a desktop/native app or a starter app.
pub fn scaffold_question(mock_kind: DesignMockKind, shell_label: Option<&str>, folder: &str) -> String {
    let folder = format!("{}/", consent_display_text(folder));
    if mock_kind == DesignMockKind::Starter {
        return format!("This folder has no web app. Add a small React app in {folder} to design in?");
    }
    let what = match shell_label {
        Some(label) if !label.is_empty() => {
            let article = if label.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
            format!("{article} {label} app")
        }
        _ => "a React app that isn't a web app".to_owned(),
    };
    format!("This is {what}, so it can't run on the canvas. Make React mocks of its screens in {folder} to iterate on?")
}

/// Key of the card root element for `request_id`.
pub fn consent_card_key(request_id: &str) -> String {
    format!("design-app-consent-card-{request_id}")
}

/// Key of the `Not now` button for `request_id` (default focus target).
pub fn consent_not_now_key(request_id: &str) -> String {
    format!("design-app-consent-not-now-{request_id}")
}

/// Key of the `Allow` / `Add design app` button for `request_id`.
pub fn consent_allow_key(request_id: &str) -> String {
    format!("design-app-consent-allow-{request_id}")
}

/// Key of the scrollable details region for `request_id`.
pub fn consent_details_key(request_id: &str) -> String {
    format!("design-app-consent-details-{request_id}")
}

/// Per-card interactive scroll and answering state.
#[derive(Debug, Clone, Default)]
pub struct ConsentCardUiState {
    pub answering: Option<DesignAppConsentAnswer>,
    pub scroll_top: f32,
    pub scroll_height: f32,
    pub client_height: f32,
}

impl ConsentCardUiState {
    /// Whether more content sits below the current scroll viewport (`scrollTop + clientHeight < scrollHeight - 1`).
    pub fn has_more_below(&self) -> bool {
        self.scroll_height > 0.0 && self.scroll_top + self.client_height < self.scroll_height - 1.0
    }
}

/// Window-wide store for design-app consent cards, in arrival order (`design-app-consent-store.ts`).
#[derive(Debug, Clone, Default)]
pub struct DesignAppConsentStore {
    waiting: Vec<DesignAppConsentRequest>,
    pub cards: BTreeMap<String, ConsentCardUiState>,
    pub answer_calls: Vec<(String, DesignAppConsentAnswer)>,
    pub toasts: ToastStack,
    now_ms: f64,
}

impl DesignAppConsentStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets every card, scroll state, toast, and recorded answer (test isolation).
    pub fn reset(&mut self) {
        self.waiting.clear();
        self.cards.clear();
        self.answer_calls.clear();
        self.toasts = ToastStack::new();
    }

    /// Validates and enqueues a raw JSON `designApp:consent` payload; malformed payloads are ignored.
    pub fn receive_json(&mut self, value: &Value) -> bool {
        let Some(req) = parse_design_app_consent_request(value) else {
            return false;
        };
        self.receive_request(req);
        true
    }

    /// Enqueues a typed consent request (replacing an existing card with the same `request_id` in
    /// place or appending at the end so cards display oldest-first).
    pub fn receive_request(&mut self, request: DesignAppConsentRequest) {
        let id = request.request_id().to_owned();
        if let Some(existing) = self.waiting.iter_mut().find(|r| r.request_id() == id) {
            *existing = request;
        } else {
            self.waiting.push(request);
        }
        self.cards.entry(id).or_default();
    }

    /// Drops `request_id` when `designApp:consentClosed` arrives or an answer finishes.
    pub fn receive_closed(&mut self, request_id: &str) {
        self.waiting.retain(|r| r.request_id() != request_id);
        self.cards.remove(request_id);
    }

    /// Returns all waiting requests for `chat_id`, oldest first.
    pub fn waiting_for(&self, chat_id: Option<&str>) -> Vec<&DesignAppConsentRequest> {
        let Some(chat_id) = chat_id else {
            return Vec::new();
        };
        self.waiting.iter().filter(|r| r.chat_id() == chat_id).collect()
    }

    /// Updates the scroll metrics of a card's details region.
    pub fn set_scroll(&mut self, request_id: &str, scroll_top: f32, client_height: f32, scroll_height: f32) {
        let state = self.cards.entry(request_id.to_owned()).or_default();
        state.scroll_top = scroll_top;
        state.client_height = client_height;
        state.scroll_height = scroll_height;
    }

    /// Begins answering `request_id` with `choice`. Returns `false` if already answering.
    pub fn begin_answer(&mut self, request_id: &str, choice: DesignAppConsentAnswer) -> bool {
        if !self.waiting.iter().any(|r| r.request_id() == request_id) {
            return false;
        }
        let state = self.cards.entry(request_id.to_owned()).or_default();
        if state.answering.is_some() {
            return false;
        }
        state.answering = Some(choice);
        self.answer_calls.push((request_id.to_owned(), choice));
        true
    }

    /// Completes an in-flight answer with `Ok(accepted)` or `Err(message)` and drops the card.
    pub fn finish_answer(&mut self, request_id: &str, result: Result<bool, String>) {
        match result {
            Ok(true) => {}
            Ok(false) => {
                self.now_ms += 1.0;
                self.toasts.push(
                    ToastSpec {
                        kind: ToastKind::Info,
                        title: "Aiden is no longer waiting for this answer.".to_owned(),
                        ..ToastSpec::default()
                    },
                    48.0,
                    self.now_ms,
                );
            }
            Err(message) => {
                self.now_ms += 1.0;
                let title = if message.is_empty() { ANSWER_FAILED.to_owned() } else { message };
                self.toasts.push(
                    ToastSpec { kind: ToastKind::Error, title, ..ToastSpec::default() },
                    48.0,
                    self.now_ms,
                );
            }
        }
        self.receive_closed(request_id);
    }

    /// Returns whether `focused_key` is already inside any design-app consent card, so a newly
    /// arriving card leaves focus where the user is working.
    pub fn focus_inside_any_card(&self, focused_key: Option<&str>) -> bool {
        let Some(key) = focused_key else {
            return false;
        };
        key.contains("design-app-consent-")
    }
}

/// Tracks person-started app problems and raises at most one toast per `(workspaceId, appRoot, revision)`.
#[derive(Debug, Clone, Default)]
pub struct DesignAppProblemToastsState {
    toasted: BTreeMap<(String, String), u64>,
    pub toasts: ToastStack,
    now_ms: f64,
}

impl DesignAppProblemToastsState {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets toasted revisions and toasts.
    pub fn reset(&mut self) {
        self.toasted.clear();
        self.toasts = ToastStack::new();
    }

    /// Handles a `designApp:status` snapshot, raising fixed-message error toasts for person-started
    /// apps with loud problems or crashes, never including the untrusted output tail.
    pub fn on_status(&mut self, snapshot: &DesignAppsSnapshot) {
        for app in &snapshot.apps {
            if app.started_by.as_deref() != Some("person") {
                continue;
            }
            let message = match &app.problem {
                Some(problem) if !is_quiet_problem(problem) => {
                    Some(design_app_problem_message(problem, app.mock == Some(true)))
                }
                None if app.phase == DesignAppPhase::Crashed => Some(CRASHED.to_owned()),
                _ => None,
            };
            let Some(message) = message else {
                continue;
            };
            let key = (app.workspace_id.clone(), app.app_root.clone());
            if self.toasted.get(&key).copied() == Some(app.revision) {
                continue;
            }
            self.toasted.insert(key, app.revision);
            self.now_ms += 1.0;
            self.toasts.push(
                ToastSpec { kind: ToastKind::Error, title: message, ..ToastSpec::default() },
                48.0,
                self.now_ms,
            );
        }
    }

    /// Visible toast titles currently on the stack.
    pub fn toast_titles(&self) -> Vec<String> {
        self.toasts.placements().into_iter().filter_map(|p| self.toasts.spec(p.id).map(|s| s.title.clone())).collect()
    }
}

/// Callback invoked when the user presses `Allow` / `Add design app`, `Not now`, or `Escape`.
pub type AppConsentAnswerHandler<S> = Rc<dyn Fn(&mut S, &str, DesignAppConsentAnswer, &mut Tx)>;

fn format_script_parts(script_text: &str) -> String {
    let mut out = String::new();
    for part in consent_script_parts(script_text) {
        match part {
            ConsentScriptPart::Break => out.push_str("↵\n"),
            ConsentScriptPart::Gap(g) => out.push_str(&g),
            ConsentScriptPart::Text(t) => out.push_str(&t),
        }
    }
    out
}

fn script_well(label: &str, script_text: &str, count_lines: bool, p: &Pal, t: &Type) -> El {
    let line_count = script_text.split('\n').count();
    let heading =
        if count_lines && line_count > 1 { format!("{label} · {line_count} lines") } else { label.to_owned() };
    let formatted = format_script_parts(script_text);
    col().mt(8.0).min_w(0.0).gap(4.0).child(text(heading).font(t.small).color(p.text2)).child(
        col()
            .radius(RADII.control)
            .fill(p.control)
            .px(12.0)
            .py(8.0)
            .child(text(formatted).font(t.code).color(p.text).wrap()),
    )
}

fn card_shell<S: 'static>(request_id: &str, title: &str, on_answer: AppConsentAnswerHandler<S>, p: &Pal) -> El {
    let req_id = request_id.to_owned();
    col()
        .key(consent_card_key(request_id))
        .role("group")
        .label(title.to_owned())
        .radius(RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(8.0)
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                on_answer(s, &req_id, DesignAppConsentAnswer::Decline, tx);
                return true;
            }
            false
        })
}

#[allow(clippy::too_many_arguments, reason = "explicit card action bar props")]
fn card_actions<S: 'static>(
    request_id: &str,
    answering: Option<DesignAppConsentAnswer>,
    allow_label: &str,
    allow_busy_label: &str,
    more_below: bool,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let disabled = answering.is_some();
    let req_decline = request_id.to_owned();
    let req_allow = request_id.to_owned();
    let on_decline = on_answer.clone();
    let on_allow = on_answer;
    let primary_label = if answering == Some(DesignAppConsentAnswer::Allow) { allow_busy_label } else { allow_label };

    let mut bar = row().items_center().justify_end().gap(6.0);
    if more_below {
        bar = bar.child(text("Scroll for more").font(t.small).color(p.text3).grow(1.0));
    }
    bar.child(
        Button::<S>::new(consent_not_now_key(request_id), "Not now")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(disabled)
            .on_press(move |s, tx| on_decline(s, &req_decline, DesignAppConsentAnswer::Decline, tx))
            .build(p, t)
            .press_on_return(),
    )
    .child(
        Button::<S>::new(consent_allow_key(request_id), primary_label)
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(disabled)
            .on_press(move |s, tx| on_allow(s, &req_allow, DesignAppConsentAnswer::Allow, tx))
            .build(p, t)
            .press_on_return(),
    )
}

fn launch_card_view<S: 'static>(
    request: &DesignAppLaunchRequest,
    ui: &ConsentCardUiState,
    stacked: bool,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let again = matches!(request.reason, DesignAppLaunchReason::Changed | DesignAppLaunchReason::Install);
    let title = format!("Run {} app{}?", request.framework_label, if again { " again" } else { "" });
    let subtitle = match &request.package_name {
        Some(pkg) if !pkg.is_empty() => {
            format!("{} · {}", consent_display_text(&request.app_root), consent_display_text(pkg))
        }
        _ => consent_display_text(&request.app_root),
    };

    let mut details = col()
        .key(consent_details_key(&request.request_id))
        .role("region")
        .label("What Allow runs")
        .focusable(true)
        .focus_default(p)
        .min_w(0.0)
        .max_h(if stacked { 200.0 } else { 400.0 })
        .pl(22.0)
        .scroll(ScrollSpec::default())
        .child(script_well("Runs", &request.run_command, false, p, t));

    if let Some(install_cmd) = &request.install_command {
        details = details
            .child(script_well("Installs first", install_cmd, false, p, t))
            .child(text(DESIGN_APP_INSTALL_NOTE).font(t.small).color(p.text3).mt(4.0).wrap());
    }
    for script in &request.scripts {
        let label = format!("Script {}", consent_display_text(&script.name));
        details = details.child(script_well(&label, &script.text, true, p, t));
    }
    if !request.launch_files.is_empty() {
        let joined = request.launch_files.iter().map(|f| consent_display_text(f)).collect::<Vec<_>>().join(", ");
        details = details.child(text(format!("Also reads {joined}")).font(t.small).color(p.text2).mt(8.0).wrap());
    }
    if request.saves_choice {
        details = details.child(text(DESIGN_APP_SAVES_CHOICE).font(t.small).color(p.text2).mt(8.0).wrap());
    }
    details = details.child(text(DESIGN_APP_CONSENT_SCOPE).font(t.small).color(p.text3).mt(8.0).wrap());

    card_shell(&request.request_id, &title, on_answer.clone(), p)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(&lucide::APP_WINDOW, 14.0).color(p.text2).a11y_hidden().mt(2.0))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(p.text).wrap())
                        .child(text(subtitle).font(t.small).color(p.text2).wrap()),
                ),
        )
        .child(details)
        .child(card_actions(
            &request.request_id,
            ui.answering,
            "Allow",
            "Starting…",
            ui.has_more_below(),
            on_answer,
            p,
            t,
        ))
}

fn attach_card_view<S: 'static>(
    request: &DesignAppAttachRequest,
    ui: &ConsentCardUiState,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let address = request.url.strip_prefix("http://").unwrap_or(&request.url);
    let title = format!("Connect to {} at {address}?", consent_display_text(&request.process_name));
    let config_line = format!(".aiden/canvas.json asks for {}", consent_display_text(&request.config_url));
    let folder_line = format!("Folder: {}", design_app_root_text(&request.folder));
    let app_line = format!("App {}", design_app_root_text(&request.app_root));

    card_shell(&request.request_id, &title, on_answer.clone(), p)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(&lucide::APP_WINDOW, 14.0).color(p.text2).a11y_hidden().mt(2.0))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(p.text).wrap())
                        .child(text(config_line).font(t.small).color(p.text2).wrap())
                        .child(text(folder_line).font(t.small).color(p.text2).wrap())
                        .child(text(app_line).font(t.small).color(p.text2).wrap())
                        .child(text(DESIGN_APP_ATTACH_SCOPE).font(t.small).color(p.text3).mt(6.0).wrap()),
                ),
        )
        .child(card_actions(&request.request_id, ui.answering, "Allow", "Connecting…", false, on_answer, p, t))
}

fn scaffold_card_view<S: 'static>(
    request: &DesignAppScaffoldRequest,
    ui: &ConsentCardUiState,
    stacked: bool,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let title = scaffold_question(request.mock_kind, request.shell_label.as_deref(), &request.folder);
    let subtitle = format!("Adds {}/ and an entry in .aiden/canvas.json", consent_display_text(&request.folder));
    let packages = request
        .packages
        .iter()
        .map(|entry| format!("{} {}", consent_display_text(&entry.name), consent_display_text(&entry.version)))
        .collect::<Vec<_>>()
        .join(", ");
    let shown_count = request.files.len().min(SCAFFOLD_FILES_SHOWN);
    let hidden = request.files.len().saturating_sub(shown_count);

    let mut file_list = col().role("list").label("Files it writes").mt(2.0).gap(1.0);
    for file in &request.files[..shown_count] {
        file_list = file_list.child(text(consent_display_text(file)).role("listitem").font(t.code).color(p.text2));
    }
    if hidden > 0 {
        file_list = file_list.child(text(format!("and {hidden} more")).role("listitem").font(t.small).color(p.text2));
    }

    let mut details = col()
        .key(consent_details_key(&request.request_id))
        .role("region")
        .label("What Add design app does")
        .focusable(true)
        .focus_default(p)
        .min_w(0.0)
        .max_h(if stacked { 200.0 } else { 400.0 })
        .pl(22.0)
        .scroll(ScrollSpec::default())
        .child(script_well("Installs", &request.install_command, false, p, t))
        .child(text(packages).font(t.small).color(p.text2).mt(4.0).wrap())
        .child(
            text(format!("{DESIGN_APP_SCAFFOLD_NETWORK} {DESIGN_APP_SCAFFOLD_NO_SCRIPTS}"))
                .font(t.small)
                .color(p.text3)
                .mt(4.0)
                .wrap(),
        )
        .child(script_well("Runs", &request.run_command, false, p, t));
    for script in &request.scripts {
        let label = format!("Script {}", consent_display_text(&script.name));
        details = details.child(script_well(&label, &script.text, true, p, t));
    }
    details = details
        .child(text("Writes").font(t.small).color(p.text2).mt(8.0))
        .child(file_list)
        .child(text(DESIGN_APP_CONSENT_SCOPE).font(t.small).color(p.text3).mt(8.0).wrap());

    card_shell(&request.request_id, &title, on_answer.clone(), p)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(&lucide::APP_WINDOW, 14.0).color(p.text2).a11y_hidden().mt(2.0))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(p.text).wrap())
                        .child(text(subtitle).font(t.small).color(p.text2).wrap()),
                ),
        )
        .child(details)
        .child(card_actions(
            &request.request_id,
            ui.answering,
            "Add design app",
            "Adding…",
            ui.has_more_below(),
            on_answer,
            p,
            t,
        ))
}

fn board_card_view<S: 'static>(
    request: &DesignBoardConsentRequest,
    ui: &ConsentCardUiState,
    stacked: bool,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let again = request.reason == DesignBoardConsentReason::Changed;
    let title = format!("Start {} component board{}?", request.framework_label, if again { " again" } else { "" });
    let subtitle = match &request.package_name {
        Some(pkg) if !pkg.is_empty() => {
            format!("{} · {}", design_app_root_text(&request.app_root), consent_display_text(pkg))
        }
        _ => design_app_root_text(&request.app_root),
    };
    let scope_copy = match request.runtime {
        DesignBoardRuntime::BundledVite => {
            if request.install_command.is_some() {
                DESIGN_APP_BOARD_BUNDLED_INSTALL_CONSENT_SCOPE
            } else {
                DESIGN_APP_BOARD_BUNDLED_CONSENT_SCOPE
            }
        }
        DesignBoardRuntime::AppVite => DESIGN_APP_BOARD_CONSENT_SCOPE,
    };

    let mut details = col()
        .key(consent_details_key(&request.request_id))
        .role("region")
        .label("What Allow runs")
        .focusable(true)
        .focus_default(p)
        .min_w(0.0)
        .max_h(if stacked { 200.0 } else { 400.0 })
        .pl(22.0)
        .scroll(ScrollSpec::default());

    if let Some(install_cmd) = &request.install_command {
        details = details.child(script_well("Installs", install_cmd, false, p, t));
        if let Some(pkgs) = &request.packages
            && !pkgs.is_empty()
        {
            let joined = pkgs
                .iter()
                .map(|pkg| format!("{} {}", consent_display_text(&pkg.name), consent_display_text(&pkg.version)))
                .collect::<Vec<_>>()
                .join(", ");
            details = details.child(text(joined).font(t.small).color(p.text2).mt(6.0).wrap());
        }
        details = details
            .child(
                text(format!("{DESIGN_APP_SCAFFOLD_NETWORK} {DESIGN_APP_SCAFFOLD_NO_SCRIPTS}"))
                    .font(t.small)
                    .color(p.text3)
                    .mt(4.0)
                    .wrap(),
            )
            .child(
                text("Saved once in Aiden's app data (never inside your workspace).")
                    .font(t.small)
                    .color(p.text3)
                    .mt(4.0)
                    .wrap(),
            );
    }
    details = details.child(script_well("Runs", &request.run_command, false, p, t));
    if !request.launch_files.is_empty() {
        let joined = request.launch_files.iter().map(|f| consent_display_text(f)).collect::<Vec<_>>().join(", ");
        details = details.child(text(format!("Also reads {joined}")).font(t.small).color(p.text2).mt(8.0).wrap());
    }
    details = details.child(text(scope_copy).font(t.small).color(p.text3).mt(8.0).wrap());

    card_shell(&request.request_id, &title, on_answer.clone(), p)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(&lucide::COMPONENT, 14.0).color(p.text2).a11y_hidden().mt(2.0))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(p.text).wrap())
                        .child(text(subtitle).font(t.small).color(p.text2).wrap()),
                ),
        )
        .child(details)
        .child(card_actions(
            &request.request_id,
            ui.answering,
            "Allow",
            "Starting…",
            ui.has_more_below(),
            on_answer,
            p,
            t,
        ))
}

/// Builds a single `DesignAppConsentCard` view for any of the 4 consent kinds.
pub fn design_app_consent_card_view<S: 'static>(
    request: &DesignAppConsentRequest,
    ui: &ConsentCardUiState,
    stacked: bool,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    match request {
        DesignAppConsentRequest::Launch(r) => launch_card_view(r, ui, stacked, on_answer, p, t),
        DesignAppConsentRequest::Attach(r) => attach_card_view(r, ui, on_answer, p, t),
        DesignAppConsentRequest::Scaffold(r) => scaffold_card_view(r, ui, stacked, on_answer, p, t),
        DesignAppConsentRequest::Board(r) => board_card_view(r, ui, stacked, on_answer, p, t),
    }
}

/// Builds the stack of all waiting consent cards for a chat, oldest first (`DesignAppConsentCards`).
pub fn design_app_consent_cards_view<S: 'static>(
    store: &DesignAppConsentStore,
    chat_id: &str,
    on_answer: AppConsentAnswerHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let requests = store.waiting_for(Some(chat_id));
    let stacked = requests.len() > 1;
    let default_ui = ConsentCardUiState::default();
    let mut stack = col().key(format!("design-app-consent-cards-{chat_id}")).gap(8.0).pb(8.0);
    for request in requests {
        let ui = store.cards.get(request.request_id()).unwrap_or(&default_ui);
        stack = stack.child(design_app_consent_card_view(request, ui, stacked, on_answer.clone(), p, t));
    }
    stack
}
