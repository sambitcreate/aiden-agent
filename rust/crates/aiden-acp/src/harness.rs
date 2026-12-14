//! ACP harness definition contract (`main/services/acp/harness.ts`).

use std::collections::BTreeMap;

use aiden_pi_ai::Model;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::errors::AcpHarnessError;
use crate::protocol::{InitializeResponse, RequestPermissionRequest, SessionConfigOption, ToolCallUpdate};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AcpPlatformKey {
    #[serde(rename = "darwin-arm64")]
    DarwinArm64,
    #[serde(rename = "darwin-x64")]
    DarwinX64,
    #[serde(rename = "linux-arm64")]
    LinuxArm64,
    #[serde(rename = "linux-x64")]
    LinuxX64,
}

impl AcpPlatformKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DarwinArm64 => "darwin-arm64",
            Self::DarwinX64 => "darwin-x64",
            Self::LinuxArm64 => "linux-arm64",
            Self::LinuxX64 => "linux-x64",
        }
    }
}

pub fn current_platform_key(os: &str, arch: &str) -> Option<AcpPlatformKey> {
    match (os, arch) {
        ("macos" | "darwin", "aarch64" | "arm64") => Some(AcpPlatformKey::DarwinArm64),
        ("macos" | "darwin", "x86_64" | "x64") => Some(AcpPlatformKey::DarwinX64),
        ("linux", "aarch64" | "arm64") => Some(AcpPlatformKey::LinuxArm64),
        ("linux", "x86_64" | "x64") => Some(AcpPlatformKey::LinuxX64),
        _ => None,
    }
}

pub fn host_platform_key() -> Option<AcpPlatformKey> {
    current_platform_key(std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpReleaseMember {
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpPlatformAsset {
    pub url: String,
    pub sha256: String,
    pub archive_bytes: u64,
    pub members: Vec<AcpReleaseMember>,
    pub executable: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpRelease {
    pub version: String,
    pub platforms: BTreeMap<AcpPlatformKey, AcpPlatformAsset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AcpHostPermission {
    Full,
    Ask,
    ReadOnly,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpLaunchPurpose {
    Chat,
    Validate,
    Auth,
    Catalog,
}

impl AcpLaunchPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Validate => "validate",
            Self::Auth => "auth",
            Self::Catalog => "catalog",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AcpLaunchContext {
    pub runtime_dir: String,
    pub asset: AcpPlatformAsset,
    pub state_dir: String,
    pub tmp_dir: String,
    pub cwd: String,
    pub purpose: AcpLaunchPurpose,
    pub browser_hook: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AcpLaunchSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpQuestionOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpQuestion {
    pub title: String,
    pub options: Vec<AcpQuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpPermissionClassification {
    Approval { warning: Option<String> },
    Question(AcpQuestion),
}

#[derive(Debug, Clone)]
pub struct AcpModelProjection {
    pub models: Vec<Model>,
    pub model_config_id: Option<String>,
}

#[async_trait]
pub trait AcpHarnessDefinition: Send + Sync {
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    fn publisher(&self) -> &str;
    fn api(&self) -> &str;
    fn agent_name(&self) -> &str;
    fn release(&self) -> &AcpRelease;
    fn file_system(&self) -> bool;
    fn validate_initialize(&self, initialize: &InitializeResponse, expected_version: &str) -> Option<String>;
    async fn prepare_launch(&self, context: &AcpLaunchContext) -> Result<AcpLaunchSpec, AcpHarnessError>;
    fn native_mode_for(&self, permission: AcpHostPermission) -> Option<String>;
    fn fallback_models(&self) -> Vec<Model>;
    fn project_models(&self, options: &[SessionConfigOption]) -> AcpModelProjection;
    fn native_model_id(&self, model: &Model, reasoning: Option<&str>) -> String;

    fn classify_permission(&self, _request: &RequestPermissionRequest) -> AcpPermissionClassification {
        AcpPermissionClassification::Approval { warning: None }
    }

    fn is_subagent_call(&self, _update: &ToolCallUpdate) -> bool {
        false
    }

    fn detect_sign_in_prompt(&self, _line: &str) -> bool {
        false
    }

    fn observe_stdout_noise(&self, _line: &str) {}

    fn host_instructions_preamble(&self) -> Option<&str> {
        None
    }
}
