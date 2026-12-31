//! What the host mounts inside a Bot composer: the slash menu and the sent-message history.

use std::path::PathBuf;
use std::rc::Rc;

use aiden_kernel::composer_keys::{ComposerKeyAction, ComposerKeys, ComposerPress, insert_newline};
use rune::{El, InputCause, Key, KeyEvent, TextEdit, Tx};

/// Composer key hook run before the composer's own keys; `true` means it consumed the key.
pub type ComposerKeyPreview<S> = Rc<dyn Fn(&mut S, &KeyEvent, &mut Tx) -> bool>;

/// Files a person brings to the message box without the file dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotIncomingFiles<'a> {
    /// Dropped on the composer.
    Dropped(&'a [PathBuf]),
    /// Pasted into the box: copied files, or a copied picture as PNG bytes.
    Pasted { files: &'a [PathBuf], picture: Option<&'a [u8]> },
}

/// Takes the files that were dropped or pasted.
pub type IncomingFiles<S> = Rc<dyn Fn(&mut S, BotIncomingFiles<'_>)>;

/// Whether this press is an approval card's: ⌘↩ allows once (`true`), ⌘⌫ denies (`false`); with Ctrl
/// elsewhere, which Rune reports as `cmd` too. Never Ctrl on a Mac, nor both keys at once
/// (`approvalShortcutForKey`).
pub(crate) fn approval_key(ev: &KeyEvent) -> Option<bool> {
    if !ev.mods.cmd || (ev.mods.ctrl && ev.mods.logo) || ev.mods.alt || ev.mods.shift {
        return None;
    }
    match ev.key {
        Key::Enter => Some(true),
        Key::Backspace => Some(false),
        _ => None,
    }
}

/// The approval card on show when ⌘↩ and ⌘⌫ were bound to it, and which of the two answer it.
#[derive(Debug, Clone)]
pub(crate) struct ApprovalKeys {
    pub(crate) wait_id: String,
    pub(crate) allow: bool,
    pub(crate) deny: bool,
}

impl ApprovalKeys {
    /// The answer a key gives to this card.
    pub(crate) fn answer(&self, ev: &KeyEvent) -> Option<(String, bool)> {
        let allow = approval_key(ev)?;
        (if allow { self.allow } else { self.deny }).then(|| (self.wait_id.clone(), allow))
    }
}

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
    /// Takes pasted and dropped files; without it a paste is plain text only.
    pub on_files: Option<IncomingFiles<S>>,
    /// Small pictures of the attached files, in their order; `None` for one that is no picture.
    pub thumbnails: Vec<Option<rune::Image>>,
    /// The keys that send and break the line, as the person set them.
    pub keys: ComposerKeys,
}

impl<S> Default for BotComposerExtras<S> {
    fn default() -> Self {
        Self {
            palette: None,
            on_key_preview: None,
            on_blur: None,
            on_width: None,
            active_option: None,
            on_files: None,
            thumbnails: Vec::new(),
            keys: ComposerKeys::default(),
        }
    }
}

impl<S: 'static> BotComposerExtras<S> {
    /// Puts the person's keys on the message box: either send key runs `send`, and `changed` hears a
    /// line break as it hears typing.
    pub(crate) fn send_on_keys(
        &self,
        input: El,
        edit: impl Fn(&mut S) -> &mut TextEdit + 'static,
        changed: impl Fn(&mut S, Option<InputCause>) + 'static,
        send: impl Fn(&mut S) + 'static,
    ) -> El {
        let changed = Rc::new(changed);
        let typed = Rc::clone(&changed);
        let run = Rc::new(move |s: &mut S, press: ComposerPress| {
            match press {
                ComposerPress::Pass => return false,
                ComposerPress::Unclaimed | ComposerPress::Repeat => {}
                // A Bot takes one kind of follow-up, so both send keys do the same.
                ComposerPress::Act(ComposerKeyAction::Submit | ComposerKeyAction::SubmitAlternate) => send(s),
                ComposerPress::Act(ComposerKeyAction::Newline) => {
                    insert_newline(edit(s));
                    changed(s, Some(InputCause::LineBreak));
                }
            }
            true
        });
        let (keys, plain) = (self.keys.clone(), self.keys.plain_return());
        let on_key = Rc::clone(&run);
        input
            .on_input_change(move |s: &mut S, tx: &mut Tx| typed(s, tx.input_cause()))
            .on_input_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| on_key(s, keys.press(ev, tx)))
            .on_submit(move |s: &mut S, _tx: &mut Tx| {
                let _ = run(s, plain);
            })
    }

    /// Puts the hooks on the message box. `own` holds the composer's own early keys, tried after
    /// the host's.
    pub(crate) fn attach(&self, input: El, own: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static) -> El {
        let host = self.on_key_preview.clone();
        let mut input = input.on_key_preview(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            host.as_ref().is_some_and(|on_key| on_key(s, ev, tx)) || own(s, ev, tx)
        });
        if let Some(on_blur) = self.on_blur.clone() {
            input = input.on_focus_change(move |s: &mut S, focused: bool, _tx: &mut Tx| {
                if !focused {
                    on_blur(s, ());
                }
            });
        }
        if let Some(on_files) = self.on_files.clone() {
            input = input.on_input_paste(move |s: &mut S, clip, _tx| {
                let picture = clip.image().map(|image| image.png());
                if picture.is_none() && clip.files().is_empty() {
                    return false;
                }
                on_files(s, BotIncomingFiles::Pasted { files: clip.files(), picture });
                // Words copied with the files still go in the box.
                clip.text().is_empty()
            });
        }
        if let Some((list, option)) = &self.active_option {
            input = input.controls(list.clone()).active_descendant(option.clone());
        }
        input
    }

    /// Puts the hooks on the composer's card: it reports its width and takes dropped files.
    pub(crate) fn mount_card(&self, card: El) -> El {
        let card = match self.on_files.clone() {
            Some(on_files) => card.on_drop_files(move |s: &mut S, paths: &[PathBuf], _tx: &mut Tx| {
                on_files(s, BotIncomingFiles::Dropped(paths));
            }),
            None => card,
        };
        match self.on_width.clone() {
            Some(on_width) => card.on_layout(move |s: &mut S, rect: [f32; 4]| on_width(s, rect[2])),
            None => card,
        }
    }
}
