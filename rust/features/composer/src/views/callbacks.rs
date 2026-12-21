//! The composer's callback edge: steps the app hands to Rune by name (`on_press(submit)`), typed
//! by the host. Each one only passes the host on to the `dyn` step it is named after.

use rune::Tx;

use crate::ComposerHost;

/// Opens the workspace picker. A blocked or busy draft stays closed.
pub fn open_picker<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    super::picker::open_picker(h, tx);
}

/// Attach: opens the file dialog when another attachment can be taken.
pub fn request_attach<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    super::shell::request_attach(h, tx);
}

/// Sends the draft, or answers what the composer is asking.
pub fn submit<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    super::shell::submit(h, tx);
}

/// Shows the pending question and moves focus to its answers.
pub fn present_question<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    super::question::present_question(h, tx);
}
