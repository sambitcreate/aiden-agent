//! An in-memory [`ApprovalsHost`] for tests and offscreen renders: it records replies, keeps a
//! message box draft and reports focus the way the desktop shell does.

use aiden_composer_core::keys::ShortcutTarget;
use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use rune::{Cx, El, TextEdit, col, text_input};

use crate::{ApprovalReply, ApprovalsHost, ApprovalsState, ComputerUseHostKind, ComputerUseReadinessState};

/// The message box's key in [`view`].
pub const MESSAGE_BOX_KEY: &str = "message-box";
/// Another text field's key in [`view`].
pub const OTHER_FIELD_KEY: &str = "other-field";
/// A terminal surface's key in [`view`].
pub const TERMINAL_KEY: &str = "terminal";

/// The fake host.
pub struct FakeApprovalsHost {
    /// The feature's state.
    pub state: ApprovalsState,
    /// Replies sent, in order.
    pub sent: Vec<ApprovalReply>,
    /// Form Fill deselected row orders sent with each reply, when applicable.
    pub sent_form_fill_excluded: Vec<Vec<usize>>,
    /// Texts copied.
    pub copied: Vec<String>,
    /// Computer Use host kind (`Local` or `Remote`).
    pub computer_use_host: ComputerUseHostKind,
    /// Current local Computer Use readiness state.
    pub computer_use_readiness: ComputerUseReadinessState,
    /// Optional status returned on `computer_use_request_permissions`.
    pub computer_use_after_request: Option<ComputerUseReadinessState>,
    /// Optional status returned on `computer_use_check_again`.
    pub computer_use_after_check_again: Option<ComputerUseReadinessState>,
    /// Recorded `computerUse:status` check calls (true = force fresh probe).
    pub computer_use_status_checks: Vec<bool>,
    /// Count of `computerUse:requestPermissions` calls.
    pub computer_use_permission_requests: usize,
    /// Optional error message from permission request.
    pub computer_use_permission_request_error: Option<String>,
    /// Optional disabled reason on the approval card.
    pub disabled_reason: Option<String>,
    /// The injected clock (ms).
    pub now: i64,
    /// Reduce Motion.
    pub reduced: bool,
    /// The message box.
    pub draft: TextEdit,
    /// A staged attachment or skill marks the empty box (`data-message-draft="attached"`).
    pub staged: bool,
    /// Another text field.
    pub other: TextEdit,
    /// Another layer (a menu) is open on top.
    pub layer_open: bool,
    /// Show the message box and other surfaces under the card.
    pub with_composer: bool,
    /// The window height the host reports (`None`: unknown).
    pub window_height: Option<f32>,
    /// The platform the host reports (defaults to this build's).
    pub platform: Platform,
}

impl FakeApprovalsHost {
    /// A host with `state`.
    pub fn new(state: ApprovalsState) -> Self {
        Self {
            state,
            sent: Vec::new(),
            sent_form_fill_excluded: Vec::new(),
            copied: Vec::new(),
            computer_use_host: ComputerUseHostKind::Local,
            computer_use_readiness: ComputerUseReadinessState::Checking,
            computer_use_after_request: None,
            computer_use_after_check_again: None,
            computer_use_status_checks: Vec::new(),
            computer_use_permission_requests: 0,
            computer_use_permission_request_error: None,
            disabled_reason: None,
            now: 1_000_000,
            reduced: false,
            draft: TextEdit::new(""),
            staged: false,
            other: TextEdit::new(""),
            layer_open: false,
            with_composer: false,
            window_height: None,
            platform: Platform::current(),
        }
    }

    /// Decisions sent as `("allow" | "deny", scope)`, the shape the TS tests record.
    pub fn decisions(&self) -> Vec<(&'static str, Option<&'static str>)> {
        self.sent
            .iter()
            .map(|r| (if r.decision == crate::Decision::Allow { "allow" } else { "deny" }, r.scope.map(|s| s.as_str())))
            .collect()
    }

