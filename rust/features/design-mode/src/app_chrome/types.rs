//! Shared UI-layer types for `app_chrome`, building on [`aiden_design_core::design_app`].

use std::rc::Rc;

use aiden_design_core::design_app::{DesignAppStatus, DesignAppsSnapshot};
use rune::Tx;
use serde_json::Value;

pub use crate::frame_helpers::app_frame_error_card::{DesignAppLogs, DesignAppLogsQuery};
pub use aiden_design_canvas::app_server_b::launch_support::{
    DesignAppConsentAnswer, DesignAppRunningScan, DesignAppRunningServer, DesignAppScaffoldResult,
    DesignAppsSnapshot as DesignAppsWireSnapshot, DesignMockState, RunningServerWhy, ScaffoldPlacement,
};
pub use aiden_design_canvas::app_server_b::mock_app_core::{DesignMockKind, DesignMockOffer};
pub use aiden_design_canvas::app_server_b::server_core::DesktopShell;
pub use aiden_design_canvas::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus};

/// Shared zero-argument view callback.
pub type ActionHandler<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Shared callback carrying a string identifier.
pub type StrActionHandler<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// Shared callback carrying a boolean flag (e.g., keyboard vs pointer toggle).
pub type BoolActionHandler<S> = Rc<dyn Fn(&mut S, bool, &mut Tx)>;

/// Extended workspace apps snapshot carrying the optional `mock` offer state for the UI chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppsUiSnapshot {
    pub snapshot: DesignAppsSnapshot,
    pub mock: Option<DesignMockState>,
}

impl From<DesignAppsWireSnapshot> for DesignAppsUiSnapshot {
    fn from(wire: DesignAppsWireSnapshot) -> Self {
        Self {
            snapshot: DesignAppsSnapshot {
                workspace_id: wire.workspace_id,
                target: wire.target,
                apps: wire.apps,
                candidates: wire.candidates,
                chosen: wire.chosen,
            },
            mock: wire.mock,
        }
    }
}

impl DesignAppsUiSnapshot {
    /// Creates a UI snapshot from a core [`DesignAppsSnapshot`] with no mock offer.
    pub fn new(snapshot: DesignAppsSnapshot) -> Self {
        Self { snapshot, mock: None }
    }

    /// Attaches a [`DesignMockState`].
    pub fn with_mock(mut self, mock: Option<DesignMockState>) -> Self {
        self.mock = mock;
        self
    }

    /// Workspace id convenience accessor.
    pub fn workspace_id(&self) -> &str {
        &self.snapshot.workspace_id
    }
}

/// Named script displayed on a launch or scaffold consent card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppConsentScript {
    pub name: String,
    pub text: String,
}

/// Direct package name and pinned version shown on scaffold / bundled-vite board consent cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppPackageVersion {
    pub name: String,
    pub version: String,
}

/// Reason a launch consent card was raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignAppLaunchReason {
    First,
    Changed,
    Install,
    Choose,
}

/// Reason a board consent card was raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignBoardConsentReason {
    First,
    Changed,
    Install,
}

/// Launch consent request (`kind: "launch"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppLaunchRequest {
    pub request_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub app_root: String,
    pub package_name: Option<String>,
    pub framework_label: String,
    pub reason: DesignAppLaunchReason,
    pub run_command: String,
    pub install_command: Option<String>,
    pub scripts: Vec<DesignAppConsentScript>,
    pub launch_files: Vec<String>,
    pub saves_choice: bool,
}

/// Attach consent request (`kind: "attach"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppAttachRequest {
    pub request_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub app_root: String,
    pub url: String,
    pub config_url: String,
    pub process_name: String,
    pub folder: String,
}

/// Scaffold consent request (`kind: "scaffold"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppScaffoldRequest {
    pub request_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub folder: String,
    pub mock_kind: DesignMockKind,
    pub shell_label: Option<String>,
    pub install_command: String,
    pub run_command: String,
    pub scripts: Vec<DesignAppConsentScript>,
    pub packages: Vec<DesignAppPackageVersion>,
    pub files: Vec<String>,
}

/// Component board consent request (`kind: "board"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignBoardConsentRequest {
    pub request_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub app_root: String,
    pub package_name: Option<String>,
    pub framework_label: String,
    pub reason: DesignBoardConsentReason,
    pub runtime: DesignBoardRuntime,
    pub run_command: String,
    pub install_command: Option<String>,
    pub packages: Option<Vec<DesignAppPackageVersion>>,
    pub launch_files: Vec<String>,
}

/// Union of all 4 design-app consent cards (`DesignAppConsentRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignAppConsentRequest {
    Launch(DesignAppLaunchRequest),
    Attach(DesignAppAttachRequest),
    Scaffold(DesignAppScaffoldRequest),
    Board(DesignBoardConsentRequest),
}

impl DesignAppConsentRequest {
    /// Request identifier.
    pub fn request_id(&self) -> &str {
        match self {
            Self::Launch(r) => &r.request_id,
            Self::Attach(r) => &r.request_id,
            Self::Scaffold(r) => &r.request_id,
            Self::Board(r) => &r.request_id,
        }
    }

    /// Target chat identifier.
    pub fn chat_id(&self) -> &str {
        match self {
            Self::Launch(r) => &r.chat_id,
            Self::Attach(r) => &r.chat_id,
            Self::Scaffold(r) => &r.chat_id,
            Self::Board(r) => &r.chat_id,
        }
    }
}

fn req_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)?.as_str().map(str::to_owned)
}

fn opt_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => None,
    }
}

fn req_string_vec(obj: &serde_json::Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let arr = obj.get(key)?.as_array()?;
    arr.iter().map(|v| v.as_str().map(str::to_owned)).collect()
}

