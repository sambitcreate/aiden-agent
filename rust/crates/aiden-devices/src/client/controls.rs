//! One confirmed settings snapshot plus serialized actions for the Simulator rail and the Device
//! tools drawer. Port of `renderer/lib/device-controls.ts`.
//!
//! Every change is an action round trip; the settings the service returns replace local state, so
//! the controls never show a value the device did not confirm. The React controller awaits its own
//! promises; here the host starts the work these methods ask for and hands the result back with
//! the revision it was given.

use crate::shared::DeviceSettings;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceControlsState {
    /// `None` until the first read settles successfully.
    pub settings: Option<DeviceSettings>,
    pub pending: bool,
    pub error: Option<String>,
}

/// What became of a settled action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceActionSettled {
    /// Applied, failed, or dropped because the controls are hidden.
    Done,
    /// The drawer was hidden and reopened mid-action: read the settings again with this revision
    /// to confirm what the device now reports.
    Reread(u64),
}

/// `createDeviceControls`, one per device.
#[derive(Debug, Clone, Default)]
pub struct DeviceControls {
    state: DeviceControlsState,
    visible: bool,
    /// Hiding invalidates results but never cancels a host command, so actions stay serialized
    /// until they settle.
    busy: bool,
    generation: u64,
    /// The read an action is waiting for before it counts as settled.
    confirming: Option<u64>,
}

fn message(error: String, fallback: &str) -> String {
    if error.is_empty() { fallback.to_owned() } else { error }
}

impl DeviceControls {
    pub fn state(&self) -> &DeviceControlsState {
        &self.state
    }

    /// True while an action runs or before settings are known.
    pub fn disabled(&self) -> bool {
        self.state.pending || self.state.settings.is_none() || !self.visible
    }

    /// Starts following the device. The caller reads the settings and answers with this revision.
    pub fn show(&mut self) -> u64 {
        self.visible = true;
        self.generation += 1;
        self.generation
    }

    /// Results that land after this are dropped.
    pub fn hide(&mut self) {
        self.visible = false;
        self.generation += 1;
    }

    pub fn finish_read(&mut self, revision: u64, result: Result<DeviceSettings, String>) {
        if self.generation == revision {
            match result {
                Ok(settings) => {
                    self.state.settings = Some(settings);
                    self.state.error = None;
                }
                Err(error) => {
                    self.state.settings = None;
                    self.state.error = Some(message(error, "Could not read the simulator settings."));
                }
            }
        }
        if self.confirming == Some(revision) {
            self.settle();
        }
    }

    /// Starts one action. `None` when another is in flight or the settings are not known yet.
    pub fn begin_action(&mut self) -> Option<u64> {
        if self.busy || !self.visible || self.state.settings.is_none() {
            return None;
        }
        self.busy = true;
        self.generation += 1;
        self.state.pending = true;
        self.state.error = None;
        Some(self.generation)
    }

    pub fn finish_action(&mut self, revision: u64, result: Result<DeviceSettings, String>) -> DeviceActionSettled {
        let current = self.generation == revision;
        match result {
            Ok(settings) if current => self.state.settings = Some(settings),
            Ok(_) if self.visible => {
                self.generation += 1;
                self.confirming = Some(self.generation);
                return DeviceActionSettled::Reread(self.generation);
            }
            Err(error) if current => self.state.error = Some(message(error, "The simulator action failed.")),
            Ok(_) | Err(_) => {}
        }
        self.settle();
        DeviceActionSettled::Done
    }

    fn settle(&mut self) {
        self.confirming = None;
        self.busy = false;
        self.state.pending = false;
    }
}
