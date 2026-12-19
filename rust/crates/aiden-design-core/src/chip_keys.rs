//! Zero-import string key helpers (`renderer/shared/design-canvas/chip-keys.ts`).

/// Split a route into its normalized path (trailing slashes stripped except `/`) and query/hash.
pub fn page_path(route: &str) -> (String, String) {
    let cut = route.find(['?', '#']);
    let mut page = match cut {
        Some(idx) => &route[..idx],
        None => route,
    };
    while page.len() > 1 && page.ends_with('/') {
        page = &page[..page.len() - 1];
    }
    let query = match cut {
        Some(idx) => &route[idx..],
        None => "",
    };
    (page.to_owned(), query.to_owned())
}

/// NUL-delimited identity key for a design token drift entry.
pub fn drift_key(token: &str, css_var: &str, design_value: &str, live_value: &str) -> String {
    format!("{token}\0{css_var}\0{design_value}\0{live_value}")
}
