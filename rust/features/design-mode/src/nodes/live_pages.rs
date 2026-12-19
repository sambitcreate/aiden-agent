//! The live pages drawn inside File, App and Component frames.
//!
//! React mounts an `<iframe>` in the frame and the browser does the rest. Here the window's host
//! runs each page elsewhere and publishes its picture: a node's view draws the surface registered
//! for its frame and queues what the person does on it; the host delivers that to the page.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use aiden_ui::{Pal, Type, space};
use rune::{Drag, El, Key, KeyEvent, NativeSurface, Phase, PointerEvent, SurfaceFit, Tx, WheelEvent};

/// Something the person did on an entered page. Positions are shares of the page's box (0 to 1),
/// so the frame's own scale and the canvas zoom need no undoing.
#[derive(Clone, Debug, PartialEq)]
pub enum PageInput {
    Move { x: f32, y: f32 },
    Press { phase: Phase, x: f32, y: f32, clicks: u32 },
    Wheel { x: f32, y: f32, dx: f32, dy: f32, mods: rune::Mods },
    Key { key: Key, mods: rune::Mods, down: bool },
}

#[derive(Default)]
struct Pages {
    surfaces: HashMap<String, NativeSurface>,
    /// The size each page's box was last laid out at, in points.
    sizes: HashMap<String, (f32, f32)>,
    inputs: Vec<(String, PageInput)>,
    /// Why a frame has no page, when nothing else on the canvas says so.
    notes: HashMap<String, String>,
}

/// One canvas's live pages, shared by its nodes and the host that runs the pages.
#[derive(Clone, Default)]
pub struct LivePages(Rc<RefCell<Pages>>);

impl LivePages {
    /// Shows `surface` in `frame_id`'s page box.
    pub fn attach(&self, frame_id: &str, surface: NativeSurface) {
        let mut pages = self.0.borrow_mut();
        pages.notes.remove(frame_id);
        pages.surfaces.insert(frame_id.to_owned(), surface);
    }

    /// Shows `note` where `frame_id`'s page would be, or takes it away.
    pub fn say(&self, frame_id: &str, note: Option<String>) {
        let mut pages = self.0.borrow_mut();
        match note {
            Some(note) => pages.notes.insert(frame_id.to_owned(), note),
            None => pages.notes.remove(frame_id),
        };
    }

    /// What [`LivePages::say`] shows for `frame_id`.
    pub fn note(&self, frame_id: &str) -> Option<String> {
        self.0.borrow().notes.get(frame_id).cloned()
    }

    /// `frame_id` has no page any more.
    pub fn detach(&self, frame_id: &str) {
        let mut pages = self.0.borrow_mut();
        pages.surfaces.remove(frame_id);
        pages.inputs.retain(|(id, _)| id != frame_id);
    }

    /// Whether a page draws in `frame_id`.
    pub fn attached(&self, frame_id: &str) -> bool {
        self.0.borrow().surfaces.contains_key(frame_id)
    }

    /// How large `frame_id`'s page box is on screen, in points.
    pub fn size(&self, frame_id: &str) -> Option<(f32, f32)> {
        self.0.borrow().sizes.get(frame_id).copied()
    }

    /// Takes what the person did since the last call, oldest first.
    pub fn take_inputs(&self) -> Vec<(String, PageInput)> {
        std::mem::take(&mut self.0.borrow_mut().inputs)
    }

    fn push(&self, frame_id: &str, input: PageInput, tx: &mut Tx) {
        let mut pages = self.0.borrow_mut();
        if !pages.surfaces.contains_key(frame_id) {
            return;
        }
        // Only the newest position matters, as a browser coalesces pointer moves.
        if matches!(input, PageInput::Move { .. })
            && let Some((id, last @ PageInput::Move { .. })) = pages.inputs.last_mut()
            && id == frame_id
        {
            *last = input;
        } else {
            pages.inputs.push((frame_id.to_owned(), input));
        }
        tx.wake_after(Duration::from_millis(1));
        tx.live_only();
    }

    /// Draws `frame_id`'s page in `page`, the node's `<iframe>` element. An entered page
    /// (`interactive`) also takes the pointer, the wheel and the keys.
    pub fn draw<S: 'static>(&self, page: El, frame_id: &str, interactive: bool, p: &Pal, t: &Type) -> El {
        let (pages, id) = (self.clone(), frame_id.to_owned());
        let mut page = page.on_layout_tx(move |_: &mut S, [_, _, w, h], tx| {
            if w >= 1.0 && h >= 1.0 {
                let previous = pages.0.borrow_mut().sizes.insert(id.clone(), (w, h));
                if previous.is_none() {
                    tx.wake_after(Duration::from_millis(1));
                }
            }
            tx.live_only();
        });
        let surface = self.0.borrow().surfaces.get(frame_id).cloned();
        let Some(surface) = surface else {
            let Some(note) = self.note(frame_id) else { return page };
            let note = rune::text(note).role("status").font(t.small).color(p.text2).wrap();
            return page.px(space::S4).items_center().justify_center().child(note);
        };
        page = page.native_surface(&surface, SurfaceFit::Fill);
        if !interactive {
            return page;
        }
        let share = |at: f32, of: f32| if of > 0.0 { at / of } else { 0.0 };
        let handle = || (self.clone(), frame_id.to_owned());
        let ((moves, m_id), (drags, d_id), (wheels, w_id)) = (handle(), handle(), handle());
        let ((keys, k_id), (key_ups, u_id)) = (handle(), handle());
        page.on_pointer_move_local(move |_: &mut S, p: PointerEvent, tx| {
            moves.push(&m_id, PageInput::Move { x: share(p.x, p.w), y: share(p.y, p.h) }, tx);
        })
        .on_drag(move |_: &mut S, d: &mut Drag, tx| {
            let press = PageInput::Press { phase: d.phase, x: share(d.x, d.w), y: share(d.y, d.h), clicks: d.clicks };
            drags.push(&d_id, press, tx);
        })
        .on_wheel(move |_: &mut S, w: WheelEvent, tx| {
            let (width, height) = wheels.size(&w_id).unwrap_or_default();
            let (x, y) = (share(w.x, width), share(w.y, height));
            wheels.push(&w_id, PageInput::Wheel { x, y, dx: w.dx, dy: w.dy, mods: w.mods }, tx);
            true
        })
        .on_key(move |_: &mut S, ev: &KeyEvent, tx| {
            // The page has the keyboard, as a focused iframe does: the canvas hears none of it,
            // and the page's bridge reports an Escape the page itself did not use.
            keys.push(&k_id, PageInput::Key { key: ev.key.clone(), mods: ev.mods, down: true }, tx);
            true
        })
        .on_key_up(move |_: &mut S, ev: &KeyEvent, tx| {
            key_ups.push(&u_id, PageInput::Key { key: ev.key.clone(), mods: ev.mods, down: false }, tx);
            true
        })
    }
}
