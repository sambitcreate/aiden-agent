//! port-of: renderer/components/settings/remote-access-settings.test.tsx

use aiden_core::Platform;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::remote_access::work::{finish, start};
use aiden_feature_settings::remote_access::{
    RemoteAnswer, RemoteApprovedRootView, RemoteBeginPairingResult, RemoteConnectionMode, RemoteDeviceView,
    RemotePairingBootstrapView, RemotePairingRequestPrompt, RemotePairingStatusState, RemotePairingStatusView,
    RemotePairingTransport, RemoteSettingsSnapshot, RemoteSetupReview, RemoteStatusView, RemoteTakeoverReview,
    RemoteWork, close_open_pairing, page as remote_access_page, pairing_request_overlay, setup_review,
    sync_remote_snapshot, tick_live_poll, view,
};
use aiden_feature_settings::{Look, SettingsHost, SettingsUi};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_rune_test::Harness;
use aiden_settings_core::{SettingsCapabilities, SettingsSection};
use rune::{Cx, El, Tx, col};

use crate::{has_text, states};

// Never a legitimate piece of UI copy: any appearance in the DOM is a leak.
const PAIRING_SECRET: &str = "SENTINEL-PAIRING-SECRET-7f3c9a";
const MANUAL_CODE: &str = "ABCD-EFGH-JKLM";
const INSTANCE_ID: &str = "instance-0000-4a1b2c";
const NOW_MS: i64 = 1_760_000_000_000;

fn default_status() -> RemoteStatusView {
    RemoteStatusView {
        enabled: true,
        running: true,
        connection_mode: RemoteConnectionMode::Lan,
        lan_port: 48_100,
        lan_endpoint: Some("https://192.168.1.20:48100/api/aiden/v1".to_owned()),
        tailscale_endpoint: None,
        tailscale_route_preview: None,
        tailscale_connected: false,
        tailscale_installed: true,
        tailscale_route_state: "available".to_owned(),
        tailscale_error_code: None,
        paired_device_count: 0,
        approved_root_count: 0,
        accept_pairing_requests: None,
        error_code: None,
        error: None,
    }
}

fn default_snapshot() -> RemoteSettingsSnapshot {
    RemoteSettingsSnapshot {
        instance_id: INSTANCE_ID.to_owned(),
        display_name: "Studio Mac".to_owned(),
        status: default_status(),
        devices: vec![],
        approved_roots: vec![],
        pairing: None,
    }
}

fn default_device() -> RemoteDeviceView {
    RemoteDeviceView {
        id: "device-1".to_owned(),
        name: "Sam's iPhone".to_owned(),
        device_type: "iphone".to_owned(),
        client_version: "1.0.0".to_owned(),
        capabilities: vec![],
        created_at: NOW_MS - 60_000,
        last_seen_at: NOW_MS - 1_000,
        revoked_at: None,
    }
}

fn iso_future(offset_ms: i64) -> String {
    let total_ms = NOW_MS + offset_ms;
    let secs = total_ms.div_euclid(1_000);
    let ms = total_ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

fn make_bootstrap(session_id: &str, endpoint: &str) -> RemotePairingBootstrapView {
    RemotePairingBootstrapView {
        pairing_session_id: session_id.to_owned(),
        protocol_version: 1,
        instance_id: INSTANCE_ID.to_owned(),
        endpoint: endpoint.to_owned(),
        server_spki_sha256: "0123456789abcdef0123456789abcdef".to_owned(),
        secret: PAIRING_SECRET.to_owned(),
        expires_at: iso_future(300_000),
        qr_payload: format!(r#"{{"v":1,"endpoint":"{endpoint}","secret":"{PAIRING_SECRET}"}}"#),
        manual_code: MANUAL_CODE.to_owned(),
    }
}

struct RemoteTestHost {
    inner: FakeSettingsHost,
    /// Computers that ask to connect.
    requests: Vec<RemotePairingRequestPrompt>,
    platform: Platform,
    bots: bool,
    snapshot: RemoteSettingsSnapshot,
    sessions: usize,
    clipboard: Vec<String>,
    toasts: Vec<String>,
    begin_pairing_calls: Vec<RemotePairingTransport>,
    setup_pairing_calls: Vec<(RemotePairingTransport, RemoteSetupReview)>,
    close_pairing_calls: Vec<String>,
    /// Closing the pairing window fails.
    close_pairing_fails: bool,
    set_enabled_calls: Vec<bool>,
    set_display_name_calls: Vec<String>,
    revoke_device_calls: Vec<String>,
    add_root_calls: usize,
    remove_root_calls: Vec<String>,
    move_port_calls: usize,
    takeover_calls: Vec<String>,
    reconcile_calls: usize,
    begin_pairing_override: Option<Result<RemoteBeginPairingResult, String>>,
    setup_pairing_override: Option<Result<RemoteBeginPairingResult, String>>,
    takeover_override: Option<String>,
    /// Refuse a setup whose review no longer matches the snapshot, as main does.
    refuse_drifted_setup: bool,
    /// Answers wait for [`RemoteTestHost::let_go`], as they do while a computer is slow.
    hold_work: bool,
    held_work: Vec<(RemoteWork, Result<RemoteAnswer, String>)>,
}

impl RemoteTestHost {
    fn new(snapshot: RemoteSettingsSnapshot) -> Self {
        Self {
            inner: FakeSettingsHost::new(SettingsSection::RemoteAccess),
            platform: Platform::MacOs,
            bots: false,
            snapshot,
            sessions: 0,
            clipboard: vec![],
            toasts: vec![],
            begin_pairing_calls: vec![],
            setup_pairing_calls: vec![],
            close_pairing_calls: vec![],
            close_pairing_fails: false,
            set_enabled_calls: vec![],
            set_display_name_calls: vec![],
            revoke_device_calls: vec![],
            add_root_calls: 0,
            remove_root_calls: vec![],
            move_port_calls: 0,
            takeover_calls: vec![],
            reconcile_calls: 0,
            begin_pairing_override: None,
            setup_pairing_override: None,
            takeover_override: None,
            refuse_drifted_setup: false,
            requests: vec![],
            hold_work: false,
            held_work: vec![],
        }
    }

    fn pair(&mut self, transport: RemotePairingTransport) -> RemoteBeginPairingResult {
        self.sessions += 1;
        let endpoint = if transport == RemotePairingTransport::Tailscale {
            "https://studio.tailnet.ts.net/api/aiden/v1"
        } else {
            "https://192.168.1.20:48100/api/aiden/v1"
        };
        let next = make_bootstrap(&format!("pairing-{}", self.sessions), endpoint);
        self.snapshot.pairing = Some(RemotePairingStatusView {
            session_id: next.pairing_session_id.clone(),
            state: RemotePairingStatusState::AwaitingScan,
            device_id: None,
        });
        RemoteBeginPairingResult::Bootstrap(next)
    }
}

impl AppEnv for RemoteTestHost {
    fn platform(&self) -> Platform {
        self.platform
    }
    fn now_ms(&self) -> i64 {
        NOW_MS
    }
}

impl AppFeedback for RemoteTestHost {
    fn toast(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(title.to_owned());
    }
    fn toast_success(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(title.to_owned());
    }
    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(title.to_owned());
    }
}

impl AppOverlays for RemoteTestHost {}

impl SettingsHost for RemoteTestHost {
    fn settings_ui(&self) -> &SettingsUi {
        self.inner.settings_ui()
    }
    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        self.inner.settings_ui_mut()
    }
    fn settings_look(&self) -> Look {
        self.inner.settings_look()
    }
    fn settings_capabilities(&self) -> SettingsCapabilities {
        self.inner.settings_capabilities()
    }
    fn viewport_width(&self) -> f32 {
        900.0
    }
    fn settings_viewport_height(&self) -> f32 {
        2400.0
    }
    fn leave_settings(&mut self, tx: &mut Tx) {
        self.inner.leave_settings(tx);
    }
    fn app_settings(&self) -> Option<&aiden_settings_core::AppSettings> {
        self.inner.app_settings()
    }
    fn save_settings(&mut self, patch: &aiden_json::Value) -> Result<(), String> {
        self.inner.save_settings(patch)
    }
    fn appearance_config(&self) -> Option<&aiden_theme::AppearanceConfig> {
        self.inner.appearance_config()
    }
    fn preview_appearance(&mut self, config: &aiden_theme::AppearanceConfig) {
        self.inner.preview_appearance(config);
    }
    fn save_appearance(&mut self, config: &aiden_theme::AppearanceConfig) -> Result<(), String> {
        self.inner.save_appearance(config)
    }
    fn system_dark(&self) -> bool {
        self.inner.system_dark()
    }
    fn request_theme_source(&mut self, mode: aiden_theme::AppearanceMode) {
        self.inner.request_theme_source(mode);
    }
    fn effective_binding(&self, id: aiden_keymap::CommandId) -> Option<String> {
        self.inner.effective_binding(id)
    }
    fn binding_overridden(&self, id: aiden_keymap::CommandId) -> bool {
        self.inner.binding_overridden(id)
    }
    fn sidebar_view(&self) -> aiden_feature_settings::SidebarView {
        self.inner.sidebar_view()
    }
    fn set_sidebar_view(&mut self, view: aiden_feature_settings::SidebarView) {
        self.inner.set_sidebar_view(view);
    }
    fn usable_model(&self) -> Option<bool> {
        self.inner.usable_model()
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        self.inner.open_external(url)
    }
    fn app_info(&self) -> aiden_feature_settings::AppInfoState {
        self.inner.app_info()
    }
    fn update_snapshot(&self) -> aiden_updater::AppUpdateSnapshot {
        self.inner.update_snapshot()
    }
    fn update_capabilities(&self) -> aiden_updater::UpdateCapabilities {
        self.inner.update_capabilities()
    }
    fn check_for_updates(&mut self) -> Result<aiden_updater::AppUpdateCheckOutcome, String> {
        self.inner.check_for_updates()
    }
    fn restart_to_update(&mut self) -> Result<aiden_updater::AppUpdateRestartResult, String> {
        self.inner.restart_to_update()
    }
    fn reopen_onboarding(&mut self) -> Result<(), String> {
        self.inner.reopen_onboarding()
    }
    fn usage_data_status(&self) -> Option<aiden_feature_settings::UsageDataStatus> {
        self.inner.usage_data_status()
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.inner.set_usage_data_enabled(enabled)
    }

    fn remote_access_snapshot(&self) -> Option<Result<RemoteSettingsSnapshot, String>> {
        Some(Ok(self.snapshot.clone()))
    }
    fn remote_access_bots_enabled(&self) -> bool {
        self.bots
    }
    fn remote_pairing_requests(&self) -> Vec<RemotePairingRequestPrompt> {
        self.requests.clone()
    }
    fn remote_start(&mut self, work: RemoteWork) -> Result<(), String> {
        let answer = self.answer(&work);
        if self.hold_work {
            self.held_work.push((work, answer));
        } else {
            finish(self, work, answer);
        }
        Ok(())
    }
    fn remote_choose_approved_root(&mut self, _tx: &mut Tx) {
        start(self, RemoteWork::AddRoot("/Volumes/Notes".into()));
    }
    fn remote_copy_to_clipboard(&mut self, text: &str, _tx: &mut Tx) -> Result<(), String> {
        self.clipboard.push(text.to_owned());
        Ok(())
    }
}

