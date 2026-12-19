//! Workspace images on the canvas (`renderer/design/nodes/image-node.tsx`): each Image frame's file,
//! read again after it changes, through the chat's `aiden-design` grant.

use std::collections::BTreeMap;

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, el};

use crate::canvas_shell::design_canvas_state::DesignCanvasShell;
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::ipc::IpcDispatch;
use crate::nodes::shared::{contained_image_el, frame_skeleton, missing_frame};

/// One Image frame's picture.
#[derive(Default)]
struct FrameImage {
    /// The address the picture was asked for.
    src: String,
    reading: Option<u64>,
    /// The picture as a data URL; the one before stays while a newer file is read.
    picture: Option<String>,
    broken: bool,
}

/// The pictures of a canvas's Image frames.
#[derive(Default)]
pub struct ImagesState(BTreeMap<String, FrameImage>);

impl DesignCanvasShell {
    /// Reads the images on the page whose address is new.
    pub(super) fn sync_images(&mut self, doc: &DesignCanvas, page_id: &str) {
        let wanted: BTreeMap<String, String> = doc
            .frames
            .iter()
            .filter(|frame| frame.kind == DesignFrameKind::Image && frame.page_id == page_id)
            .filter_map(|frame| Some((frame.id.clone(), self.file_frame_src(&frame.id, frame.path.as_deref()?)?)))
            .collect();
        self.images.0.retain(|id, _| wanted.contains_key(id));
        for (id, src) in wanted {
            if self.images.0.get(&id).is_some_and(|image| image.src == src) {
                continue;
            }
            let req_id = self.alloc_ipc_req_id();
            let image = self.images.0.entry(id).or_default();
            image.src.clone_from(&src);
            image.reading = Some(req_id);
            let dispatch = self.ipc().borrow_mut().read_image_dispatch(req_id, &src);
            if let IpcDispatch::Ready(picture) = dispatch {
                self.deliver_image_reply(req_id, picture);
            }
        }
    }

    /// Delivers the picture a frame asked for, as a data URL; `None` when it can't be shown.
    pub fn deliver_image_reply(&mut self, req_id: u64, picture: Option<String>) {
        if let Some(image) = self.images.0.values_mut().find(|image| image.reading == Some(req_id)) {
            image.reading = None;
            image.broken = picture.is_none();
            image.picture = picture;
        }
    }
}

/// What an Image frame draws under its title.
pub(crate) fn image_body<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    p: &Pal,
    t: &Type,
) -> El {
    let key = format!("image-{}", frame.id);
    let image = state.images.0.get(&frame.id);
    let body = match image {
        Some(FrameImage { broken: true, .. }) => {
            let id = frame.id.clone();
            missing_frame(
                &key,
                frame.path.as_deref(),
                "File not found",
                move |s: &mut S, _: &mut Tx| s.shell_mut().remove_frames(std::slice::from_ref(&id)),
                p,
                t,
            )
        }
        Some(FrameImage { picture: Some(picture), .. }) => contained_image_el(key, &frame.title, picture),
        _ => frame_skeleton(key, &frame.title, p),
    };
    el().w_full().h_full().child(body)
}
