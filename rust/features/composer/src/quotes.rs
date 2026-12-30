//! Quotes in the composer's draft (`composer.tsx` `receiveQuote`, `removeQuote`).

use aiden_composer_core::text_quotes::{QuoteAdded, TextQuoteInput, add_text_quote};

use crate::ComposerState;
use crate::grab::GrabReceipt;

/// `receiveQuote`: adds a quote to the next message as `id`. `available` is whether the message box
/// takes anything now. A quote is something to write about, so the keyboard goes to the message box.
pub fn receive_quote(state: &mut ComposerState, input: TextQuoteInput, id: &str, available: bool) -> GrabReceipt {
    let refused = GrabReceipt { delivered: false, status: None, toast: None, focus: false };
    if !available || state.sending {
        return refused;
    }
    let label = input.source.label();
    let (status, toast) = match add_text_quote(&mut state.chips.quotes, input, id) {
        Ok(QuoteAdded::New(quote)) => {
            state.client_send_blocked_reason = None;
            let kind = if quote.truncated { "truncated quote" } else { "quote" };
            (format!("Added {kind} from {label} to this message."), None)
        }
        Ok(QuoteAdded::Duplicate(_)) => (format!("Quote from {label} is already attached."), None),
        Err(refusal) => match refusal.message() {
            Some(message) => (message.clone(), Some(message)),
            None => return refused,
        },
    };
    state.grabbed_status = Some(status.clone());
    let focus = toast.is_none();
    GrabReceipt { delivered: true, status: Some(status), toast, focus }
}

/// `removeQuote`.
pub fn remove_quote(state: &mut ComposerState, id: &str) -> bool {
    let Some(index) = state.chips.quotes.iter().position(|quote| quote.id == id) else {
        return false;
    };
    state.chips.quotes.remove(index);
    state.client_send_blocked_reason = None;
    state.grabbed_status = Some("Removed quote.".to_owned());
    true
}
