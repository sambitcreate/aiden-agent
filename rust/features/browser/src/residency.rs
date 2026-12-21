//! What this window is doing with a browser page that the browser service cannot see: the tabs it
//! must not freeze or close behind the window's back ([`aiden_browser::residency`]).

use aiden_browser::residency::ResidencyBlocker;

use crate::host::BrowserUiState;

/// The tabs `ui` works on: the annotation editor's page, the page whose annotation picker waits for
/// a click, and `grabbing`, the tab of a running Element Grab.
pub fn held_tabs(ui: &BrowserUiState, grabbing: Option<&str>) -> Vec<(String, ResidencyBlocker)> {
    let editor = ui.annotation.as_ref().map(|editor| editor.tab_id.as_str());
    let mut tabs: Vec<&str> = [editor, ui.annotation_picking.as_deref(), grabbing].into_iter().flatten().collect();
    tabs.sort_unstable();
    tabs.dedup();
    tabs.into_iter().map(|tab| (tab.to_owned(), ResidencyBlocker::PageTool)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_with_no_page_tool_holds_no_tab() {
        assert!(held_tabs(&BrowserUiState::default(), None).is_empty());
    }

    #[test]
    fn the_annotation_picker_and_element_grab_hold_their_tabs_once() {
        let ui = BrowserUiState { annotation_picking: Some("b".to_owned()), ..BrowserUiState::default() };
        let held = |tab: &str| (tab.to_owned(), ResidencyBlocker::PageTool);
        assert_eq!(held_tabs(&ui, Some("a")), [held("a"), held("b")]);
        assert_eq!(held_tabs(&ui, Some("b")), [held("b")]);
    }
}
