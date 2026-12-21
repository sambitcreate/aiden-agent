//! The Profile page (`/profile`, `renderer/main/profile-view.tsx`) over the app's profile and
//! usage stores, and saving its snapshot (`main/handlers/profile.ts`).
//!
//! The Electron app offers the system share menu on macOS. Rune has no binding for it, so the
//! snapshot is saved to a file on every platform, as Electron does on Linux.

use std::io::Cursor;
use std::path::Path;

use aiden_feature_settings::Look;
use aiden_feature_settings::profile::{
    PROFILE_NAME_EDIT_KEY, PROFILE_SHARE_KEY, ProfileFrame, ProfileHost, ProfilePageState, ProfileSharePixels,
    ProfileShareSnapshot, profile_overlay, profile_share_pixels, profile_view,
};
use aiden_limits::usage_store::UsageModelSummary;
use aiden_settings_service::profile_share::{
    PROFILE_SHARE_FILE_NAME, validate_profile_share_png, write_profile_share_export,
};
use aiden_shell::host::ShellUiAccess as _;
use aiden_shell_core::route::Route;
use aiden_ui::toast::ToastKind;
use rune::{El, Tx};

use crate::app::{App, AppEvent, UiEvent};

/// The page's path.
pub(crate) const PROFILE_PATH: &str = "/profile";

const SHARE_FAILED: &str = "Couldn't share the profile snapshot.";

/// Whether the Profile page is open.
pub(crate) fn is_open(app: &App) -> bool {
    matches!(app.route(), Route::NotFound { pathname } if pathname == PROFILE_PATH)
}

/// Reads the name and the usage when the page opens, and forgets an open editor when it closes.
pub(crate) fn sync_route(app: &mut App) {
    if is_open(app) {
        app.profile_reload_name();
        app.profile_reload_usage();
        return;
    }
    let page = &mut app.profile_page;
    page.cancel_editing();
    page.range_open = false;
    page.metric_open = false;
    // Saving goes on without its dialog.
    page.share = None;
    page.share_dialog.open = false;
}

fn frame(app: &App) -> ProfileFrame {
    let ui = app.ui();
    let inset = ui.split.state().collapsed.then(|| aiden_shell::look::collapsed_header_inset_for(ui.window_chrome));
    ProfileFrame {
        header_h: aiden_shell::look::HEADER_BAND,
        left_pad: inset.unwrap_or(16.0) + 12.0,
        right_pad: 16.0 + aiden_shell::look::window_controls_inset(ui.window_chrome, ui.window_full_screen),
        width: app.environment_container_width(),
        viewport: app.viewport(),
    }
}

fn look(app: &App) -> Look {
    Look::applied(&app.applied, app.applied.reduce_motion)
}

/// The page inside the chat shell.
pub(crate) fn view(app: &App) -> El {
    profile_view(app, frame(app), &look(app))
}

/// The snapshot dialog over the page.
pub(crate) fn overlay(app: &App) -> Option<El> {
    if is_open(app) { profile_overlay(app, frame(app), &look(app)) } else { None }
}

/// `profileShareSvgToPng`: the drawn card as a PNG the share service accepts.
fn encode(pixels: ProfileSharePixels) -> Result<Vec<u8>, String> {
    let image = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.rgba).ok_or(SHARE_FAILED)?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).map_err(|error| error.to_string())?;
    let png = png.into_inner();
    validate_profile_share_png(&png).map_err(|error| error.to_string())?;
    Ok(png)
}

/// The snapshot was drawn: asks where to save it (`dialog.showSaveDialog`).
pub(crate) fn snapshot_drawn(app: &mut App, result: Result<Vec<u8>, String>, tx: &mut Tx) {
    let png = match result {
        Ok(png) => png,
        Err(message) => return finish_share(app, Err(message), tx),
    };
    if app.profile_page.share.is_none() {
        // The page was left while the snapshot was drawn.
        app.profile_page.share_dialog.busy = false;
        return;
    }
    let options = rune::FileDialogOptions {
        title: "Save usage profile".to_owned(),
        file_name: Some(PROFILE_SHARE_FILE_NAME.to_owned()),
        filters: vec![("PNG image".to_owned(), vec!["png".to_owned()])],
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |app: &mut App, result, tx: &mut Tx| {
        let outcome = match result {
            Ok(Some(path)) => save(&path, &png).map(|()| true),
            Ok(None) => Ok(false),
            Err(error) => Err(error.to_string()),
        };
        finish_share(app, outcome, tx);
    });
}