    /// Settles every reply in flight as delivered, as the gate does.
    pub fn settle_all(&mut self) {
        if let Some(reply) = self.sent.last().cloned() {
            self.state.settle(&reply.approval_id, Ok(()));
        }
    }
}

impl AppEnv for FakeApprovalsHost {
    fn now_ms(&self) -> i64 {
        self.now
    }
    fn platform(&self) -> Platform {
        self.platform
    }
    fn reduced_motion(&self) -> bool {
        self.reduced
    }
}
impl AppFeedback for FakeApprovalsHost {}
impl AppOverlays for FakeApprovalsHost {}

impl ApprovalsHost for FakeApprovalsHost {
    fn approvals(&self) -> &ApprovalsState {
        &self.state
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        &mut self.state
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        self.sent.push(reply.clone());
    }
    fn send_form_fill_decision(&mut self, reply: &ApprovalReply, excluded_orders: &[usize]) {
        self.sent.push(reply.clone());
        self.sent_form_fill_excluded.push(excluded_orders.to_vec());
    }
    fn computer_use_host_kind(&self) -> ComputerUseHostKind {
        self.computer_use_host
    }
    fn computer_use_readiness(&self) -> ComputerUseReadinessState {
        self.computer_use_readiness.clone()
    }
    fn computer_use_check_again(&mut self) {
        self.computer_use_status_checks.push(true);
        if let Some(next) = self.computer_use_after_check_again.take() {
            self.computer_use_readiness = next;
        }
    }
    fn computer_use_request_permissions(&mut self) {
        self.computer_use_permission_requests += 1;
        if let Some(next) = self.computer_use_after_request.take() {
            self.computer_use_readiness = next;
        }
    }
    fn computer_use_permission_request_error(&self) -> Option<&str> {
        self.computer_use_permission_request_error.as_deref()
    }
    fn approval_disabled_reason(&self) -> Option<&str> {
        self.disabled_reason.as_deref()
    }
    fn copy_text(&mut self, text: &str, tx: &mut rune::Tx) {
        self.copied.push(text.to_owned());
        tx.copy(text.to_owned());
    }
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget {
        let focused = focused.unwrap_or("");
        let message_box = focused.ends_with(MESSAGE_BOX_KEY);
        ShortcutTarget {
            reserved_surface: focused.ends_with(TERMINAL_KEY),
            editable: message_box || focused.ends_with(OTHER_FIELD_KEY),
            message_box,
            overlay_open: self.layer_open,
        }
    }
    fn window_height(&self) -> Option<f32> {
        self.window_height
    }
    fn message_drafts(&self) -> Vec<String> {
        let text = self.draft.text.as_str();
        vec![if text.is_empty() && self.staged { "attached".to_owned() } else { text.to_owned() }]
    }
}

/// The card over a message box (and, for key tests, another field and a terminal), wrapped in
/// [`crate::approval_keys`]: the chat footer as the shell mounts it.
pub fn view(host: &FakeApprovalsHost, cx: &mut Cx<FakeApprovalsHost>) -> El {
    let p =
        aiden_ui::Pal::fallback(if cx.system_dark() { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light });
    let t = aiden_ui::Type::at(14.0, 12.0);
    let mut root =
        col().w_full().h_full().padding(16.0).gap(8.0).fill(p.window_base).child(crate::card::view_with(host, &p, &t));
    if host.with_composer {
        root = root
            .child(
                text_input(&host.draft, t.regular)
                    .key(MESSAGE_BOX_KEY)
                    .label("Message")
                    .on_edit(|h: &mut FakeApprovalsHost| &mut h.draft),
            )
            .child(
                text_input(&host.other, t.regular)
                    .key(OTHER_FIELD_KEY)
                    .label("Search")
                    .single_line()
                    .on_edit(|h: &mut FakeApprovalsHost| &mut h.other),
            )
            .child(rune::el().key(TERMINAL_KEY).label("Terminal").focusable(true).h(20.0).w_full());
    }
    crate::approval_keys::<FakeApprovalsHost>(root)
}
