//! Supervised device screen recordings (iOS `simctl recordVideo` and Android `adb shell screenrecord`).
//! Port of `main/services/devices/device-recording.ts`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::device_actions::DeviceActionCommand;
use crate::shared::{
    DEVICE_RECORDING_MAX_MS, DevicePlatform, DeviceRecordingInfo, DeviceRecordingStatus, DeviceRecordingStopReason,
};

pub const DEVICE_RECORDING_STOP_TIMEOUT_MS: u64 = 15_000;
pub const DEVICE_RECORDING_FAILED_TTL_MS: u64 = 60 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderSignal {
    SigInt,
    SigKill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildExit {
    pub code: Option<i32>,
    pub signal: Option<RecorderSignal>,
}

pub trait RecorderChild {
    fn exit_status(&self) -> Option<ChildExit>;
    fn kill(&mut self, signal: RecorderSignal);
}

pub trait DeviceRecordingRemote {
    fn stop(&mut self) -> Result<(), String>;
    fn collect(&mut self, local_file: &Path) -> Result<(), String>;
    fn cleanup(&mut self) -> Result<(), String>;
}

pub trait DeviceRecorderDeps {
    fn spawn(
        &mut self,
        command: &str,
        args: &[String],
        env: Option<&std::collections::HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String>;
    fn temp_dir(&mut self) -> Result<PathBuf, String>;
    fn file_size(&self, file: &Path) -> Option<u64>;
    fn remove_file(&mut self, file: &Path);
    fn new_id(&mut self) -> String;
    fn now_ms(&self) -> i64;
}

pub struct DeviceRecordingStart {
    pub chat_id: String,
    pub platform: DevicePlatform,
    pub host_id: String,
    pub device_id: String,
    #[allow(clippy::type_complexity)]
    pub command: Box<dyn FnOnce(&Path, &str) -> DeviceActionCommand>,
    pub env: Option<std::collections::HashMap<String, String>>,
    pub max_duration_ms: Option<u64>,
    pub remote: Option<Box<dyn DeviceRecordingRemote>>,
}

struct Entry {
    info: DeviceRecordingInfo,
    file: PathBuf,
    child: Option<Box<dyn RecorderChild>>,
    remote: Option<Box<dyn DeviceRecordingRemote>>,
    cleaned: bool,
    stop_unconfirmed: bool,
    cap_deadline_ms: Option<i64>,
    stop_kill_deadline_ms: Option<i64>,
    sweep_deadline_ms: Option<i64>,
    killed_by_timeout: bool,
}

pub struct DeviceRecorder<D: DeviceRecorderDeps> {
    pub deps: D,
    max_duration_ms: u64,
    stop_timeout_ms: u64,
    failed_ttl_ms: u64,
    entries: BTreeMap<String, Entry>,
    order: Vec<String>,
    /// Tracks pending starts by `(host_id, device_id)` so a concurrent discard can cancel before spawn.
    pending_starts: BTreeMap<(String, String), (String, bool)>,
    #[allow(clippy::type_complexity)]
    listeners: Vec<Box<dyn FnMut(&[DeviceRecordingInfo])>>,
}

impl<D: DeviceRecorderDeps> DeviceRecorder<D> {
    pub fn new(deps: D) -> Self {
        Self::with_timeouts(
            deps,
            DEVICE_RECORDING_MAX_MS,
            DEVICE_RECORDING_STOP_TIMEOUT_MS,
            DEVICE_RECORDING_FAILED_TTL_MS,
        )
    }

    pub fn with_timeouts(deps: D, max_duration_ms: u64, stop_timeout_ms: u64, failed_ttl_ms: u64) -> Self {
        Self {
            deps,
            max_duration_ms,
            stop_timeout_ms,
            failed_ttl_ms,
            entries: BTreeMap::new(),
            order: Vec::new(),
            pending_starts: BTreeMap::new(),
            listeners: Vec::new(),
        }
    }

    pub fn on_change(&mut self, listener: impl FnMut(&[DeviceRecordingInfo]) + 'static) {
        self.listeners.push(Box::new(listener));
    }

    pub fn list(&self) -> Vec<DeviceRecordingInfo> {
        self.order.iter().filter_map(|id| self.entries.get(id).map(|e| e.info.clone())).collect()
    }

    pub fn get(&self, id: &str) -> Option<DeviceRecordingInfo> {
        self.entries.get(id).map(|e| e.info.clone())
    }

    pub fn pending_timer_count(&self) -> usize {
        self.entries
            .values()
            .map(|e| {
                usize::from(e.cap_deadline_ms.is_some())
                    + usize::from(e.stop_kill_deadline_ms.is_some())
                    + usize::from(e.sweep_deadline_ms.is_some())
            })
            .sum()
    }

    fn emit(&mut self) {
        let snap = self.list();
        for l in &mut self.listeners {
            l(&snap);
        }
    }

    fn cleanup_remote(entry: &mut Entry) {
        if entry.cleaned {
            return;
        }
        entry.cleaned = true;
        if let Some(ref mut remote) = entry.remote {
            drop(remote.cleanup());
        }
    }

    /// Marks a pending start (before `start()` spawns) so `discard_where` or `terminate` cancels it.
    pub fn begin_pending_start(&mut self, chat_id: &str, host_id: &str, device_id: &str) -> Result<(), String> {
        let key = (host_id.to_string(), device_id.to_string());
        let busy = self.entries.values().any(|e| {
            e.info.host_id == host_id
                && e.info.device_id == device_id
                && matches!(e.info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
        });
        if busy || self.pending_starts.contains_key(&key) {
            return Err("This simulator is already being recorded.".to_string());
        }
        self.pending_starts.insert(key, (chat_id.to_string(), false));
        Ok(())
    }

    pub fn is_pending_start_cancelled(&self, host_id: &str, device_id: &str) -> bool {
        self.pending_starts.get(&(host_id.to_string(), device_id.to_string())).is_some_and(|(_, cancelled)| *cancelled)
    }

    pub fn finish_pending_start(&mut self, host_id: &str, device_id: &str) -> bool {
        self.pending_starts
            .remove(&(host_id.to_string(), device_id.to_string()))
            .is_some_and(|(_, cancelled)| cancelled)
    }

    pub fn start(&mut self, input: DeviceRecordingStart) -> Result<DeviceRecordingInfo, String> {
        let key = (input.host_id.clone(), input.device_id.clone());
        let busy = self.entries.values().any(|e| {
            e.info.host_id == input.host_id
                && e.info.device_id == input.device_id
                && matches!(e.info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping)
        });
        if busy {
            return Err("This simulator is already being recorded.".to_string());
        }
        if let Some((_, cancelled)) = self.pending_starts.remove(&key)
            && cancelled
        {
            return Err("The recording was cancelled before it started.".to_string());
        }

        let id = self.deps.new_id();
        let cap = input.max_duration_ms.unwrap_or(self.max_duration_ms);
        let dir = self.deps.temp_dir()?;
        let file = dir.join(format!("{id}.mp4"));
        let cmd = (input.command)(&file, &id);
        let started_at = self.deps.now_ms();
        let ends_by = started_at + cap as i64;

        let child_res = self.deps.spawn(&cmd.command, &cmd.args, input.env.as_ref());
        let (child, immediate_spawn_err) = match child_res {
            Ok(c) => (Some(c), false),
            Err(_) => (None, true),
        };

        let has_remote = input.remote.is_some();
        let info = DeviceRecordingInfo {
            id: id.clone(),
            chat_id: input.chat_id,
            platform: input.platform,
            host_id: input.host_id,
            device_id: input.device_id,
            status: DeviceRecordingStatus::Recording,
            started_at,
            ends_by,
            stopped_at: None,
            reason: None,
            error: None,
        };

        let entry = Entry {
            info: info.clone(),
            file,
            child,
            remote: input.remote,
            cleaned: !has_remote,
            stop_unconfirmed: false,
            cap_deadline_ms: Some(ends_by),
            stop_kill_deadline_ms: None,
            sweep_deadline_ms: None,
            killed_by_timeout: false,
        };
        self.entries.insert(id.clone(), entry);
        self.order.push(id.clone());
        self.emit();

        if immediate_spawn_err {
            self.settle_entry(&id, ChildExit { code: Some(127), signal: None }, DeviceRecordingStopReason::Exited);
        } else {
            self.poll_entry(&id);
        }

        Ok(info)
    }

    /// Initiates a stop for `id`. If the child exits immediately, settles it right away;
    /// otherwise leaves it in `Stopping` until the child exits or `tick()` hits the stop timeout.
    pub fn stop(&mut self, id: &str, reason: DeviceRecordingStopReason) -> Result<DeviceRecordingInfo, String> {
        let Some(entry) = self.entries.get_mut(id) else {
            return Err("That recording is no longer available.".to_string());
        };
        if entry.info.status != DeviceRecordingStatus::Recording {
            return Ok(entry.info.clone());
        }
        let now = self.deps.now_ms();
        entry.info.status = DeviceRecordingStatus::Stopping;
        entry.info.stopped_at = Some(now);
        entry.info.reason = Some(reason);
        entry.stop_kill_deadline_ms = Some(now + self.stop_timeout_ms as i64);

        if let Some(ref mut remote) = entry.remote {
            if remote.stop().is_err() {
                let exited = entry.child.as_ref().and_then(|c| c.exit_status()).is_some();
                if !exited {
                    entry.stop_unconfirmed = true;
                    if let Some(ref mut child) = entry.child {
                        child.kill(RecorderSignal::SigInt);
                    }
                }
            }
        } else if let Some(ref mut child) = entry.child {
            child.kill(RecorderSignal::SigInt);
        }

        self.emit();
        self.poll_entry(id);
        self.entries.get(id).map(|e| e.info.clone()).ok_or_else(|| "Recording entry missing.".to_string())
    }

    /// Polls a single entry to see if its child has exited and settles it.
    pub fn poll_entry(&mut self, id: &str) {
        let exit = self.entries.get(id).and_then(|e| e.child.as_ref()).and_then(|c| c.exit_status());
        if let Some(exit) = exit {
            let reason = self.entries.get(id).and_then(|e| e.info.reason).unwrap_or(DeviceRecordingStopReason::Exited);
            self.settle_entry(id, exit, reason);
        }
    }

    fn settle_entry(&mut self, id: &str, exit: ChildExit, reason: DeviceRecordingStopReason) {
        let now = self.deps.now_ms();
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        entry.cap_deadline_ms = None;
        entry.stop_kill_deadline_ms = None;
        entry.child = None;

        if entry.killed_by_timeout {
            Self::cleanup_remote(entry);
            entry.info.status = DeviceRecordingStatus::Failed;
            entry.info.stopped_at = Some(entry.info.stopped_at.unwrap_or(now));
            entry.info.reason = Some(reason);
            entry.info.error = Some("The recording did not finish writing in time.".to_string());
            entry.sweep_deadline_ms = Some(now + self.failed_ttl_ms as i64);
            self.emit();
            return;
        }

        let mut collect_failed = false;
        if entry.remote.is_some() {
            if !entry.stop_unconfirmed
                && let Some(ref mut remote) = entry.remote
                && remote.collect(&entry.file).is_err()
            {
                collect_failed = true;
            }
            Self::cleanup_remote(entry);
        }

        let file = entry.file.clone();
        let stop_unconfirmed = entry.stop_unconfirmed;
        let incomplete = collect_failed || stop_unconfirmed;
        let size = self.deps.file_size(&file);

        let stopped_at = entry.info.stopped_at.unwrap_or(now);
        let success = !incomplete
            && size.is_some_and(|s| s > 0)
            && (exit.code == Some(0) || reason != DeviceRecordingStopReason::Exited);

        if success {
            entry.info.status = DeviceRecordingStatus::Ready;
            entry.info.stopped_at = Some(stopped_at);
            entry.info.reason = Some(reason);
        } else {
            if incomplete {
                self.deps.remove_file(&file);
            }
            let error = if let Some(code) = exit.code.filter(|&c| c != 0)
                && reason == DeviceRecordingStopReason::Exited
            {
                format!("The device stopped recording (exit code {code}).")
            } else if collect_failed {
                "The recording could not be copied from the emulator.".to_string()
            } else if stop_unconfirmed {
                "The recording did not finish writing.".to_string()
            } else {
                "The recording is empty.".to_string()
            };
            entry.info.status = DeviceRecordingStatus::Failed;
            entry.info.stopped_at = Some(stopped_at);
            entry.info.reason = Some(reason);
            entry.info.error = Some(error);
            entry.sweep_deadline_ms = Some(now + self.failed_ttl_ms as i64);
        }
        self.emit();
    }

    /// Advances timers and polls all active children at the current clock time.
    pub fn tick(&mut self) {
        let ids: Vec<String> = self.order.clone();
        for id in &ids {
            self.poll_entry(id);
        }
        let now = self.deps.now_ms();

        // Check duration caps
        let capped: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                e.info.status == DeviceRecordingStatus::Recording && e.cap_deadline_ms.is_some_and(|d| now >= d)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in capped {
            if let Some(e) = self.entries.get_mut(&id) {
                e.cap_deadline_ms = None;
            }
            drop(self.stop(&id, DeviceRecordingStopReason::MaxDuration));
        }

        // Check stop kill timeouts
        let kill_ids: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                e.info.status == DeviceRecordingStatus::Stopping && e.stop_kill_deadline_ms.is_some_and(|d| now >= d)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in kill_ids {
            if let Some(e) = self.entries.get_mut(&id) {
                e.stop_kill_deadline_ms = None;
                e.killed_by_timeout = true;
                if let Some(ref mut child) = e.child {
                    child.kill(RecorderSignal::SigKill);
                }
            }
            self.poll_entry(&id);
        }

        // Check failed TTL sweeps
        let sweep_ids: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                e.info.status == DeviceRecordingStatus::Failed && e.sweep_deadline_ms.is_some_and(|d| now >= d)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in sweep_ids {
            self.discard(&id);
        }
    }

    pub fn take(&mut self, id: &str) -> Option<(DeviceRecordingInfo, PathBuf)> {
        let is_ready = self.entries.get(id).is_some_and(|e| e.info.status == DeviceRecordingStatus::Ready);
        if !is_ready {
            return None;
        }
        let entry = self.entries.remove(id)?;
        self.order.retain(|x| x != id);
        self.emit();
        Some((entry.info, entry.file))
    }

    pub fn discard(&mut self, id: &str) {
        if self.entries.get(id).is_some_and(|e| e.info.status == DeviceRecordingStatus::Recording) {
            drop(self.stop(id, DeviceRecordingStopReason::User));
        }
        if let Some(mut entry) = self.entries.remove(id) {
            self.order.retain(|x| x != id);
            Self::cleanup_remote(&mut entry);
            self.deps.remove_file(&entry.file);
            self.emit();
        }
    }

    pub fn discard_where(&mut self, mut predicate: impl FnMut(&DeviceRecordingInfo) -> bool) {
        for (key, (chat_id, cancelled)) in &mut self.pending_starts {
            let synth = DeviceRecordingInfo {
                id: String::new(),
                chat_id: chat_id.clone(),
                platform: DevicePlatform::Ios,
                host_id: key.0.clone(),
                device_id: key.1.clone(),
                status: DeviceRecordingStatus::Recording,
                started_at: 0,
                ends_by: 0,
                stopped_at: None,
                reason: None,
                error: None,
            };
            if predicate(&synth) {
                *cancelled = true;
            }
        }
        let matching: Vec<String> =
            self.order.iter().filter(|id| self.entries.get(*id).is_some_and(|e| predicate(&e.info))).cloned().collect();
        for id in matching {
            self.discard(&id);
        }
    }

    /// Force-kills every recorder child still running so none outlives the app.
    pub fn terminate(&mut self) {
        for (_, cancelled) in self.pending_starts.values_mut() {
            *cancelled = true;
        }
        let ids: Vec<String> = self.order.clone();
        for id in &ids {
            if let Some(entry) = self.entries.get_mut(id)
                && let Some(ref mut child) = entry.child
                && child.exit_status().is_none()
            {
                entry.stop_unconfirmed = true;
                child.kill(RecorderSignal::SigKill);
            }
            self.poll_entry(id);
        }
    }
}