/// What the computer does for each thing asked of it.
impl RemoteTestHost {
    fn answer(&mut self, work: &RemoteWork) -> Result<RemoteAnswer, String> {
        let done = |snapshot: Result<RemoteSettingsSnapshot, String>| snapshot.map(|_| RemoteAnswer::Done);
        match work {
            RemoteWork::SetEnabled(enabled) => done(self.remote_set_enabled(*enabled)),
            RemoteWork::SetDisplayName(name) => done(self.remote_set_display_name(name)),
            RemoteWork::ReconcileTailscale => done(self.remote_reconcile_tailscale()),
            RemoteWork::ReviewTakeover => self.remote_review_tailscale_takeover().map(RemoteAnswer::Takeover),
            RemoteWork::TakeOver(token) => done(self.remote_take_over_tailscale(token)),
            RemoteWork::MovePort => done(self.remote_move_to_available_port()),
            RemoteWork::AddRoot(_) => done(self.remote_add_approved_root()),
            RemoteWork::RemoveRoot(id) => done(self.remote_remove_approved_root(id)),
            RemoteWork::RevokeDevice(id) => done(self.remote_revoke_device(id)),
            RemoteWork::Pair { transport, review: Some(review) } => {
                self.remote_setup_pairing(*transport, review).map(RemoteAnswer::Pairing)
            }
            RemoteWork::Pair { transport, review: None } => {
                self.remote_begin_pairing(*transport).map(RemoteAnswer::Pairing)
            }
            RemoteWork::ClosePairing { session, .. } => self.remote_close_pairing(session).map(|_| RemoteAnswer::Done),
            RemoteWork::AnswerRequest { allow, .. } => Ok(RemoteAnswer::Request { approved: *allow, failed: false }),
            _ => Err("Remote Access is unavailable.".to_owned()),
        }
    }

    /// The oldest work held back has its answer.
    fn let_go(&mut self) {
        let (work, answer) = self.held_work.remove(0);
        if let RemoteWork::AnswerRequest { id, .. } = &work {
            self.requests.retain(|request| request.request_id != *id);
        }
        finish(self, work, answer);
    }

