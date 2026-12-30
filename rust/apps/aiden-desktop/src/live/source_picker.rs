//! Aiden's own screen picker in the window: which source is marked, and the pictures of them all.

use std::cell::RefCell;
use std::collections::HashMap;

use aiden_feature_live::live_screen_source_picker::{
    LiveScreenSource, LiveScreenSourceAction, LiveScreenSourceLook, live_screen_source_picker,
};
use aiden_feature_transcript::AttachmentImage;
use aiden_ui::image_budget::safe_decode_limits;
use aiden_ui::{Motion, Pal, Type};
use base64::Engine as _;
use rune::El;

use crate::app::App;

/// What the open picker keeps between frames.
#[derive(Default)]
pub(super) struct SourcePicker {
    selected: Option<String>,
    /// The sources' pictures by id, held while the picker is open so each is decoded once.
    pictures: RefCell<HashMap<String, rune::Image>>,
}

impl SourcePicker {
    /// `source`'s picture, once it is decoded.
    fn picture(&self, app: &App, source: &LiveScreenSource) -> Option<rune::Image> {
        let mut pictures = self.pictures.borrow_mut();
        if !pictures.contains_key(&source.id) {
            let (_, data) = source.thumbnail.strip_prefix("data:image/")?.split_once(";base64,")?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
            let image = app.shell_cores.image_cache.load_with_limits(bytes, safe_decode_limits());
            pictures.insert(source.id.clone(), image);
        }
        match app.shell_cores.picture(pictures.get(&source.id)?.clone()) {
            AttachmentImage::Ready(image) => Some(image),
            _ => None,
        }
    }
}

/// The picker's dialog while Live waits for a source.
pub(super) fn view(app: &App, viewport: (f32, f32), p: &Pal, t: &Type) -> Option<El> {
    let sources: Vec<LiveScreenSource> = app
        .live
        .controller
        .screen_source_choices()?
        .into_iter()
        .map(|source| LiveScreenSource { id: source.id, name: source.name, thumbnail: source.thumbnail })
        .collect();
    let picker = &app.live.source_picker;
    let look = LiveScreenSourceLook { selected: picker.selected.as_deref(), viewport };
    live_screen_source_picker(
        &sources,
        look,
        |source| picker.picture(app, source),
        on_action,
        &Motion::new(app.applied.reduce_motion),
        p,
        t,
    )
}

fn on_action(app: &mut App, action: LiveScreenSourceAction) {
    let picked = match action {
        LiveScreenSourceAction::Select(id) => {
            app.live.source_picker.selected = Some(id);
            return;
        }
        LiveScreenSourceAction::Choose(id) => Some(id),
        LiveScreenSourceAction::Cancel => None,
    };
    app.live.source_picker = SourcePicker::default();
    app.live.controller.pick_screen_source(picked);
    app.services.wake.wake();
}
