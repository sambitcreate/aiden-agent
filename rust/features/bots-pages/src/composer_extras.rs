//! What the host mounts inside a Bot composer: the slash menu and the sent-message history.

use std::rc::Rc;

use rune::{El, KeyEvent, Tx};

/// Composer key hook run before the composer's own keys; `true` means it consumed the key.
pub type ComposerKeyPreview<S> = Rc<dyn Fn(&mut S, &KeyEvent, &mut Tx) -> bool>;

/// Optional composer extras mounted by the host inside the Bot composer.
pub struct BotComposerExtras<S> {
    /// Content drawn just above the composer input.
    pub palette: Option<El>,
    /// Key handler run before the composer's own keys; returns `true` when it consumed the key.
    pub on_key_preview: Option<ComposerKeyPreview<S>>,
    /// Run when the message box loses the keyboard.
    pub on_blur: Option<crate::ActionCallback<S, ()>>,
    /// Told the composer's width when it is laid out.
    pub on_width: Option<crate::ActionCallback<S, f32>>,
    /// The open list's key and its highlighted row's key (`aria-controls` and
    /// `aria-activedescendant`).
    pub active_option: Option<(String, String)>,
}

impl<S> Default for BotComposerExtras<S> {
    fn default() -> Self {
        Self { palette: None, on_key_preview: None, on_blur: None, on_width: None, active_option: None }
    }
}

impl<S: 'static> BotComposerExtras<S> {
    /// Puts the hooks on the message box. `own` holds the composer's own early keys, tried after
    /// the host's.
    pub(crate) fn attach(&self, input: El, own: impl Fn(&mut S, &KeyEvent) -> bool + 'static) -> El {
        let host = self.on_key_preview.clone();
        let mut input = input.on_key_preview(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            host.as_ref().is_some_and(|on_key| on_key(s, ev, tx)) || own(s, ev)
        });
        if let Some(on_blur) = self.on_blur.clone() {
            input = input.on_focus_change(move |s: &mut S, focused: bool, _tx: &mut Tx| {
                if !focused {
                    on_blur(s, ());
                }
            });
        }
        if let Some((list, option)) = &self.active_option {
            input = input.controls(list.clone()).active_descendant(option.clone());
        }
        input
    }

    /// Reports the width of the composer's card.
    pub(crate) fn measure(&self, card: El) -> El {
        match self.on_width.clone() {
            Some(on_width) => card.on_layout(move |s: &mut S, rect: [f32; 4]| on_width(s, rect[2])),
            None => card,
        }
    }
}
