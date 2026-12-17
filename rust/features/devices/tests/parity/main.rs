//! Ported TS parity tests for `aiden-feature-devices`.
//!
//! React's tests render one component to static markup. Here every view is mounted in a real window
//! through [`TestHost`], the same trait the desktop implements, and read back from the accessibility
//! tree and the laid-out elements.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests")]

use std::collections::BTreeMap;

use aiden_devices::client::{AxNode, DuoCommand};
use aiden_devices::shared::device_ssh_hosts::{DeviceToolVersion, DeviceToolVersions};
use aiden_devices::shared::devices::{
    DeviceActionInput, DeviceActionKind, DeviceConsent, DeviceHostInfo, DeviceHostKind, DeviceHostState,
    DeviceHostStatus, DeviceKind, DevicePlatform, DeviceServiceState, DeviceSession, DeviceSessionOpenedBy,
    DeviceSettings, DeviceSummary, LOCAL_DEVICE_HOST_ID, ToolVersionSummary,
};
use aiden_feature_devices::{
    DevicesCommand, DevicesHost, DevicesUiState, Viewer3dInput, ViewerStreamStatus, devices_panel, read_device_settings,
};
use aiden_rune_test::{Harness, Node};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx, col};
use serde_json::Value;

mod device_features;
mod device_host_diagnostics;
mod device_mini_player;
mod device_tools_panel;
mod devices_panel;
mod simulator_settings;
mod simulator_ssh_hosts;

pub const CHAT: &str = "chat-1";
const VIEWPORT: (f32, f32) = (1000.0, 2400.0);

/// A host that runs every device action, as the app will once its tools are connected.
pub struct TestHost {
    pub state: Option<DeviceServiceState>,
    pub ui: DevicesUiState,
    pub ax: Vec<AxNode>,
    pub now_ms: i64,
    pub tools_connected: bool,
    pub commands: Vec<DevicesCommand>,
    pub actions: Vec<(u64, DeviceActionInput)>,
    pub reads: Vec<(u64, String, String)>,
    pub duo: Vec<DuoCommand>,
    pub viewer_3d: Vec<Viewer3dInput>,
}

impl Default for TestHost {
    fn default() -> Self {
        let ui = DevicesUiState { active_chat_id: Some(CHAT.to_owned()), ..DevicesUiState::default() };
        Self {
            state: None,
            ui,
            ax: Vec::new(),
            now_ms: 0,
            tools_connected: true,
            commands: Vec::new(),
            actions: Vec::new(),
            reads: Vec::new(),
            duo: Vec::new(),
            viewer_3d: Vec::new(),
        }
    }
}

impl TestHost {
    pub fn with_state(state: DeviceServiceState) -> Self {
        Self { state: Some(state), ..Self::default() }
    }

    /// The viewer of one open device, live and taking input.
    pub fn viewing(device: DeviceSummary) -> Self {
        let mut state = service_state(DeviceHostStatus::Ready);
        state.sessions = vec![session(CHAT, &device.host_id, &device.id)];
        state.devices = vec![device];
        let mut host = Self::with_state(state);
        host.ui.stream_status = ViewerStreamStatus::Live;
        host.ui.input_connected = true;
        host
    }

    pub fn actions(&self) -> Vec<&DeviceActionKind> {
        self.actions.iter().map(|(_, input)| &input.action).collect()
    }
}

impl DevicesHost for TestHost {
    fn device_state(&self) -> Option<&DeviceServiceState> {
        self.state.as_ref()
    }
    fn devices_ui(&self) -> &DevicesUiState {
        &self.ui
    }
    fn devices_ui_mut(&mut self) -> &mut DevicesUiState {
        &mut self.ui
    }
    fn devices_kit(&self) -> (Pal, Type, bool) {
        let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
        (Pal::new(&applied), Type::of(&applied), true)
    }
    fn on_device_command(&mut self, command: DevicesCommand, _tx: &mut Tx) {
        self.commands.push(command);
    }
    fn device_ax_nodes(&self) -> &[AxNode] {
        &self.ax
    }
    fn device_tools_connected(&self) -> bool {
        self.tools_connected
    }
    fn on_device_action(&mut self, revision: u64, input: DeviceActionInput, _tx: &mut Tx) {
        self.actions.push((revision, input));
    }
    fn on_device_settings_read(&mut self, revision: u64, host_id: &str, device_id: &str, _tx: &mut Tx) {
        self.reads.push((revision, host_id.to_owned(), device_id.to_owned()));
    }
    fn on_duo_commands(&mut self, commands: &[DuoCommand], _tx: &mut Tx) {
        self.duo.extend(commands.iter().cloned());
    }
    fn on_viewer_3d_input(&mut self, input: Viewer3dInput, _tx: &mut Tx) {
        self.viewer_3d.push(input);
    }
    fn devices_viewport(&self) -> (f32, f32) {
        VIEWPORT
    }
    fn devices_now_ms(&self) -> i64 {
        self.now_ms
    }
}