fn save(path: &Path, png: &[u8]) -> Result<(), String> {
    write_profile_share_export(path, png).map_err(|error| error.to_string())
}

/// A saved snapshot closes its dialog; a cancelled or failed one keeps it open to try again.
fn finish_share(app: &mut App, outcome: Result<bool, String>, tx: &mut Tx) {
    let page = &mut app.profile_page;
    page.share_dialog.busy = false;
    match outcome {
        Ok(true) if page.share_dialog.open => {
            page.share_dialog.open = false;
            page.share = None;
            tx.return_focus(PROFILE_SHARE_KEY, tx.focus_visible());
        }
        Ok(_) => {}
        Err(message) => app.toast_error_now(&message, None),
    }
}

impl ProfileHost for App {
    fn profile_page(&self) -> &ProfilePageState {
        &self.profile_page
    }

    fn profile_page_mut(&mut self) -> &mut ProfilePageState {
        &mut self.profile_page
    }

    fn profile_save_name(&mut self, tx: &mut Tx) {
        let draft = self.profile_page.draft.text.clone();
        match self.services.profile.set_name(&draft) {
            Ok(name) => {
                self.profile_page.name = Some(Ok(name));
                self.profile_page.cancel_editing();
                self.toast_now(ToastKind::Success, "Profile name updated.", None);
                tx.focus_when_shown(PROFILE_NAME_EDIT_KEY, tx.focus_visible());
            }
            Err(error) => self.toast_error_now(&error.to_string(), None),
        }
    }

    /// `profileService.get`: a profile without a name takes the account's.
    fn profile_reload_name(&mut self) {
        let name = match self.services.profile.name() {
            Ok(Some(name)) => Ok(name),
            Ok(None) => {
                let account = self.env.env_snapshot.get("USER").unwrap_or_default();
                let name = aiden_config::default_profile_name(None, account);
                self.services.profile.set_name(&name).map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        self.profile_page.name = Some(name);
    }

    fn profile_reload_usage(&mut self) {
        let usage = self.services.limits.usage.summary(self.profile_page.range());
        self.profile_page.usage = Some(usage);
    }

    /// Draws the card off the UI thread; [`snapshot_drawn`] goes on from there.
    fn profile_share_snapshot(&mut self, _tx: &mut Tx) {
        let Some(ProfileShareSnapshot { name, summary }) = self.profile_page.share.clone() else { return };
        if std::mem::replace(&mut self.profile_page.share_dialog.busy, true) {
            return;
        }
        let pal = look(self).p;
        let ui = self.services.ui.clone();
        std::thread::spawn(move || {
            let result =
                profile_share_pixels(&name, &summary, &pal).ok_or_else(|| SHARE_FAILED.to_owned()).and_then(encode);
            ui.send(UiEvent::App(AppEvent::ProfileSnapshotDrawn { result }));
        });
    }

    fn profile_native_share(&self) -> bool {
        false
    }

    fn profile_fold_label(&self, label: &str) -> String {
        aiden_config::normalize_profile_name(label)
    }

    fn profile_provider_mark(&self, model: &UsageModelSummary, size: f32, look: &Look) -> El {
        let entry = aiden_provider_prefs::model_picker_data::ModelEntry {
            value: model.model_id.clone(),
            provider_id: model.provider_id.clone(),
            model: model.model_id.clone(),
            label: model.model_label.clone(),
            format: None,
            provider_label: model.provider_label.clone(),
            provider_artwork: None,
            is_local: model.local,
            info: None,
        };
        let artwork = self
            .providers
            .list
            .iter()
            .find(|provider| provider.id == model.provider_id)
            .and_then(|provider| provider.artwork.as_ref())
            .and_then(crate::providers::artwork::provider_artwork_pixels);
        aiden_feature_models::list::provider_mark(
            &entry,
            size,
            look.t.ui_font_size,
            aiden_feature_models::list::MarkInk::tertiary(&look.p),
            artwork,
            &look.p,
        )
        .a11y_hidden()
    }
}