    fn remote_begin_pairing(&mut self, transport: RemotePairingTransport) -> Result<RemoteBeginPairingResult, String> {
        self.begin_pairing_calls.push(transport);
        if let Some(ref ov) = self.begin_pairing_override {
            return ov.clone();
        }
        Ok(self.pair(transport))
    }
    fn remote_setup_pairing(
        &mut self,
        transport: RemotePairingTransport,
        review: &RemoteSetupReview,
    ) -> Result<RemoteBeginPairingResult, String> {
        self.setup_pairing_calls.push((transport, review.clone()));
        if let Some(ref ov) = self.setup_pairing_override {
            return ov.clone();
        }
        if self.refuse_drifted_setup && review.enabled != self.snapshot.status.enabled {
            return Err("Phone access changed. Review the setup again before continuing.".to_owned());
        }
        self.snapshot.status.enabled = true;
        self.snapshot.status.running = true;
        Ok(self.pair(transport))
    }
    fn remote_close_pairing(&mut self, session_id: &str) -> Result<bool, String> {
        self.close_pairing_calls.push(session_id.to_owned());
        if self.close_pairing_fails {
            return Err("The service is stopping.".to_owned());
        }
        self.snapshot.pairing = None;
        Ok(true)
    }
    fn remote_set_enabled(&mut self, enabled: bool) -> Result<RemoteSettingsSnapshot, String> {
        self.set_enabled_calls.push(enabled);
        self.snapshot.status.enabled = enabled;
        Ok(self.snapshot.clone())
    }
    fn remote_set_display_name(&mut self, name: &str) -> Result<RemoteSettingsSnapshot, String> {
        self.set_display_name_calls.push(name.to_owned());
        self.snapshot.display_name = name.to_owned();
        Ok(self.snapshot.clone())
    }
    fn remote_revoke_device(&mut self, device_id: &str) -> Result<RemoteSettingsSnapshot, String> {
        self.revoke_device_calls.push(device_id.to_owned());
        for dev in &mut self.snapshot.devices {
            if dev.id == device_id {
                dev.revoked_at = Some(NOW_MS);
            }
        }
        Ok(self.snapshot.clone())
    }
    fn remote_add_approved_root(&mut self) -> Result<RemoteSettingsSnapshot, String> {
        self.add_root_calls += 1;
        self.snapshot.approved_roots.push(RemoteApprovedRootView {
            id: "root-new".to_owned(),
            label: "Notes".to_owned(),
            folder_path: "/Users/sam/Notes".to_owned(),
            created_at: 1,
        });
        Ok(self.snapshot.clone())
    }
    fn remote_remove_approved_root(&mut self, root_id: &str) -> Result<RemoteSettingsSnapshot, String> {
        self.remove_root_calls.push(root_id.to_owned());
        self.snapshot.approved_roots.retain(|r| r.id != root_id);
        Ok(self.snapshot.clone())
    }
    fn remote_move_to_available_port(&mut self) -> Result<RemoteSettingsSnapshot, String> {
        self.move_port_calls += 1;
        self.snapshot.status.lan_port = 48_101;
        self.snapshot.status.error_code = None;
        self.snapshot.status.error = None;
        self.snapshot.status.running = true;
        Ok(self.snapshot.clone())
    }
    fn remote_review_tailscale_takeover(&mut self) -> Result<RemoteTakeoverReview, String> {
        Ok(RemoteTakeoverReview { token: "takeover-token".to_owned(), expires_at: NOW_MS + 60_000 })
    }
    fn remote_take_over_tailscale(&mut self, token: &str) -> Result<RemoteSettingsSnapshot, String> {
        self.takeover_calls.push(token.to_owned());
        if let Some(ref err) = self.takeover_override {
            return Err(err.clone());
        }
        self.snapshot.status.tailscale_route_state = "owned".to_owned();
        self.snapshot.status.tailscale_connected = true;
        Ok(self.snapshot.clone())
    }
    fn remote_reconcile_tailscale(&mut self) -> Result<RemoteSettingsSnapshot, String> {
        self.reconcile_calls += 1;
        self.snapshot.status.tailscale_route_state = "owned".to_owned();
        Ok(self.snapshot.clone())
    }
}

fn mount_remote(host: RemoteTestHost) -> Harness<RemoteTestHost> {
    fn render_view(s: &RemoteTestHost, _cx: &mut Cx<RemoteTestHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(remote_access_page(s, &look))
    }
    Harness::mount(host, render_view, (900.0, 2400.0), false)
}

fn rendered_surface(h: &Harness<RemoteTestHost>) -> String {
    let mut parts = Vec::new();
    for el in h.elements() {
        if let Some(t) = el.text {
            parts.push(t);
        }
        if let Some(k) = el.key {
            parts.push(k);
        }
    }
    parts.push(h.a11y().to_string());
    parts.join("\n")
}

fn open_pairing_dialog(h: &mut Harness<RemoteTestHost>) {
    h.click(view::CONNECT_BUTTON_KEY);
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some(), "pairing dialog should open");
}

/// Whether the disclosure keyed `key` is open.
fn is_open(h: &Harness<RemoteTestHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "expanded")
}

/// Technical details opens by itself when something in it needs attention.
fn open_technical_details(h: &mut Harness<RemoteTestHost>) {
    if !is_open(h, view::CONNECTION_DISCLOSURE_KEY) {
        assert!(h.click(view::CONNECTION_DISCLOSURE_KEY));
        h.settle();
    }
}

/// The disclosure's row as a screen reader names it: title, badge and summary.
fn disclosure_name(h: &Harness<RemoteTestHost>, key: &str) -> String {
    h.by_key(key).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

fn push_snapshot(h: &mut Harness<RemoteTestHost>, change: impl FnOnce(&mut RemoteSettingsSnapshot)) {
    h.update(|s, _tx| {
        change(&mut s.snapshot);
        sync_remote_snapshot(s);
    });
}

/// ts: the security hint says what a phone can reach and that keys stay on this computer
#[test]
fn the_security_hint_says_what_a_phone_can_reach_and_that_keys_stay_on_this_computer() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    // #1132: master switch and security hint live on the top computer FieldSet.
    h.click(view::SECURITY_HINT_KEY);
    assert!(has_text(&h, "capabilities and folders approved on this Mac"));
    assert!(has_text(&h, "Provider keys never leave Aiden."));
}

/// ts: pairing shows the address and setup code, copies the code, and never renders the secret
#[test]
fn pairing_shows_the_address_and_setup_code_copies_the_code_and_never_renders_the_secret() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);
    assert_eq!(h.state().begin_pairing_calls, vec![RemotePairingTransport::Lan]);
    assert!(has_text(&h, "Nearby computer address"));
    assert!(has_text(&h, "192.168.1.20"));
    assert!(has_text(&h, MANUAL_CODE));
    assert!(has_text(&h, "Certificate check 789ABCDE"));
    assert!(has_text(&h, "Expires in"));
    let qr = h.by_key(view::PAIRING_QR_KEY).expect("QR image");
    assert_eq!(qr.name(), Some("One-time Aiden pairing QR code"));

    h.click(view::COPY_CODE_KEY);
    assert_eq!(h.state().clipboard, vec![MANUAL_CODE]);
    h.click(view::COPY_ADDRESS_KEY);
    assert_eq!(h.state().clipboard, vec![MANUAL_CODE, "https://192.168.1.20:48100/api/aiden/v1"]);

    assert!(!rendered_surface(&h).contains(PAIRING_SECRET), "the pairing secret leaked into the DOM");
}

/// ts: a Tailscale-only computer pairs over its private address
#[test]
fn a_tailscale_only_computer_pairs_over_its_private_address() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    let mut h = mount_remote(RemoteTestHost::new(snap));

    open_pairing_dialog(&mut h);
    assert_eq!(h.state().begin_pairing_calls, vec![RemotePairingTransport::Tailscale]);
    assert!(has_text(&h, "Private Tailscale address"));
    assert!(has_text(&h, "studio.tailnet.ts.net"));
    assert!(!rendered_surface(&h).contains(PAIRING_SECRET));
}

