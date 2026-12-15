//! High-level device power features: erase, clipboard transfer, screen recording, and screenshot saving.
//! Port of `main/services/devices/device-features.ts`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::android_device_feature_actions::{
    ANDROID_TEXT_CHUNK_BYTES, AndroidEraseDeps, android_pull_command, android_recording_remote_path,
    android_remove_remote_file_command, android_screenrecord_command, android_stop_screenrecord_command,
    chunk_device_text, erase_android_emulator,
};
use crate::device_actions::{
    DeviceActionUnavailableError, DeviceCommandOptions, DeviceCommandRunner, DeviceErasePhase,
    device_record_video_command, erase_device, read_device_clipboard, write_device_clipboard,
};
use crate::device_recording::{DeviceRecorder, DeviceRecorderDeps, DeviceRecordingRemote, DeviceRecordingStart};
use crate::shared::{
    ANDROID_RECORDING_MAX_MS, DeviceFeatureTarget, DevicePlatform, DeviceRecordingInfo, DeviceRecordingStatus,
    DeviceRecordingStopReason, DeviceSaveResult, DeviceServiceState, DeviceSummary, LocalTimestamp,
    check_device_clipboard_str, device_capture_file_name, device_feature_capabilities,
};

const MAX_REMEMBERED_SAVES: usize = 64;

pub trait HostClipboard {
    fn read_text(&self) -> String;
    fn available_formats(&self) -> Vec<String>;
    fn write_text(&mut self, text: &str);
}

pub trait DeviceFeatureFileOps {
    fn move_file(&mut self, from: &Path, to: &Path) -> Result<(), String>;
    fn remove_file(&mut self, file: &Path) -> Result<(), String>;
    fn write_file(&mut self, file: &Path, bytes: &[u8]) -> Result<(), String>;
}

pub trait DeviceFeatureHubClient {
    fn post_text(&mut self, hub_origin: &str, serial: &str, text: &str) -> Result<(), String>;
}

pub struct ResolvedLocalTarget {
    pub device: DeviceSummary,
    pub hub_origin: String,
    pub env: Option<std::collections::HashMap<String, String>>,
}

pub trait DeviceFeatureServicePort {
    fn local_target(&mut self, host_id: &str, device_id: &str, booted: bool) -> Result<ResolvedLocalTarget, String>;
    fn refresh_local(&mut self) -> Result<(), String>;
    fn state(&self) -> DeviceServiceState;
    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String>;
    fn shutdown_local(&mut self, host_id: &str, device_id: &str) -> Result<(), String>;
    fn runner(&mut self) -> &mut dyn DeviceCommandRunner;
}

pub struct DeviceFeatures<S, R, C, F, H>
where
    S: DeviceFeatureServicePort,
    R: DeviceRecorderDeps,
    C: HostClipboard,
    F: DeviceFeatureFileOps,
    H: DeviceFeatureHubClient,
{
    pub service: S,
    pub recorder: DeviceRecorder<R>,
    pub clipboard: C,
    pub files: F,
    pub hub_client: H,
    saved_paths: Vec<PathBuf>,
    erasing_avds: HashSet<String>,
}

