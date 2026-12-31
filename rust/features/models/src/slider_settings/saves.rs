//! The Agent Slider page's saves: one queue, the banner of the newest failure, and its Retry.

use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;
use aiden_settings_core::{DEFAULT_SAVE_ERROR_TITLE, save_failure_message};
use aiden_ui::components::save_banner::{DISMISS_LABEL, SaveBanner, settings_save_banner};
use rune::{El, Tx};

use super::{SAVE_BANNER_KEY, SAVE_ERROR_MESSAGE, SliderSave, SliderSettingsHost, UndoOffer, replace, set_up};
use crate::Look;

/// What a finished write does.
#[derive(Debug, Clone)]
pub(super) enum WriteKind {
    /// An action: its toast offers Undo back to `before`.
    Action { generation: u64, text: Option<String>, before: AgentSliderSettings },
    /// Undo, or a name saved on the way out: only a failure is said.
    Quiet,
}

#[derive(Debug, Clone)]
pub(super) struct Write {
    id: u64,
    slider: AgentSliderSettings,
    kind: WriteKind,
}

/// What the save banner's Retry runs again.
#[derive(Debug, Clone)]
pub(super) enum Retry {
    Write(AgentSliderSettings),
    SetUp,
    Replace,
}

/// The newest save, when it failed: every write has the same key, so an older failure never shows.
#[derive(Debug, Clone)]
pub(super) struct FailedSave {
    message: String,
    retry: Retry,
}

pub(super) fn write<H: SliderSettingsHost>(host: &mut H, next: AgentSliderSettings, kind: WriteKind) {
    let ui = host.slider_settings_ui_mut();
    ui.shown = Some(next.clone());
    ui.write_seq += 1;
    let id = ui.write_seq;
    ui.latest_write = id;
    ui.queue.push_back(Write { id, slider: next, kind });
    pump(host);
}

fn pump<H: SliderSettingsHost>(host: &mut H) {
    loop {
        let ui = host.slider_settings_ui_mut();
        if ui.in_flight.is_some() {
            return;
        }
        let Some(next) = ui.queue.pop_front() else { return };
        let slider = next.slider.clone();
        ui.in_flight = Some(next);
        match host.begin_agent_slider_save(slider) {
            SliderSave::Done(result) => settle(host, result),
            SliderSave::Pending => return,
        }
    }
}

/// A held save landed (`SliderSave::Pending`): settle it and start the next.
pub fn finish_agent_slider_save<H: SliderSettingsHost>(host: &mut H, result: Result<(), String>) {
    settle(host, result);
    pump(host);
}

fn settle<H: SliderSettingsHost>(host: &mut H, result: Result<(), String>) {
    let ui = host.slider_settings_ui_mut();
    let Some(done) = ui.in_flight.take() else { return };
    let latest = done.id == ui.latest_write;
    if latest {
        // Settle on main's copy (kept, or what it kept instead of a refused write).
        ui.shown = None;
    }
    if latest {
        report(host, &result, Retry::Write(done.slider.clone()));
    }
    match (result, done.kind) {
        (Err(_), _) => {}
        (_, WriteKind::Action { generation, text: Some(text), before }) => {
            let ui = host.slider_settings_ui();
            if generation == ui.generation && host.slider_settings_shown() {
                host.slider_settings_ui_mut().undo = Some(UndoOffer { generation, before, after: done.slider });
                host.slider_action_toast(&text, true);
            }
        }
        _ => {}
    }
}

/// The banner shows the newest save's failure and goes when a later save works.
/// A name saved on the way out fails with no page to say so.
pub(super) fn report<H: SliderSettingsHost>(host: &mut H, result: &Result<(), String>, retry: Retry) {
    let error = result.as_ref().err().filter(|_| host.slider_settings_shown());
    host.slider_settings_ui_mut().failed =
        error.map(|error| FailedSave { message: save_failure_message(error, SAVE_ERROR_MESSAGE), retry });
}

fn retry<H: SliderSettingsHost>(host: &mut H) {
    let Some(failed) = host.slider_settings_ui().failed.clone() else { return };
    match failed.retry {
        Retry::Write(slider) => write(host, slider, WriteKind::Quiet),
        Retry::SetUp => set_up(host),
        Retry::Replace => replace(host),
    }
}

/// `<SettingsSaveBanner save={saveQueue} />`.
pub(super) fn banner<H: SliderSettingsHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let ui = host.slider_settings_ui();
    let failed = ui.failed.as_ref()?;
    Some(settings_save_banner(
        SAVE_BANNER_KEY,
        &SaveBanner {
            title: DEFAULT_SAVE_ERROR_TITLE,
            error: &failed.message,
            can_retry: true,
            retrying: ui.busy || ui.in_flight.is_some(),
            mb: 28.0,
            dismiss_label: DISMISS_LABEL,
        },
        |h: &mut H, _: &mut Tx| retry(h),
        |h: &mut H, _: &mut Tx| h.slider_settings_ui_mut().failed = None,
        &look.p,
        &look.t,
    ))
}
