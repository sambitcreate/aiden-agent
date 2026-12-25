//! Core Bot-computer domain types, errors, and traits (`main/services/bot-computers/types.ts`).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::shared::{
    BotComputerBuildStep, BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerSetupState,
    BotComputerStatus, BotComputerUnsupportedReason, BotComputerViewerGrant, BotComputerViewerRequest,
    BotComputersRequirements, BotComputersSettings, BotComputersSettingsPatch, BotComputersStatus, DeviceStreamGrant,
};

/// Tool names fixed here so policy and catalog agree.
pub const BOT_COMPUTER_TOOL_NAME: &str = "computer";
pub const BOT_COMPUTER_SHELL_TOOL_NAME: &str = "computer_shell";

/// Host secret holding the rotated guest password.
pub const BOT_COMPUTER_SECRET_FAMILY: &str = "aiden-internal:bot-computers";
pub const BOT_COMPUTER_GUEST_PASSWORD_SECRET: &str = "aiden-internal:bot-computers:guest-password";

/// VNC endpoint for a running Bot computer (always loopback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotComputerVncEndpoint {
    pub host: String,
    pub port: u16,
    pub password: String,
}

/// SSH endpoint for a running Bot computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotComputerSshEndpoint {
    pub host: String,
    pub user: String,
}

/// Live connection details for a running Bot computer (`BotComputerConnection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerConnection {
    pub vm_name: String,
    pub ip: String,
    pub vnc: BotComputerVncEndpoint,
    pub ssh: BotComputerSshEndpoint,
}

/// Reason a Bot computer is being started (`BotComputerStartReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerStartReason {
    Tool,
    Routine,
    Viewer,
}

/// Reason a Bot computer is being stopped (`BotComputerStopReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerStopReason {
    Idle,
    Pause,
    Person,
    Quit,
    Limit,
}

/// Result of running a command inside the guest (`BotComputerGuestCommandResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotComputerGuestCommandResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub timed_out: bool,
}

/// Captured framebuffer image (`BotComputerCapture`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerCapture {
    pub image: Vec<u8>,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub framebuffer_width: u32,
    pub framebuffer_height: u32,
}

/// Screen capture format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFormat {
    Png,
    Jpeg,
}

/// Screen capture request options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    pub format: CaptureFormat,
    pub max_width: u32,
    pub quality: Option<u8>,
}

/// Pointer input event in framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerEvent {
    pub x: u16,
    pub y: u16,
    pub buttons: u8,
}

/// Key input event in X11 keysyms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub keysym: u32,
    pub down: bool,
}

/// Live screen + input interface to a running Bot computer (`BotComputerScreen`).
#[async_trait]
pub trait BotComputerScreen: Send + Sync {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String>;
    async fn pointer(&self, event: PointerEvent) -> Result<(), String>;
    async fn key(&self, event: KeyEvent) -> Result<(), String>;
    async fn close(&self) -> Result<(), String>;

    /// Cancel-aware capture (TS screen methods take an `AbortSignal`).
    async fn capture_with_cancel(
        &self,
        options: CaptureOptions,
        cancel: Option<crate::bounded_process::CancelToken>,
    ) -> Result<BotComputerCapture, String> {
        let _ = cancel;
        self.capture(options).await
    }

    async fn pointer_with_cancel(
        &self,
        event: PointerEvent,
        cancel: Option<crate::bounded_process::CancelToken>,
    ) -> Result<(), String> {
        let _ = cancel;
        self.pointer(event).await
    }

    async fn key_with_cancel(
        &self,
        event: KeyEvent,
        cancel: Option<crate::bounded_process::CancelToken>,
    ) -> Result<(), String> {
        let _ = cancel;
        self.key(event).await
    }

    /// The live-screen view of this screen when it supports live frames (`isLiveScreen`).
    fn live_handle(&self) -> Option<std::sync::Arc<dyn crate::rfb_screen::BotComputerLiveScreen>> {
        None
    }
}

/// Who initiated a person take-over (`BotComputerTakeOverSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerTakeOverSource {
    Viewer,
    Input,
    SignIn,
}

/// Error returned when the person took over the Bot's computer (`BotComputerTakenOverError`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct BotComputerTakenOverError(pub String);

impl Default for BotComputerTakenOverError {
    fn default() -> Self {
        Self("The person took over the computer.".to_owned())
    }
}

/// Machine-readable error codes for [`BotComputerError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerErrorCode {
    Unsupported,
    NotSetUp,
    NoComputer,
    Busy,
    Cancelled,
    LowDisk,
    LowMemory,
    VmLimit,
    VncNotLoopback,
    StartFailed,
    Stale,
    LumeFailed,
    DownloadFailed,
    Invalid,
}

/// User-facing Bot-computer error (`BotComputerError`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct BotComputerError {
    pub code: BotComputerErrorCode,
    pub message: String,
}

impl BotComputerError {
    pub fn new(code: BotComputerErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// The guest account a Bot's commands run as (`BOT_COMPUTER_LINUX_SHELL_USER`).
pub const BOT_COMPUTER_LINUX_SHELL_USER: &str = "aiden-bot";

/// The memory note each Bot whose macOS computer was removed gets.
pub const BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE: &str = "Your computer was upgraded from macOS to Linux (Debian with XFCE); files and browser sign-ins from your old Mac computer were removed.";
