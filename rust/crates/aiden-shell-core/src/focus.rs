//! Focus regions F6 and ⇧F6 visit (TS `renderer/lib/focus-regions.ts`, `keyboard-regions.tsx`).

/// TS `FocusRegion`, in visiting order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusRegion {
    /// The sidebar's current row.
    Sidebar,
    /// The conversation.
    Chat,
    /// The composer.
    Composer,
    /// The open side panel.
    Panel,
}

/// TS `FOCUS_REGIONS`.
pub const FOCUS_REGIONS: [FocusRegion; 4] =
    [FocusRegion::Sidebar, FocusRegion::Chat, FocusRegion::Composer, FocusRegion::Panel];

/// TS `cycleFocusRegion`: the next (or previous) visible region after `current`. From outside
/// every region, F6 starts at the first and ⇧F6 at the last. `None` when nothing else is visible,
/// or while a menu or dialog is open.
#[must_use]
pub fn cycle_focus_region(
    current: Option<FocusRegion>,
    visible: impl Fn(FocusRegion) -> bool,
    backwards: bool,
    menu_or_dialog_open: bool,
) -> Option<FocusRegion> {
    if menu_or_dialog_open {
        return None;
    }
    let count = FOCUS_REGIONS.len() as isize;
    let direction: isize = if backwards { -1 } else { 1 };
    let mut index = match current.and_then(|c| FOCUS_REGIONS.iter().position(|r| *r == c)) {
        Some(position) => position as isize,
        None if backwards => count,
        None => -1,
    };
    for _ in 0..count {
        index = (index + direction + count) % count;
        let region = FOCUS_REGIONS[index as usize];
        if Some(region) != current && visible(region) {
            return Some(region);
        }
    }
    None
}

/// The toast shown when a ⌘K focus command has no target (TS `keyboard-regions.tsx`).
#[must_use]
pub const fn missing_region_message(region: FocusRegion) -> Option<&'static str> {
    match region {
        FocusRegion::Sidebar => Some("Show the sidebar first (⌘B)."),
        FocusRegion::Chat => Some("There’s no conversation on this page."),
        FocusRegion::Panel => Some("No side panel is open."),
        FocusRegion::Composer => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f6_cycles_visible_regions_and_skips_hidden_ones() {
        let all = |_: FocusRegion| true;
        assert_eq!(cycle_focus_region(None, all, false, false), Some(FocusRegion::Sidebar));
        assert_eq!(cycle_focus_region(None, all, true, false), Some(FocusRegion::Panel));
        assert_eq!(cycle_focus_region(Some(FocusRegion::Panel), all, false, false), Some(FocusRegion::Sidebar));
        let no_panel = |r: FocusRegion| r != FocusRegion::Panel;
        assert_eq!(cycle_focus_region(Some(FocusRegion::Composer), no_panel, false, false), Some(FocusRegion::Sidebar));
        assert_eq!(cycle_focus_region(Some(FocusRegion::Sidebar), no_panel, true, false), Some(FocusRegion::Composer));
        assert_eq!(cycle_focus_region(Some(FocusRegion::Chat), |r| r == FocusRegion::Chat, false, false), None);
        assert_eq!(cycle_focus_region(Some(FocusRegion::Chat), all, false, true), None);
    }
}