/// One node of the accessibility tree.
#[derive(Debug, Clone)]
pub struct Spoken {
    pub role: String,
    pub name: String,
    pub description: String,
    pub key: String,
    pub states: Vec<String>,
    /// Everything read inside it, its own name first.
    pub text: String,
}

impl Spoken {
    pub fn is(&self, state: &str) -> bool {
        self.states.iter().any(|s| s == state)
    }
    pub fn disabled(&self) -> bool {
        self.is("disabled")
    }
    pub fn on(&self) -> bool {
        self.is("checked")
    }
}

/// A mounted view.
pub struct Page {
    pub h: Harness<TestHost>,
}

impl Page {
    pub fn new(host: TestHost, view: fn(&TestHost, &mut Cx<TestHost>) -> El) -> Self {
        let mut h = Harness::mount(host, view, VIEWPORT, false);
        h.settle();
        Self { h }
    }

    /// The Devices panel.
    pub fn panel(host: TestHost) -> Self {
        Self::new(host, |host, _cx| col().w_full().h_full().child(devices_panel(host)))
    }

    /// The panel with its device's settings read, as the app does when it starts showing a device.
    pub fn viewer(host: TestHost, settings: Option<DeviceSettings>) -> Self {
        let mut page = Self::panel(host);
        page.h.update(read_device_settings);
        if let Some(settings) = settings {
            let revision = page.host().reads.last().expect("the settings were read").0;
            page.update(|host| host.ui.controls.finish_read(revision, Ok(settings)));
        }
        page.settle();
        page
    }

    pub fn host(&self) -> &TestHost {
        self.h.state()
    }

    pub fn update(&mut self, change: impl FnOnce(&mut TestHost)) {
        self.h.update(|host, _tx| change(host));
        self.settle();
    }

    pub fn settle(&mut self) {
        self.h.settle();
    }

    pub fn click(&mut self, key: &str) {
        assert!(self.h.click(key), "nothing to click at {key}");
        self.settle();
    }

    pub fn spoken(&self) -> Vec<Spoken> {
        let mut out = Vec::new();
        collect(&self.h.a11y(), &mut out);
        // Keyed elements keep the ARIA role the view gave them; the platform's names differ.
        let roles: BTreeMap<String, &'static str> =
            self.h.elements().into_iter().filter_map(|e| Some((e.key?, e.role))).collect();
        for node in &mut out {
            if let Some(role) = roles.get(&node.key).filter(|role| !matches!(**role, "" | "generic")) {
                node.role = (*role).to_owned();
            }
        }
        out
    }

    /// Everything the page shows or says.
    pub fn text(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        for node in self.spoken() {
            lines.extend([node.name, node.description]);
        }
        lines.retain(|line| !line.is_empty());
        lines.join("\n")
    }

    pub fn shows(&self, copy: &str) -> bool {
        self.text().contains(copy)
    }

    /// A line drawn with exactly this text (`>copy<` in the markup).
    pub fn line(&self, copy: &str) -> Option<Node> {
        self.h.elements().into_iter().find(|e| e.text.as_deref() == Some(copy)).map(|info| Node { info })
    }

    /// The controls, regions and groups named exactly `name`.
    pub fn named(&self, name: &str) -> Vec<Spoken> {
        let labels = ["label", "text", "paragraph"];
        self.spoken().into_iter().filter(|node| node.name == name && !labels.contains(&node.role.as_str())).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        !self.named(name).is_empty()
    }

    pub fn role(&self, role: &str, name: &str) -> Option<Spoken> {
        self.spoken().into_iter().find(|node| node.role == role && node.name == name)
    }

    /// The button named `name`; a missing one fails with what the page has.
    pub fn button(&self, name: &str) -> Spoken {
        self.control("button", name)
    }

    pub fn switch(&self, name: &str) -> Spoken {
        self.control("switch", name)
    }

    pub fn control(&self, role: &str, name: &str) -> Spoken {
        self.role(role, name).unwrap_or_else(|| panic!("no {role} named {name:?} in:\n{}", self.outline()))
    }

    /// The node with this element key.
    pub fn at(&self, key: &str) -> Option<Spoken> {
        self.spoken().into_iter().find(|node| node.key == key)
    }

    /// What the platform calls these surfaces (`aria-roledescription`).
    pub fn role_descriptions(&self) -> Vec<String> {
        let tree = self.h.rt.accessibility_tree();
        tree.nodes.iter().filter_map(|(_, node)| node.role_description().map(str::to_owned)).collect()
    }

