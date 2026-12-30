//! One generated image (`resilient-image.tsx`): the picture, or a quiet mark when it cannot be
//! read.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Pal;
use aiden_ui::ShapeExt as _;
use rune::{Cursor, El, SurfaceFit, Tx, el, icon};

use crate::host::{Ctx, ImagesHost, Look, Picture, on};
use crate::state::ImagesUi;

/// How a picture sits in its box.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub fit: SurfaceFit,
    pub radius: f32,
    /// The mark's size when the picture is broken.
    pub mark: f32,
}

impl Frame {
    /// A square thumbnail, cropped to fill.
    pub(crate) const THUMB: Self = Self { fit: SurfaceFit::Fill, radius: RADII.control, mark: 16.0 };
}

/// The picture at `url`. `alt` names it; an empty one leaves it out of the accessibility tree.
pub(crate) fn picture<H: ImagesHost>(h: &H, url: &str, alt: &str, frame: Frame, p: &Pal) -> El {
    let mut image = el().radius(frame.radius);
    image = match h.images_picture(url) {
        Picture::Ready(pixels) => image.fill(p.control).pixels_fit(&pixels, frame.fit),
        Picture::Loading => image.fill(p.control),
        Picture::Broken => image
            .fill(p.well)
            .items_center()
            .justify_center()
            .child(icon(&lucide::IMAGE_OFF, frame.mark).color(p.text3).a11y_hidden()),
    };
    if alt.is_empty() { image.a11y_hidden() } else { image.role("img").label(alt.to_owned()) }
}

/// A thumbnail button that opens the viewer.
pub(crate) struct Thumb<'a> {
    pub key: String,
    pub label: String,
    /// The image's own name, when the button has no label of its own.
    pub alt: &'a str,
    pub url: Option<&'a str>,
    /// How many images it stands for beyond its own.
    pub more: usize,
}

impl Thumb<'_> {
    pub(crate) fn build<H: ImagesHost>(self, h: &H, press: impl Fn(&mut ImagesUi, &mut Ctx<'_>) + 'static) -> El {
        use aiden_ui::FocusExt as _;
        let Look { p, t, .. } = h.images_look();
        let mut thumb = el()
            .key(self.key)
            .label(self.label)
            .w_full()
            .aspect_ratio(1.0)
            .button_shape()
            .fill(p.control)
            .cursor(Cursor::Default)
            .focusable(true)
            .focus_default(&p)
            .press_on_return()
            .on_press(on::<H>(press));
        if let Some(url) = self.url {
            thumb = thumb.child(picture(h, url, self.alt, Frame::THUMB, &p).w_full().h_full());
        }
        if self.more > 0 {
            thumb = thumb.child(
                el().absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .radius(RADII.control)
                    .fill(p.background.alpha(0.55))
                    .items_center()
                    .justify_center()
                    .a11y_hidden()
                    .child(rune::text(format!("+{}", self.more)).font(t.strong).color(p.text)),
            );
        }
        thumb
    }
}

/// A right-click, Shift+F10 or the Menu key opens `kind` where it happened.
pub(crate) fn with_menu<H: ImagesHost>(thumb: El, trigger: String, kind: crate::state::menu::MenuKind) -> El {
    thumb.on_secondary_press(move |h: &mut H, at: rune::PointerPress, tx: &mut Tx| {
        crate::host::act(h, tx, |ui, cx| ui.open_menu(kind.clone(), &trigger, Some((at.x, at.y)), cx));
    })
}