/// ts: a consumed code hides the setup code, then a connected device closes pairing and is announced
#[test]
fn a_consumed_code_hides_the_setup_code_then_a_connected_device_closes_pairing_and_is_announced() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);

    push_snapshot(&mut h, |s| {
        s.pairing = Some(RemotePairingStatusView {
            session_id: "pairing-1".to_owned(),
            state: RemotePairingStatusState::Finishing,
            device_id: Some("device-1".to_owned()),
        });
        let mut d = default_device();
        d.last_seen_at = 0;
        s.devices = vec![d];
    });
    assert!(has_text(&h, "Code unavailable"));
    assert!(!has_text(&h, MANUAL_CODE));
    assert!(h.by_key(view::COPY_CODE_KEY).is_none());
    assert!(has_text(&h, "Finishing connection"));
    assert!(!h.all_by_role("status").is_empty(), "progress is announced to assistive tech");

    push_snapshot(&mut h, |s| {
        s.devices = vec![default_device()];
    });
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
    assert_eq!(h.state().close_pairing_calls, vec!["pairing-1"]);
    assert!(h.state().toasts.iter().any(|t| t == "Sam's iPhone connected."));
    assert!(h.by_key("remote-device-device-1").is_some());
    assert!(!rendered_surface(&h).contains(PAIRING_SECRET));
}

/// rust-only: main's remote-access-settings.tsx:452-461 (the row that connected takes focus and is highlighted for 3 s)
#[test]
fn a_device_that_connects_takes_focus_and_stays_highlighted_for_three_seconds() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);
    let tick = |h: &mut Harness<RemoteTestHost>, now: u64| {
        let mut due = None;
        h.update(|s, tx| due = tick_live_poll(s, true, now, tx).1);
        due
    };
    h.update(|s, _| {
        s.snapshot.pairing = Some(RemotePairingStatusView {
            session_id: "pairing-1".to_owned(),
            state: RemotePairingStatusState::Finishing,
            device_id: Some("device-1".to_owned()),
        });
        s.snapshot.devices = vec![default_device()];
    });
    let due = tick(&mut h, 10_000);
    assert!(due.is_some_and(|due| due <= 13_000));
    assert_eq!(h.focused().as_deref(), Some("remote-device-device-1"));
    let highlighted = |h: &Harness<RemoteTestHost>| h.state().settings_ui().remote.highlighted_device_id.clone();
    tick(&mut h, 12_900);
    assert_eq!(highlighted(&h).as_deref(), Some("device-1"));
    tick(&mut h, 13_000);
    assert_eq!(highlighted(&h), None);
}

/// ts: a failed pairing offers a fresh code on the same transport
#[test]
fn a_failed_pairing_offers_a_fresh_code_on_the_same_transport() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);

    push_snapshot(&mut h, |s| {
        s.pairing = Some(RemotePairingStatusView {
            session_id: "pairing-1".to_owned(),
            state: RemotePairingStatusState::Failed,
            device_id: None,
        });
    });
    assert!(has_text(&h, "Pairing failed"));
    h.click(&format!("{}-confirm", view::PAIRING_DIALOG_KEY));
    assert_eq!(h.state().begin_pairing_calls, vec![RemotePairingTransport::Lan, RemotePairingTransport::Lan]);
    assert!(has_text(&h, MANUAL_CODE));
}

/// ts: a pairing window replaced elsewhere closes with an explanation
#[test]
fn a_pairing_window_replaced_elsewhere_closes_with_an_explanation() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);

    push_snapshot(&mut h, |s| {
        s.pairing = Some(RemotePairingStatusView {
            session_id: "pairing-other".to_owned(),
            state: RemotePairingStatusState::AwaitingScan,
            device_id: None,
        });
    });
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
    assert!(h.state().toasts.iter().any(|t| t == "This pairing code was replaced by a newer pairing window."));
}

/// rust-only: a pairing window that can't be closed stays open and says so
#[test]
fn a_pairing_window_that_cant_be_closed_stays_open_and_says_so() {
    let mut host = RemoteTestHost::new(default_snapshot());
    host.close_pairing_fails = true;
    let mut h = mount_remote(host);
    open_pairing_dialog(&mut h);
    assert!(h.by_role("group", "Manual pairing setup code").is_some());
    let cancel = format!("{}-cancel", view::PAIRING_DIALOG_KEY);
    h.click(&cancel);
    assert_eq!(h.state().toasts, ["Aiden couldn't close this pairing window."]);
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
    h.update(|s, _| s.close_pairing_fails = false);
    h.click(&cancel);
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
}

/// ts: unmounting Settings closes an open pairing window
#[test]
fn unmounting_settings_closes_an_open_pairing_window() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    open_pairing_dialog(&mut h);
    h.update(|s, _tx| close_open_pairing(s));
    assert_eq!(h.state().close_pairing_calls, vec!["pairing-1"]);
}

/// ts: an unreachable TLS endpoint is reported without opening a pairing window
#[test]
fn an_unreachable_tls_endpoint_is_reported_without_opening_a_pairing_window() {
    let mut host = RemoteTestHost::new(default_snapshot());
    host.begin_pairing_override = Some(Ok(RemoteBeginPairingResult::TlsEndpointFailure {
        code: "unreachable".to_owned(),
        message: "Your phone couldn't reach this computer.".to_owned(),
    }));
    let mut h = mount_remote(host);
    h.click(view::CONNECT_BUTTON_KEY);
    assert!(h.state().toasts.iter().any(|t| t == "Your phone couldn't reach this computer."));
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
}

/// ts: a Tailscale permission failure shows the operator remediation without IPC noise
#[test]
fn a_tailscale_permission_failure_shows_the_operator_remediation_without_ipc_noise() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    let mut host = RemoteTestHost::new(snap);
    host.begin_pairing_override =
        Some(Err("Error invoking remote method 'remote:beginPairing': Error: tailscale_permission_denied".to_owned()));
    let mut h = mount_remote(host);

    h.click(view::CONNECT_BUTTON_KEY);
    assert!(has_text(&h, "sudo tailscale set --operator=$USER"));
    assert!(!has_text(&h, "Error invoking"));
    assert!(!has_text(&h, "tailscale_permission_denied"));
}