fn req_scripts(obj: &serde_json::Map<String, Value>, key: &str) -> Option<Vec<DesignAppConsentScript>> {
    let arr = obj.get(key)?.as_array()?;
    arr.iter()
        .map(|v| {
            let m = v.as_object()?;
            Some(DesignAppConsentScript { name: req_str(m, "name")?, text: req_str(m, "text")? })
        })
        .collect()
}

fn req_packages(obj: &serde_json::Map<String, Value>, key: &str) -> Option<Vec<DesignAppPackageVersion>> {
    let arr = obj.get(key)?.as_array()?;
    arr.iter()
        .map(|v| {
            let m = v.as_object()?;
            Some(DesignAppPackageVersion { name: req_str(m, "name")?, version: req_str(m, "version")? })
        })
        .collect()
}

/// Strictly validates a raw JSON notification for `designApp:consent`, rejecting malformed cards
/// the same way `isLaunchRequest` / `isAttachRequest` / `isScaffoldRequest` / `isBoardRequest` do.
pub fn parse_design_app_consent_request(value: &Value) -> Option<DesignAppConsentRequest> {
    let obj = value.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    match kind {
        "launch" => {
            let reason = match obj.get("reason").and_then(Value::as_str).unwrap_or("first") {
                "first" => DesignAppLaunchReason::First,
                "changed" => DesignAppLaunchReason::Changed,
                "install" => DesignAppLaunchReason::Install,
                "choose" => DesignAppLaunchReason::Choose,
                _ => return None,
            };
            Some(DesignAppConsentRequest::Launch(DesignAppLaunchRequest {
                request_id: req_str(obj, "requestId")?,
                chat_id: req_str(obj, "chatId")?,
                workspace_id: obj.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                app_root: req_str(obj, "appRoot")?,
                package_name: opt_str(obj, "packageName")?,
                framework_label: req_str(obj, "frameworkLabel")?,
                reason,
                run_command: req_str(obj, "runCommand")?,
                install_command: opt_str(obj, "installCommand")?,
                scripts: req_scripts(obj, "scripts")?,
                launch_files: req_string_vec(obj, "launchFiles")?,
                saves_choice: obj.get("savesChoice").and_then(Value::as_bool).unwrap_or(false),
            }))
        }
        "attach" => Some(DesignAppConsentRequest::Attach(DesignAppAttachRequest {
            request_id: req_str(obj, "requestId")?,
            chat_id: req_str(obj, "chatId")?,
            workspace_id: obj.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            app_root: req_str(obj, "appRoot")?,
            url: req_str(obj, "url")?,
            config_url: req_str(obj, "configUrl")?,
            process_name: req_str(obj, "processName")?,
            folder: req_str(obj, "folder")?,
        })),
        "scaffold" => {
            let mock_kind = match obj.get("mockKind")?.as_str()? {
                "react-nonweb" => DesignMockKind::ReactNonweb,
                "starter" => DesignMockKind::Starter,
                _ => return None,
            };
            Some(DesignAppConsentRequest::Scaffold(DesignAppScaffoldRequest {
                request_id: req_str(obj, "requestId")?,
                chat_id: req_str(obj, "chatId")?,
                workspace_id: obj.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                folder: req_str(obj, "folder")?,
                mock_kind,
                shell_label: opt_str(obj, "shellLabel")?,
                install_command: req_str(obj, "installCommand")?,
                run_command: req_str(obj, "runCommand")?,
                scripts: req_scripts(obj, "scripts")?,
                packages: req_packages(obj, "packages")?,
                files: req_string_vec(obj, "files")?,
            }))
        }
        "board" => {
            let runtime = match obj.get("runtime")?.as_str()? {
                "app-vite" => DesignBoardRuntime::AppVite,
                "bundled-vite" => DesignBoardRuntime::BundledVite,
                _ => return None,
            };
            let reason = match obj.get("reason").and_then(Value::as_str).unwrap_or("first") {
                "first" => DesignBoardConsentReason::First,
                "changed" => DesignBoardConsentReason::Changed,
                "install" => DesignBoardConsentReason::Install,
                _ => return None,
            };
            let packages = match obj.get("packages") {
                None | Some(Value::Null) => None,
                Some(_) => Some(req_packages(obj, "packages")?),
            };
            Some(DesignAppConsentRequest::Board(DesignBoardConsentRequest {
                request_id: req_str(obj, "requestId")?,
                chat_id: req_str(obj, "chatId")?,
                workspace_id: obj.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                app_root: req_str(obj, "appRoot")?,
                package_name: opt_str(obj, "packageName")?,
                framework_label: req_str(obj, "frameworkLabel")?,
                reason,
                runtime,
                run_command: req_str(obj, "runCommand")?,
                install_command: opt_str(obj, "installCommand")?,
                packages,
                launch_files: req_string_vec(obj, "launchFiles")?,
            }))
        }
        _ => None,
    }
}

/// Which half of design mode is active when the window is too narrow to split (`DesignPane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DesignPane {
    Chat,
    #[default]
    Canvas,
}

/// Stacked layout state for design mode (`DesignPaneContext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesignPaneState {
    pub stacked: bool,
    pub pane: DesignPane,
}

impl DesignPaneState {
    /// Whether the canvas (and any drawer docked to it) is currently shown.
    pub const fn canvas_visible(self) -> bool {
        !self.stacked || matches!(self.pane, DesignPane::Canvas)
    }
}

/// Converts a [`DesignAppStatus`]'s `exit_code` (`Option<Option<i32>>`) into `Option<i64>` for
/// `aiden_design_core::app_frame_errors::server_stopped_sentence`.
pub fn status_exit_code_i64(status: &DesignAppStatus) -> Option<i64> {
    status.exit_code.flatten().map(i64::from)
}