    pub fn roles(&self, role: &str) -> Vec<Spoken> {
        self.spoken().into_iter().filter(|node| node.role == role).collect()
    }

    /// Whether a live alert says this.
    pub fn alerts(&self, copy: &str) -> bool {
        self.roles("alert").iter().any(|node| node.text.contains(copy))
    }

    pub fn status(&self, copy: &str) -> bool {
        self.roles("status").iter().any(|node| node.text.contains(copy))
    }

    pub fn outline(&self) -> String {
        let lines: Vec<String> = self
            .spoken()
            .iter()
            .map(|n| format!("{} {:?} key={} {:?} {:?}", n.role, n.name, n.key, n.states, n.description))
            .collect();
        lines.join("\n")
    }

    /// No control or text is drawn with a coloured outline (`border-(red|green|blue|accent)`).
    pub fn assert_no_coloured_borders(&self) {
        let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
        let p = Pal::new(&applied);
        use aiden_ui::pal::Tone;
        let banned = [
            p.accent,
            p.status(Tone::Red).ink,
            p.status(Tone::Red).surface,
            p.status(Tone::Green).ink,
            p.status(Tone::Green).surface,
        ];
        for element in self.h.elements() {
            if let Some(border) = element.border_color {
                assert!(!banned.contains(&border), "{:?} has a coloured border", element.key);
            }
        }
    }
}

fn collect(node: &Value, out: &mut Vec<Spoken>) -> String {
    let read = |key: &str| node.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let states = node.get("states").and_then(Value::as_array).into_iter().flatten();
    let name = if read("name").is_empty() { read("value") } else { read("name") };
    let index = out.len();
    out.push(Spoken {
        role: read("role"),
        name: name.clone(),
        description: read("description"),
        key: read("key"),
        states: states.filter_map(Value::as_str).map(str::to_owned).collect(),
        text: String::new(),
    });
    let mut text = vec![name];
    for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
        text.push(collect(child, out));
    }
    text.retain(|part| !part.is_empty());
    let text = text.join("\n");
    out[index].text.clone_from(&text);
    text
}

pub fn host_info(id: &str, kind: DeviceHostKind, name: &str, status: DeviceHostStatus) -> DeviceHostInfo {
    DeviceHostInfo {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        status,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: None,
    }
}

pub fn this_mac(status: DeviceHostStatus) -> DeviceHostInfo {
    host_info(LOCAL_DEVICE_HOST_ID, DeviceHostKind::Local, "This Mac", status)
}

/// The `state(hostStatus)` fixture.
pub fn service_state(status: DeviceHostStatus) -> DeviceServiceState {
    let streaming = status != DeviceHostStatus::NeedsConsent;
    DeviceServiceState {
        host_status: status,
        host_statuses: BTreeMap::from([(LOCAL_DEVICE_HOST_ID.to_owned(), DeviceHostState { status, detail: None })]),
        hosts: vec![this_mac(status)],
        consent: DeviceConsent { streaming, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices: Vec::new(),
        sessions: Vec::new(),
        tool_versions: ToolVersionSummary { hub: "0.12.0".to_owned(), agent: "0.21.12".to_owned() },
        unavailable_reason: None,
        ssh_hosts: None,
    }
}

pub fn session(chat_id: &str, host_id: &str, device_id: &str) -> DeviceSession {
    DeviceSession {
        chat_id: chat_id.to_owned(),
        host_id: host_id.to_owned(),
        device_id: device_id.to_owned(),
        opened_by: DeviceSessionOpenedBy::User,
    }
}

pub fn iphone() -> DeviceSummary {
    DeviceSummary {
        host_id: LOCAL_DEVICE_HOST_ID.to_owned(),
        id: "UDID-1".to_owned(),
        name: "iPhone 17 Pro".to_owned(),
        platform: DevicePlatform::Ios,
        version: "iOS 27.0".to_owned(),
        booted: true,
        kind: DeviceKind::Iphone,
    }
}

pub fn pixel() -> DeviceSummary {
    DeviceSummary {
        id: "emulator-5554".to_owned(),
        name: "Pixel 9".to_owned(),
        platform: DevicePlatform::Android,
        version: "Android 15.0".to_owned(),
        kind: DeviceKind::Other,
        ..iphone()
    }
}

pub fn tool(required: &str, installed: &[&str], running: Option<&str>) -> DeviceToolVersion {
    DeviceToolVersion {
        required_version: required.to_owned(),
        installed_versions: installed.iter().map(|v| (*v).to_owned()).collect(),
        running_version: running.map(str::to_owned),
    }
}

pub fn tools(hub: DeviceToolVersion, agent: DeviceToolVersion) -> DeviceToolVersions {
    DeviceToolVersions { hub, agent }
}
