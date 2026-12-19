//! `aiden-design:`, the scheme design canvas file pages are served on
//! (`LOCAL_CONTENT_PRIVILEGES` in `custom-schemes-core.ts`: standard and secure, no fetch, no
//! CORS). Chromium needs it registered the same way in every process, before any page exists.

use cef::{CefString, ImplSchemeRegistrar, SchemeOptions, SchemeRegistrar};

pub fn register(registrar: Option<&mut SchemeRegistrar>) {
    let Some(registrar) = registrar else { return };
    let options = [SchemeOptions::STANDARD, SchemeOptions::SECURE]
        .iter()
        .fold(0, |bits, option| bits | (*option.as_ref() as i32));
    registrar.add_custom_scheme(Some(&CefString::from("aiden-design")), options);
}