/// ts: guided setup confirms the change and sends the snapshot it was reviewed against
#[test]
fn guided_setup_confirms_the_change_and_sends_the_snapshot_it_was_reviewed_against() {
    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    let mut host = RemoteTestHost::new(snap);
    host.bots = true;
    let mut h = mount_remote(host);

    assert!(has_text(&h, "Bots and workspaces from your phone or tablet while Aiden runs on this Mac."));
    h.click("remote-setup-transport-lan");
    h.click(view::CONNECT_BUTTON_KEY);

    assert!(h.by_key(view::SETUP_REVIEW_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Connect your phone to this Mac?"));
    assert!(has_text(&h, "Your AI keys stay on this Mac"));
    assert!(has_text(&h, "phone access stays on until you turn it off"));
    assert!(has_text(&h, "and Bot access stay unchanged"));
    assert!(h.state().setup_pairing_calls.is_empty(), "nothing changes before confirmation");

    h.click(&format!("{}-confirm", view::SETUP_REVIEW_DIALOG_KEY));
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
    assert_eq!(
        h.state().setup_pairing_calls,
        vec![(
            RemotePairingTransport::Lan,
            RemoteSetupReview {
                transport: RemotePairingTransport::Lan,
                instance_id: INSTANCE_ID.to_owned(),
                enabled: false,
                connection_mode: RemoteConnectionMode::Lan,
            }
        )]
    );
}

/// ts: guided setup on a non-Mac host without Bots advertises only workspaces
#[test]
fn guided_setup_on_a_non_mac_host_without_bots_advertises_only_workspaces() {
    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    let mut host = RemoteTestHost::new(snap);
    host.platform = Platform::Linux;
    host.bots = false;
    let mut h = mount_remote(host);

    assert!(has_text(&h, "Use your workspaces from your phone or tablet while Aiden runs on this computer."));
    h.click(view::CONNECT_BUTTON_KEY);
    assert!(has_text(&h, "Connect your phone to this computer?"));
    assert!(!has_text(&h, "Bot access"));
}

/// ts: a setup failure stays visible inside the review dialog
#[test]
fn a_setup_failure_stays_visible_inside_the_review_dialog() {
    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    let mut host = RemoteTestHost::new(snap);
    host.setup_pairing_override =
        Some(Err("Error invoking remote method 'remote:setupPairing': Error: tailscale_not_connected".to_owned()));
    let mut h = mount_remote(host);

    h.click(view::CONNECT_BUTTON_KEY);
    assert!(h.by_key(view::SETUP_REVIEW_DIALOG_KEY).is_some());
    h.click(&format!("{}-confirm", view::SETUP_REVIEW_DIALOG_KEY));
    assert!(h.by_key(view::SETUP_REVIEW_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Open Tailscale and sign in before connecting Aiden."));
}

/// ts: a local-only service with Tailscale signed out explains what is ready and how to fix the route
#[test]
fn a_local_only_service_with_tailscale_signed_out_explains_what_is_ready_and_how_to_fix_the_route() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_route_state = "unavailable".to_owned();
    snap.status.tailscale_error_code = Some("not_connected".to_owned());
    let mut h = mount_remote(RemoteTestHost::new(snap));

    assert!(has_text(&h, "Local Network + Tailscale · Local ready · Sign in required"));
    open_technical_details(&mut h);
    assert!(has_text(&h, "Local service ready"));
    assert!(has_text(&h, "Open Tailscale and sign in before connecting Aiden’s mobile route."));
    assert!(has_text(&h, "never enables Funnel, and never resets unrelated routes"));
}

/// ts: an HTTPS-less Tailscale name and a missing install each name their fix
#[test]
fn an_https_less_tailscale_name_and_a_missing_install_each_name_their_fix() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "unavailable".to_owned();
    snap.status.tailscale_error_code = Some("https_unavailable".to_owned());
    let mut h = mount_remote(RemoteTestHost::new(snap));
    open_technical_details(&mut h);
    assert!(has_text(&h, "Enable HTTPS for this Tailscale device name, then try again."));

    let mut snap2 = default_snapshot();
    snap2.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap2.status.tailscale_route_state = "unavailable".to_owned();
    snap2.status.tailscale_installed = false;
    snap2.status.tailscale_error_code = Some("not_installed".to_owned());
    let mut h2 = mount_remote(RemoteTestHost::new(snap2));
    open_technical_details(&mut h2);
    assert!(has_text(&h2, "Install Tailscale to use this connection method."));
    assert!(has_text(&h2, "Tailscale not found"));
}

/// ts: a stale Aiden route is taken over only after an explicit, bounded review
#[test]
fn a_stale_aiden_route_is_taken_over_only_after_an_explicit_bounded_review() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "other_aiden_stale".to_owned();
    let mut h = mount_remote(RemoteTestHost::new(snap));

    open_technical_details(&mut h);
    h.click(view::TAILSCALE_ACTION_KEY);
    assert!(h.by_key(view::TAKEOVER_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Take over Aiden’s mobile route?"));
    assert!(has_text(&h, "Replaces only /api/aiden/v1"));
    assert!(has_text(&h, "other Serve handlers, Funnel, and LAN stay intact"));
    assert!(h.state().takeover_calls.is_empty());

    h.click(&format!("{}-confirm", view::TAKEOVER_DIALOG_KEY));
    assert!(h.state().toasts.iter().any(|t| t == "This Aiden profile now owns the mobile route."));
    assert_eq!(h.state().takeover_calls, vec!["takeover-token"]);
    assert!(h.by_key(view::TAKEOVER_DIALOG_KEY).is_none());
    assert!(has_text(&h, "Disconnect"));
}

/// ts: a takeover that lost the race explains it in plain words
#[test]
fn a_takeover_that_lost_the_race_explains_it_in_plain_words() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "other_aiden_stale".to_owned();
    let mut host = RemoteTestHost::new(snap);
    host.takeover_override =
        Some("Error invoking remote method 'remote:tailscaleTakeOver': Error: tailscale_route_live".to_owned());
    let mut h = mount_remote(host);

    open_technical_details(&mut h);
    h.click(view::TAILSCALE_ACTION_KEY);
    h.click(&format!("{}-confirm", view::TAKEOVER_DIALOG_KEY));
    assert!(
        h.state().toasts.iter().any(|t| t == "Another Aiden profile is active on this route. Nothing was changed.")
    );
}

/// ts: a live route owned by another profile is disclosed with no takeover action
#[test]
fn a_live_route_owned_by_another_profile_is_disclosed_with_no_takeover_action() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "other_aiden_live".to_owned();
    let mut h = mount_remote(RemoteTestHost::new(snap));

    open_technical_details(&mut h);
    assert!(has_text(&h, "Another running Aiden profile owns this Mac’s mobile route"));
    assert!(h.by_key(view::TAILSCALE_ACTION_KEY).is_none());
}

/// ts: an uncertain Tailscale update requires an explicit verification
#[test]
fn an_uncertain_tailscale_update_requires_an_explicit_verification() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "reconciliation_required".to_owned();
    let mut h = mount_remote(RemoteTestHost::new(snap));

    open_technical_details(&mut h);
    assert!(has_text(&h, "Verification needed"));
    h.click(view::TAILSCALE_ACTION_KEY);
    h.settle();
    assert_eq!(h.state().reconcile_calls, 1);
    assert!(h.by_role("button", "Verify update").is_none());
}