impl<S, R, C, F, H> DeviceFeatures<S, R, C, F, H>
where
    S: DeviceFeatureServicePort,
    R: DeviceRecorderDeps,
    C: HostClipboard,
    F: DeviceFeatureFileOps,
    H: DeviceFeatureHubClient,
{
    pub fn new(service: S, recorder: DeviceRecorder<R>, clipboard: C, files: F, hub_client: H) -> Self {
        Self { service, recorder, clipboard, files, hub_client, saved_paths: Vec::new(), erasing_avds: HashSet::new() }
    }

    fn remember(&mut self, path: PathBuf) {
        self.saved_paths.push(path);
        if self.saved_paths.len() > MAX_REMEMBERED_SAVES {
            let excess = self.saved_paths.len() - MAX_REMEMBERED_SAVES;
            self.saved_paths.drain(0..excess);
        }
    }

    pub fn is_saved_path(&self, file: &Path) -> bool {
        self.saved_paths.iter().any(|p| p == file)
    }

    fn device_name(&self, host_id: &str, device_id: &str) -> String {
        self.service
            .state()
            .devices
            .into_iter()
            .find(|d| d.host_id == host_id && d.id == device_id)
            .map(|d| d.name)
            .unwrap_or_else(|| "Simulator".to_string())
    }

    fn resolve(&mut self, target: &DeviceFeatureTarget, booted: bool) -> Result<ResolvedLocalTarget, String> {
        let resolved = self.service.local_target(&target.host_id, &target.device_id, booted)?;
        if resolved.device.platform != target.platform {
            return Err("That device is no longer available.".to_string());
        }
        Ok(resolved)
    }

    /// Call whenever device service state changes so recordings on shut-down/gone devices are discarded.
    pub fn on_service_state_changed(&mut self, state: &DeviceServiceState) {
        let live: HashSet<(String, String)> =
            state.devices.iter().filter(|d| d.booted).map(|d| (d.host_id.clone(), d.id.clone())).collect();
        self.recorder.discard_where(|info| {
            matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
                && !live.contains(&(info.host_id.clone(), info.device_id.clone()))
        });
    }

    pub fn erase_ios(
        &mut self,
        target: &DeviceFeatureTarget,
        on_phase: impl FnMut(DeviceErasePhase),
    ) -> Result<(bool, String), String> {
        let resolved = self.resolve(target, false)?;
        if !device_feature_capabilities(resolved.device.platform, true).erase {
            return Err(
                DeviceActionUnavailableError("Erasing is not available for this device.".to_string()).to_string()
            );
        }
        self.recorder.discard_where(|info| info.host_id == target.host_id && info.device_id == target.device_id);
        let outcome = erase_device(
            self.service.runner(),
            resolved.device.platform,
            &resolved.device.id,
            resolved.device.booted,
            on_phase,
        );
        drop(self.service.refresh_local());
        outcome.map(|was_booted| (was_booted, resolved.device.id))
    }

    pub fn erase_android<E: AndroidEraseDeps>(
        &mut self,
        target: &DeviceFeatureTarget,
        erase_deps: &mut E,
        on_phase: impl FnMut(DeviceErasePhase),
    ) -> Result<(bool, String), String> {
        let resolved = self.resolve(target, false)?;
        if resolved.device.platform != DevicePlatform::Android {
            return Err("That device is no longer available.".to_string());
        }
        let avd_name = if resolved.device.booted { resolved.device.name.clone() } else { resolved.device.id.clone() };
        if !self.erasing_avds.insert(avd_name.clone()) {
            return Err("This emulator is already being erased.".to_string());
        }
        self.recorder.discard_where(|info| info.host_id == target.host_id && info.device_id == target.device_id);
        let res = erase_android_emulator(erase_deps, &avd_name, resolved.device.booted, on_phase);
        self.erasing_avds.remove(&avd_name);
        drop(self.service.refresh_local());
        res.map(|()| (resolved.device.booted, avd_name))
    }

    pub fn mark_erasing_avd(&mut self, avd_name: &str) {
        self.erasing_avds.insert(avd_name.to_string());
    }

    pub fn unmark_erasing_avd(&mut self, avd_name: &str) {
        self.erasing_avds.remove(avd_name);
    }

    pub fn paste_from_host(&mut self, target: &DeviceFeatureTarget) -> Result<usize, String> {
        let resolved = self.resolve(target, true)?;
        let text = self.clipboard.read_text();
        if text.is_empty() {
            let formats = self.clipboard.available_formats();
            return Err(if !formats.is_empty() {
                "Only text can be pasted to the device.".to_string()
            } else {
                "The clipboard has no text.".to_string()
            });
        }
        if resolved.device.platform == DevicePlatform::Android {
            let (checked_text, bytes) = match check_device_clipboard_str(&text) {
                crate::shared::DeviceClipboardCheck::Ok { text, bytes } => (text, bytes),
                crate::shared::DeviceClipboardCheck::Err { reason } => return Err(reason),
            };
            for piece in chunk_device_text(&checked_text, ANDROID_TEXT_CHUNK_BYTES) {
                self.hub_client.post_text(&resolved.hub_origin, &resolved.device.id, &piece)?;
            }
            return Ok(bytes);
        }
        write_device_clipboard(
            self.service.runner(),
            resolved.device.platform,
            &resolved.device.id,
            &serde_json::Value::String(text),
        )
    }

    pub fn copy_to_host(&mut self, target: &DeviceFeatureTarget) -> Result<usize, String> {
        let resolved = self.resolve(target, true)?;
        let copy = device_feature_capabilities(resolved.device.platform, true).clipboard_copy;
        if !copy.is_available() {
            return Err(copy.reason().unwrap_or("Unavailable").to_string());
        }
        let (text, bytes) =
            read_device_clipboard(self.service.runner(), resolved.device.platform, &resolved.device.id)?;
        self.clipboard.write_text(&text);
        Ok(bytes)
    }

    #[allow(clippy::type_complexity)]
    pub fn start_recording(
        &mut self,
        chat_id: &str,
        target: &DeviceFeatureTarget,
        android_remote_factory: Option<Box<dyn FnOnce(&str, &str) -> Box<dyn DeviceRecordingRemote>>>,
    ) -> Result<DeviceRecordingInfo, String> {
        let resolved = self.resolve(target, true)?;
        let device_id = resolved.device.id.clone();
        let platform = resolved.device.platform;
        if platform == DevicePlatform::Android {
            let serial = device_id.clone();
            let remote = android_remote_factory.map(|f| f(&serial, &device_id));
            return self.recorder.start(DeviceRecordingStart {
                chat_id: chat_id.to_string(),
                platform,
                host_id: target.host_id.clone(),
                device_id: device_id.clone(),
                command: Box::new(move |_file, id| {
                    let remote_path =
                        android_recording_remote_path(id).unwrap_or_else(|_| format!("/sdcard/aiden-rec-{id}.mp4"));
                    android_screenrecord_command(&serial, &remote_path, 180)
                }),
                env: resolved.env,
                max_duration_ms: Some(ANDROID_RECORDING_MAX_MS),
                remote,
            });
        }
        let udid = device_id.clone();
        self.recorder.start(DeviceRecordingStart {
            chat_id: chat_id.to_string(),
            platform,
            host_id: target.host_id.clone(),
            device_id,
            command: Box::new(move |file, _id| {
                device_record_video_command(DevicePlatform::Ios, &udid, &file.to_string_lossy())
                    .unwrap_or_else(|_| unreachable!("ios platform"))
            }),
            env: None,
            max_duration_ms: None,
            remote: None,
        })
    }

    pub fn stop_recording(&mut self, id: &str) -> Result<DeviceRecordingInfo, String> {
        self.recorder.stop(id, DeviceRecordingStopReason::User)
    }

    pub fn save_recording(
        &mut self,
        id: &str,
        started_timestamp: LocalTimestamp,
        choose: impl FnOnce(&str) -> Result<Option<PathBuf>, String>,
    ) -> Result<DeviceSaveResult, String> {
        let Some(info) = self.recorder.get(id) else {
            return Err("That recording is no longer available.".to_string());
        };
        if info.status == DeviceRecordingStatus::Failed {
            self.recorder.discard(id);
            return Err(info.error.unwrap_or_else(|| "The recording failed.".to_string()));
        }
        if info.status != DeviceRecordingStatus::Ready {
            return Err("Stop the recording before saving it.".to_string());
        }
        let Some((taken_info, temp_file)) = self.recorder.take(id) else {
            return Err("That recording is no longer available.".to_string());
        };
        let default_name = device_capture_file_name(
            &self.device_name(&taken_info.host_id, &taken_info.device_id),
            started_timestamp,
            "mp4",
        );
        let dest = match choose(&default_name) {
            Ok(Some(p)) => p,
            Ok(None) => {
                drop(self.files.remove_file(&temp_file));
                return Ok(DeviceSaveResult::Cancelled);
            }
            Err(e) => {
                drop(self.files.remove_file(&temp_file));
                return Err(e);
            }
        };
        if let Err(e) = self.files.move_file(&temp_file, &dest) {
            drop(self.files.remove_file(&temp_file));
            return Err(e);
        }
        self.remember(dest.clone());
        Ok(DeviceSaveResult::Saved { path: dest.to_string_lossy().to_string() })
    }

    pub fn save_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        now: LocalTimestamp,
        choose: impl FnOnce(&str) -> Result<Option<PathBuf>, String>,
    ) -> Result<DeviceSaveResult, String> {
        let png = self.service.screenshot(host_id, device_id)?;
        let default_name = device_capture_file_name(&self.device_name(host_id, device_id), now, "png");
        let Some(dest) = choose(&default_name)? else {
            return Ok(DeviceSaveResult::Cancelled);
        };
        self.files.write_file(&dest, &png)?;
        self.remember(dest.clone());
        Ok(DeviceSaveResult::Saved { path: dest.to_string_lossy().to_string() })
    }

    pub fn save_framed_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        png: &[u8],
        now: LocalTimestamp,
        choose: impl FnOnce(&str) -> Result<Option<PathBuf>, String>,
    ) -> Result<DeviceSaveResult, String> {
        let name = format!("{} framed", self.device_name(host_id, device_id));
        let default_name = device_capture_file_name(&name, now, "png");
        let Some(dest) = choose(&default_name)? else {
            return Ok(DeviceSaveResult::Cancelled);
        };
        self.files.write_file(&dest, png)?;
        self.remember(dest.clone());
        Ok(DeviceSaveResult::Saved { path: dest.to_string_lossy().to_string() })
    }

    pub fn discard_for_chat(&mut self, chat_id: &str) {
        self.recorder.discard_where(|info| info.chat_id == chat_id);
    }

    pub fn stop_all(&mut self, force_kill: bool) {
        if force_kill {
            self.recorder.terminate();
        }
        self.recorder.discard_where(|_| true);
    }
}

/// Helper to build the three adb commands for an Android recording remote lifecycle.
pub fn android_recording_commands(
    serial: &str,
    recording_id: &str,
    local_file: &Path,
) -> Result<
    (
        crate::device_actions::DeviceActionCommand,
        crate::device_actions::DeviceActionCommand,
        crate::device_actions::DeviceActionCommand,
    ),
    String,
> {
    let remote = android_recording_remote_path(recording_id)?;
    Ok((
        android_stop_screenrecord_command(serial, &remote),
        android_pull_command(serial, &remote, &local_file.to_string_lossy()),
        android_remove_remote_file_command(serial, &remote),
    ))
}

#[allow(dead_code)]
fn _use_opts(_: &DeviceCommandOptions) {}