/// ts: a saved endpoint collision is never moved silently
#[test]
fn a_saved_endpoint_collision_is_never_moved_silently() {
    let mut snap = default_snapshot();
    snap.status.running = false;
    snap.status.error_code = Some("remote_port_in_use".to_owned());
    snap.status.error = Some("Remote Access couldn't start because its saved port is in use.".to_owned());
    let mut h = mount_remote(RemoteTestHost::new(snap));

    open_technical_details(&mut h);
    assert!(has_text(&h, "Another local Aiden profile is using this saved endpoint"));
    assert!(has_text(&h, "Aiden will never move a saved mobile connection silently"));
    h.click(view::USE_ANOTHER_PORT_KEY);
    assert!(h.by_key(view::MOVE_PORT_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Move this Remote Access endpoint?"));
    assert!(has_text(&h, "Previously paired devices may need to discover this Mac again"));
    assert_eq!(h.state().move_port_calls, 0);

    h.click(&format!("{}-confirm", view::MOVE_PORT_DIALOG_KEY));
    assert_eq!(h.state().move_port_calls, 1);
    assert!(h.by_key(view::MOVE_PORT_DIALOG_KEY).is_none());
    assert!(has_text(&h, "Private API port 48101"));
}

/// ts: the enable switch and computer name write through to main
#[test]
fn the_enable_switch_and_computer_name_write_through_to_main() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    // #1132: Enable switch lives on the top FieldSet; Computer display name lives inside Computer identity.
    h.click(view::ENABLE_SWITCH_KEY);
    assert_eq!(h.state().set_enabled_calls, vec![false]);

    h.click(view::COMPUTER_DISCLOSURE_KEY);
    h.settle();
    assert!(has_text(&h, "Identity remains 4a1b2c."));
    assert!(states(&h, view::DISPLAY_NAME_SAVE_KEY).iter().any(|s| s == "disabled"));

    let name = h.by_role("textbox", "Computer display name").expect("Computer display name textbox");
    assert_eq!(name.key(), view::DISPLAY_NAME_INPUT_KEY);
    // `maxLength={80}`: a longer name stops at 80 characters.
    h.focus(view::DISPLAY_NAME_INPUT_KEY);
    h.press("cmd+a");
    h.paste(&"x".repeat(90));
    assert_eq!(h.state().settings_ui().remote.display_name_draft.text.chars().count(), 80);
    h.press("cmd+a");
    h.type_text("Desk Mac");
    assert_eq!(h.state().settings_ui().remote.display_name_draft.text, "Desk Mac");
    assert!(!states(&h, view::DISPLAY_NAME_SAVE_KEY).iter().any(|s| s == "disabled"));
    assert!(h.click(view::DISPLAY_NAME_SAVE_KEY));
    assert_eq!(h.state().set_display_name_calls, vec!["Desk Mac"]);
}

/// The name is a form (`onSubmit`): Return saves a changed name, and nothing while Save is disabled.
#[test]
fn return_in_the_computer_name_saves_it_as_save_does() {
    let mut h = mount_remote(RemoteTestHost::new(default_snapshot()));
    h.click(view::COMPUTER_DISCLOSURE_KEY);
    h.settle();
    h.focus(view::DISPLAY_NAME_INPUT_KEY);
    h.press("Enter");
    assert!(h.state().set_display_name_calls.is_empty(), "the name has not changed");
    h.press("cmd+a");
    h.type_text("Desk Mac");
    h.press("Enter");
    assert_eq!(h.state().set_display_name_calls, vec!["Desk Mac"]);
}

/// ts: removing a device asks first and moves it to previous connections
#[test]
fn removing_a_device_asks_first_and_moves_it_to_previous_connections() {
    let mut old = default_device();
    old.id = "device-old".to_owned();
    old.name = "Old iPad".to_owned();
    old.device_type = "ipad".to_owned();
    old.revoked_at = Some(NOW_MS - 1_000);
    let mut snap = default_snapshot();
    snap.devices = vec![default_device(), old];
    let mut h = mount_remote(RemoteTestHost::new(snap));

    assert!(h.by_key("remote-device-device-1").is_some());
    assert!(has_text(&h, "Active"));
    assert!(has_text(&h, "Previous connections"));
    // #1132: once paired, Phone setup hides and Mobile devices offers one header "Add device" button.
    let add_buttons: Vec<_> = h.all_by_role("button").into_iter().filter(|n| n.name() == Some("Add device")).collect();
    assert_eq!(add_buttons.len(), 1);
    assert!(h.by_key(view::CONNECT_BUTTON_KEY).is_none());
    assert!(!has_text(&h, "Connect a device"));

    h.click("remote-revoke-device-1");
    assert!(h.by_key(view::REVOKE_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Remove this device’s access?"));
    assert!(has_text(&h, "“Sam's iPhone” will immediately lose Remote Access"));
    h.click(&format!("{}-confirm", view::REVOKE_DIALOG_KEY));
    assert_eq!(h.state().revoke_device_calls, vec!["device-1"]);
    assert!(h.by_key("remote-revoke-device-1").is_none());
}

/// ts: approved folders are added and removed through main without touching workspaces
#[test]
fn approved_folders_are_added_and_removed_through_main_without_touching_workspaces() {
    let mut snap = default_snapshot();
    snap.approved_roots = vec![RemoteApprovedRootView {
        id: "root-1".to_owned(),
        label: "Projects".to_owned(),
        folder_path: "/Users/sam/Projects".to_owned(),
        created_at: 1,
    }];
    let mut h = mount_remote(RemoteTestHost::new(snap));

    h.click(view::WORKSPACE_DISCLOSURE_KEY);
    assert!(has_text(&h, "Paired devices can explore only these roots"));
    h.click(view::ADD_FOLDER_KEY);
    assert!(has_text(&h, "Notes"));
    assert_eq!(h.state().add_root_calls, 1);

    h.click("remote-remove-root-root-1");
    assert!(h.by_key(view::REMOVE_ROOT_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Remove this approved folder?"));
    assert!(has_text(&h, "Existing workspaces stay"));
    h.click(&format!("{}-confirm", view::REMOVE_ROOT_DIALOG_KEY));
    assert_eq!(h.state().remove_root_calls, vec!["root-1"]);
    assert!(!has_text(&h, "/Users/sam/Projects"));
}

/// ts: Tailscale pairing requires the local service to be running, even when Serve still owns the route
#[test]
fn tailscale_pairing_requires_the_local_service_to_be_running_even_when_serve_still_owns_the_route() {
    let mut snap = default_snapshot();
    snap.status.enabled = true;
    snap.status.running = false;
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    snap.devices = vec![default_device()];
    let mut h = mount_remote(RemoteTestHost::new(snap));

    let add_buttons: Vec<_> = h.all_by_role("button").into_iter().filter(|n| n.name() == Some("Add device")).collect();
    assert_eq!(add_buttons.len(), 1);
    assert!(!has_text(&h, "Phone setup"));
    assert!(!states(&h, view::ADD_DEVICE_BUTTON_KEY).iter().any(|s| s == "disabled"));

    // The local service is stopped, so Add device reviews the setup instead of asking for a code.
    h.click(view::ADD_DEVICE_BUTTON_KEY);
    assert!(h.by_key(view::SETUP_REVIEW_DIALOG_KEY).is_some());
    assert!(has_text(&h, "Connect your phone to this Mac?"));
    assert!(h.state().begin_pairing_calls.is_empty());
    h.click(&format!("{}-tailscale", setup_review::REVIEW_TRANSPORT_RADIO_KEY));

    h.click(&format!("{}-confirm", view::SETUP_REVIEW_DIALOG_KEY));
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
    assert!(h.state().begin_pairing_calls.is_empty());
    assert_eq!(
        h.state().setup_pairing_calls,
        vec![(
            RemotePairingTransport::Tailscale,
            RemoteSetupReview {
                transport: RemotePairingTransport::Tailscale,
                instance_id: INSTANCE_ID.to_owned(),
                enabled: true,
                connection_mode: RemoteConnectionMode::Both,
            }
        )]
    );
}

/// ts: guided setup refreshes a drifted review instead of retrying the same snapshot
#[test]
fn guided_setup_refreshes_a_drifted_review_instead_of_retrying_the_same_snapshot() {
    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    let mut host = RemoteTestHost::new(snap);
    host.refuse_drifted_setup = true;
    let mut h = mount_remote(host);
    h.click(view::CONNECT_BUTTON_KEY);
    assert!(has_text(&h, "Connect your phone to this Mac?"));
    push_snapshot(&mut h, |s| s.status.enabled = true);

    let confirm = format!("{}-confirm", view::SETUP_REVIEW_DIALOG_KEY);
    h.click(&confirm);
    let alert = h.all_by_role("alert");
    assert!(!alert.is_empty());
    assert!(has_text(&h, "Phone access changed. Review the setup again before continuing."));
    h.click(&confirm);
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
    let review = |enabled| RemoteSetupReview {
        transport: RemotePairingTransport::Lan,
        instance_id: INSTANCE_ID.to_owned(),
        enabled,
        connection_mode: RemoteConnectionMode::Lan,
    };
    assert_eq!(
        h.state().setup_pairing_calls,
        [(RemotePairingTransport::Lan, review(false)), (RemotePairingTransport::Lan, review(true))]
    );
}

/// ts: Add device in both mode with a stopped service defaults to Local Network
#[test]
fn add_device_in_both_mode_with_a_stopped_service_defaults_to_local_network() {
    let mut snap = default_snapshot();
    snap.status.running = false;
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    snap.devices = vec![default_device()];
    let mut h = mount_remote(RemoteTestHost::new(snap));
    h.click(view::ADD_DEVICE_BUTTON_KEY);
    assert!(h.by_key(view::SETUP_REVIEW_DIALOG_KEY).is_some());
    assert_eq!(
        crate::checked_in(&h, setup_review::REVIEW_TRANSPORT_RADIO_KEY).as_deref(),
        Some("Local Network On the same Wi-Fi · No Tailscale needed.")
    );
    assert!(h.state().begin_pairing_calls.is_empty());

    h.click(&format!("{}-confirm", view::SETUP_REVIEW_DIALOG_KEY));
    assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
    assert!(h.state().begin_pairing_calls.is_empty());
    assert_eq!(
        h.state().setup_pairing_calls,
        [(
            RemotePairingTransport::Lan,
            RemoteSetupReview {
                transport: RemotePairingTransport::Lan,
                instance_id: INSTANCE_ID.to_owned(),
                enabled: true,
                connection_mode: RemoteConnectionMode::Both,
            }
        )]
    );
}

/// ts: the master switch, connection method, and service error are visible without opening a disclosure
#[test]
fn the_master_switch_connection_method_and_service_error_are_visible_without_opening_a_disclosure() {
    let mut snap = default_snapshot();
    snap.status.running = false;
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.error = Some("Remote Access could not bind to its port.".to_owned());
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(h.by_role("switch", "Enable Aiden Remote Access").is_some());
    assert!(h.by_role("combobox", "Remote Access connection mode").is_some());
    let shown = crate::texts(&h).into_iter().filter(|t| t == "Remote Access could not bind to its port.").count();
    assert_eq!(shown, 1, "the error is said once, outside the folds");
    assert!(!is_open(&h, view::COMPUTER_DISCLOSURE_KEY));
    assert!(disclosure_name(&h, view::COMPUTER_DISCLOSURE_KEY).contains("Studio Mac"));
}

/// ts: Phone setup uses standardized transport labels before first pairing and disappears once a device is saved
#[test]
fn phone_setup_uses_standardized_transport_labels_before_first_pairing_and_disappears_once_a_device_is_saved() {
    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(has_text(&h, "Phone setup"));
    assert_eq!(
        crate::radios_in(&h, view::TRANSPORT_RADIO_KEY),
        [
            "Tailscale Away from home · Uses Tailscale on your Mac and phone.",
            "Local Network On the same Wi-Fi · No Tailscale needed."
        ]
    );
    assert!(h.by_role("button", "Connect a device").is_some());
    assert!(h.by_key(view::ADD_DEVICE_BUTTON_KEY).is_none());

    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    snap.devices = vec![default_device()];
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(has_text(&h, "Sam's iPhone"));
    assert!(!has_text(&h, "Phone setup"));
    assert!(h.by_role("button", "Add device").is_some());
}

/// ts: Phone setup stays available for revoked-only and pending-only snapshots
#[test]
fn phone_setup_stays_available_for_revoked_only_and_pending_only_snapshots() {
    let mut revoked = default_device();
    revoked.revoked_at = Some(NOW_MS - 1_000);
    let mut pending = default_device();
    pending.last_seen_at = 0;
    for (device, says) in [(revoked, "No devices are paired with this Mac."), (pending, "Finishing connection")] {
        let mut snap = default_snapshot();
        snap.devices = vec![device];
        let h = mount_remote(RemoteTestHost::new(snap));
        assert!(has_text(&h, "Phone setup"), "{says}");
        assert!(h.by_role("button", "Connect a device").is_some(), "{says}");
        assert!(h.by_key(view::ADD_DEVICE_BUTTON_KEY).is_none(), "{says}");
        assert!(has_text(&h, says));
    }
}

/// ts: Technical details stays collapsed when healthy and auto-opens with a badge on port or Tailscale issues
#[test]
fn technical_details_stays_collapsed_when_healthy_and_auto_opens_with_a_badge_on_port_or_tailscale_issues() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_connected = true;
    snap.status.tailscale_route_state = "owned".to_owned();
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(!is_open(&h, view::CONNECTION_DISCLOSURE_KEY));

    let mut snap = default_snapshot();
    snap.status.running = false;
    snap.status.error_code = Some("remote_port_in_use".to_owned());
    snap.status.error = Some("Remote Access couldn't start because its saved port is in use.".to_owned());
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(is_open(&h, view::CONNECTION_DISCLOSURE_KEY));
    assert!(disclosure_name(&h, view::CONNECTION_DISCLOSURE_KEY).contains("Port in use"));

    for route in [
        "other_aiden_stale",
        "reconciliation_required",
        "funnel_conflict",
        "unrelated_conflict",
        "other_aiden_live",
        "unavailable",
    ] {
        let mut snap = default_snapshot();
        snap.status.connection_mode = RemoteConnectionMode::Tailscale;
        snap.status.tailscale_route_state = route.to_owned();
        let h = mount_remote(RemoteTestHost::new(snap));
        assert!(is_open(&h, view::CONNECTION_DISCLOSURE_KEY), "{route}");
        assert!(disclosure_name(&h, view::CONNECTION_DISCLOSURE_KEY).contains("Needs attention"), "{route}");
    }
}

/// ts: Technical details avoids false attention for both-without-Tailscale and an off switch, and closes once an issue clears
#[test]
fn technical_details_avoids_false_attention_and_closes_once_an_issue_clears() {
    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Both;
    snap.status.tailscale_installed = false;
    snap.status.tailscale_route_state = "unavailable".to_owned();
    snap.status.tailscale_error_code = Some("not_installed".to_owned());
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(!is_open(&h, view::CONNECTION_DISCLOSURE_KEY));
    let name = disclosure_name(&h, view::CONNECTION_DISCLOSURE_KEY);
    assert!(!name.contains("Needs attention"));
    assert!(name.contains("Local Network + Tailscale · Local ready · Tailscale not found"), "{name}");
    assert!(has_text(&h, "Ready for a device"));

    let mut snap = default_snapshot();
    snap.status.enabled = false;
    snap.status.running = false;
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "other_aiden_stale".to_owned();
    let h = mount_remote(RemoteTestHost::new(snap));
    assert!(!is_open(&h, view::CONNECTION_DISCLOSURE_KEY));
    assert!(!disclosure_name(&h, view::CONNECTION_DISCLOSURE_KEY).contains("Needs attention"));

    let mut snap = default_snapshot();
    snap.status.connection_mode = RemoteConnectionMode::Tailscale;
    snap.status.tailscale_route_state = "funnel_conflict".to_owned();
    let mut h = mount_remote(RemoteTestHost::new(snap));
    assert!(is_open(&h, view::CONNECTION_DISCLOSURE_KEY));
    push_snapshot(&mut h, |s| {
        s.status.tailscale_route_state = "owned".to_owned();
        s.status.tailscale_connected = true;
    });
    h.settle();
    assert!(!is_open(&h, view::CONNECTION_DISCLOSURE_KEY));
}

/// What the page does while the computer has not answered yet (`busy`).
mod while_it_waits {
    use super::*;

    fn held(snapshot: RemoteSettingsSnapshot) -> Harness<RemoteTestHost> {
        let mut host = RemoteTestHost::new(snapshot);
        host.hold_work = true;
        mount_remote(host)
    }

    fn is_disabled(h: &Harness<RemoteTestHost>, key: &str) -> bool {
        states(h, key).iter().any(|s| s == "disabled")
    }

    #[test]
    fn one_thing_is_under_way_at_a_time_and_every_control_waits_for_it() {
        let mut h = held(default_snapshot());
        h.click(view::ENABLE_SWITCH_KEY);
        assert_eq!(h.state().set_enabled_calls, [false]);
        for key in [view::ENABLE_SWITCH_KEY, view::CONNECT_BUTTON_KEY, view::CONNECTION_MODE_SELECT_KEY] {
            assert!(is_disabled(&h, key), "{key}");
        }
        h.click(view::ENABLE_SWITCH_KEY);
        h.click(view::CONNECT_BUTTON_KEY);
        assert_eq!((h.state().set_enabled_calls.len(), h.state().held_work.len()), (1, 1), "nothing else starts");

        h.update(|s, _| s.let_go());
        assert!(!is_disabled(&h, view::ENABLE_SWITCH_KEY));
        h.click(view::ENABLE_SWITCH_KEY);
        assert_eq!(h.state().set_enabled_calls, [false, true], "the next press turns it on again");
    }

    /// rust-only: the picker is the system's and can be answered after something else began.
    #[test]
    fn a_folder_chosen_while_the_page_was_busy_is_approved_next() {
        let mut h = held(default_snapshot());
        h.click(view::ENABLE_SWITCH_KEY);
        h.update(|s, tx| s.remote_choose_approved_root(tx));
        assert_eq!(h.state().add_root_calls, 0, "one thing at a time");
        h.update(|s, _| s.let_go());
        assert_eq!(h.state().add_root_calls, 1);
        h.update(|s, _| s.let_go());
        assert_eq!(h.state().add_root_calls, 1, "once");
        assert!(!is_disabled(&h, view::ENABLE_SWITCH_KEY));
    }

    #[test]
    fn a_code_that_comes_after_its_page_was_left_stops_working_and_is_shown_to_nobody() {
        let mut h = held(default_snapshot());
        h.click(view::CONNECT_BUTTON_KEY);
        assert!(has_text(&h, "Preparing connection…"));
        h.update(|s, _| close_open_pairing(s));
        assert!(h.state().close_pairing_calls.is_empty(), "there is no code yet");
        h.update(|s, _| s.let_go());
        assert_eq!(h.state().close_pairing_calls, ["pairing-1"]);
        assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
        h.update(|s, _| s.let_go());
        assert!(h.state().toasts.is_empty(), "{:?}", h.state().toasts);
    }

    #[test]
    fn the_code_window_stays_until_the_connected_phones_code_stopped_working() {
        let mut h = held(default_snapshot());
        h.click(view::CONNECT_BUTTON_KEY);
        h.update(|s, _| s.let_go());
        assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some());
        h.update(|s, _| {
            s.snapshot.devices.push(default_device());
            let status = s.snapshot.pairing.as_mut().expect("the code");
            (status.state, status.device_id) = (RemotePairingStatusState::Finishing, Some("device-1".to_owned()));
            sync_remote_snapshot(s);
            // Another look meanwhile asks nothing twice.
            sync_remote_snapshot(s);
        });
        assert_eq!(h.state().close_pairing_calls, ["pairing-1"]);
        assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_some(), "still closing");
        assert!(h.state().toasts.is_empty());
        h.update(|s, _| s.let_go());
        assert!(h.by_key(view::PAIRING_DIALOG_KEY).is_none());
        assert_eq!(h.state().toasts, ["Sam's iPhone connected."]);
    }

    /// `PairingRequestSheet`: `respond` keeps the request until its answer has settled.
    #[test]
    fn a_connection_request_is_answered_once_and_says_when_it_is_connected() {
        let asks = |id: &str| RemotePairingRequestPrompt {
            request_id: id.to_owned(),
            device_name: "Studio".to_owned(),
            device_type: "mac".to_owned(),
            transport: "lan".to_owned(),
            match_code: "123456".to_owned(),
            expires_at: "2099-10-03T12:05:00.000Z".to_owned(),
            approving: false,
        };
        let mut host = RemoteTestHost::new(default_snapshot());
        (host.hold_work, host.requests) = (true, vec![asks("one"), asks("two")]);
        host.settings_ui_mut().remote.pairing_request_armed = vec!["one".to_owned(), "two".to_owned()];
        host.settings_ui_mut().remote.pairing_request_dialog.open = true;
        let mut h = Harness::mount(
            host,
            |s: &RemoteTestHost, _cx| col().children(pairing_request_overlay(s, &s.settings_look())),
            (900.0, 2400.0),
            false,
        );
        let sheet = |id: &str, button: &str| format!("remote-pairing-request-sheet-{id}-{button}");
        h.click(&sheet("one", "confirm"));
        assert!(h.by_role("button", "Allowing…").is_some());
        assert!(is_disabled(&h, &sheet("one", "confirm")) && is_disabled(&h, &sheet("one", "cancel")));
        h.click(&sheet("one", "cancel"));
        assert_eq!(h.state().held_work.len(), 1, "one answer for a request");

        h.update(|s, _| s.let_go());
        let said: Vec<_> =
            h.state().toasts.iter().map(|toast| toast.split(" this ").next().unwrap_or_default()).collect();
        assert_eq!(said, ["Studio can now control"]);
        h.click(&sheet("two", "cancel"));
        assert!(h.by_role("button", "Allowing…").is_none(), "a denied request is not being allowed");
        assert!(is_disabled(&h, &sheet("two", "cancel")));
        h.update(|s, _| s.let_go());
        assert_eq!(h.state().toasts.len(), 1, "{:?}", h.state().toasts);
    }
}
