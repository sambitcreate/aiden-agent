//! The sidebar split (TS `SplitView` in `renderer/components/ui.tsx`, `use-resize-handle.ts`,
//! `compact-sidebar-focus.ts`): width 272 by default within 236–340, keyboard resize steps, and a
//! compact overlay below a 700 px viewport.

/// Default sidebar width.
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 272.0;
/// Narrowest sidebar.
pub const SIDEBAR_MIN_WIDTH: f32 = 236.0;
/// Widest sidebar.
pub const SIDEBAR_MAX_WIDTH: f32 = 340.0;
/// Below this viewport width the sidebar overlays the content.
pub const COMPACT_VIEWPORT_WIDTH: f32 = 700.0;
/// Gap the compact sheet leaves on the right.
pub const COMPACT_SHEET_GUTTER: f32 = 56.0;
/// Arrow-key resize step.
pub const RESIZE_STEP: f32 = 16.0;
/// ⇧+arrow resize step.
pub const RESIZE_STEP_LARGE: f32 = 40.0;
/// `localStorage` key for the width.
pub const SIDEBAR_WIDTH_KEY: &str = "aiden-agent.sidebar-width";
/// `localStorage` key for the collapsed flag (`"1"`/`"0"`).
pub const SIDEBAR_COLLAPSED_KEY: &str = "aiden-agent.sidebar-collapsed";

/// `sidebarSize`: a split's default width and its range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebarLimits {
    /// Width before anything is saved.
    pub default: f32,
    /// Narrowest.
    pub min: f32,
    /// Widest.
    pub max: f32,
}

impl SidebarLimits {
    /// What the app's splits pass (`chat-layout.tsx`, `settings-view.tsx`): 272 within 236–340.
    pub const APP: Self = Self { default: SIDEBAR_DEFAULT_WIDTH, min: SIDEBAR_MIN_WIDTH, max: SIDEBAR_MAX_WIDTH };
    /// `SplitView`'s fallback without `sidebarSize` (`ui.tsx`): 260 within 220–340.
    pub const COMPONENT_DEFAULT: Self = Self { default: 260.0, min: 220.0, max: 340.0 };

    /// `width` within the range, or the default when it is not a number.
    #[must_use]
    pub fn clamp(&self, width: f32) -> f32 {
        if width.is_finite() { width.clamp(self.min, self.max) } else { self.default }
    }
}

/// A saved width, or the default when missing or out of range.
#[must_use]
pub fn parse_saved_width(raw: Option<&str>) -> f32 {
    parse_saved_width_in(raw, SidebarLimits::APP)
}

/// [`parse_saved_width`] against a split's own limits.
#[must_use]
pub fn parse_saved_width_in(raw: Option<&str>, limits: SidebarLimits) -> f32 {
    raw.and_then(|r| r.trim().parse::<f32>().ok())
        .filter(|w| w.is_finite() && (limits.min..=limits.max).contains(w))
        .unwrap_or(limits.default)
}

/// Divider keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DividerKey {
    /// ←.
    Left,
    /// →.
    Right,
    /// Home: narrowest.
    Home,
    /// End: widest.
    End,
    /// ↩: collapse.
    Enter,
}

/// Split events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SplitEvent {
    /// ⌘B or the toggle button.
    Toggle,
    /// Set collapsed explicitly.
    SetCollapsed(bool),
    /// Live drag to a width (not persisted).
    Resize(f32),
    /// Drag ended at a width (persisted).
    Commit(f32),
    /// A divider key, with ⇧ held or not.
    Key(DividerKey, bool),
    /// The viewport width changed.
    Viewport(f32),
    /// An app modal opened or closed over the content.
    ContentModal(bool),
    /// Escape (closes the compact sheet).
    Escape,
}

/// Split effects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SplitEffect {
    /// Persist the collapsed flag.
    PersistCollapsed(bool),
    /// Persist the width.
    PersistWidth(f32),
    /// Focus the sidebar toggle (after ↩ collapses).
    FocusToggle,
    /// Focus the compact sheet's first control.
    FocusFirstControl,
    /// Restore focus to where it was before the compact sheet opened.
    RestoreFocus,
}

/// TS `SplitView` state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitState {
    /// Collapsed (in compact mode: the sheet is closed).
    pub collapsed: bool,
    /// Sidebar width.
    pub width: f32,
    /// Window content width.
    pub viewport_width: f32,
    /// An app modal covers the content.
    pub content_modal_open: bool,
    /// The split's default width and range.
    pub limits: SidebarLimits,
}

impl SplitState {
    /// A split restored from storage, with the app's limits ([`SidebarLimits::APP`]).
    #[must_use]
    pub fn new(collapsed: bool, width: f32, viewport_width: f32) -> Self {
        Self::with_limits(SidebarLimits::APP, collapsed, width, viewport_width)
    }

    /// A split restored from storage, within `limits`.
    #[must_use]
    pub fn with_limits(limits: SidebarLimits, collapsed: bool, width: f32, viewport_width: f32) -> Self {
        let mut state = Self { collapsed, width: limits.default, viewport_width, content_modal_open: false, limits };
        state.width = state.clamp(width);
        if state.compact() {
            state.collapsed = true;
        }
        state
    }

    fn clamp(&self, width: f32) -> f32 {
        self.limits.clamp(width)
    }

    /// Viewport below 700 px.
    #[must_use]
    pub fn compact(&self) -> bool {
        self.viewport_width < COMPACT_VIEWPORT_WIDTH
    }

    /// The compact sheet is open.
    #[must_use]
    pub fn compact_open(&self) -> bool {
        self.compact() && !self.collapsed
    }

    /// The width the sidebar draws at.
    #[must_use]
    pub fn rendered_width(&self) -> f32 {
        if self.compact() { self.width.min((self.viewport_width - COMPACT_SHEET_GUTTER).max(0.0)) } else { self.width }
    }

    /// The width the sidebar takes from the content (0 when collapsed or overlaying).
    #[must_use]
    pub fn reserved_width(&self) -> f32 {
        if self.compact() || self.collapsed { 0.0 } else { self.width }
    }

    /// Whether the divider is shown.
    #[must_use]
    pub fn divider_visible(&self) -> bool {
        !self.collapsed && !self.compact() && !self.content_modal_open
    }

    fn interactive_compact(&self) -> bool {
        self.compact() && !self.collapsed && !self.content_modal_open
    }

    /// Apply an event.
    pub fn step(&mut self, event: SplitEvent) -> Vec<SplitEffect> {
        let before = *self;
        let mut effects = Vec::new();
        match event {
            SplitEvent::Toggle => self.set_collapsed(!self.collapsed, &mut effects),
            SplitEvent::SetCollapsed(collapsed) => self.set_collapsed(collapsed, &mut effects),
            SplitEvent::Resize(width) => self.width = self.clamp(width),
            SplitEvent::Commit(width) => {
                self.width = self.clamp(width);
                effects.push(SplitEffect::PersistWidth(self.width));
            }
            SplitEvent::Key(key, shift) => {
                if !self.divider_visible() {
                    return effects;
                }
                let step = if shift { RESIZE_STEP_LARGE } else { RESIZE_STEP };
                let width = match key {
                    DividerKey::Left => self.width - step,
                    DividerKey::Right => self.width + step,
                    DividerKey::Home => self.limits.min,
                    DividerKey::End => self.limits.max,
                    DividerKey::Enter => {
                        self.set_collapsed(true, &mut effects);
                        effects.push(SplitEffect::FocusToggle);
                        return effects;
                    }
                };
                self.width = self.clamp(width);
                effects.push(SplitEffect::PersistWidth(self.width));
            }
            SplitEvent::Viewport(width) => {
                let was_compact = self.compact();
                self.viewport_width = width;
                if self.compact() && !was_compact {
                    // Entering compact mode collapses without persisting the person's choice.
                    self.collapsed = true;
                }
            }
            SplitEvent::ContentModal(open) => self.content_modal_open = open,
            SplitEvent::Escape => {
                if self.compact_open() {
                    self.collapsed = true;
                }
            }
        }
        if before.interactive_compact() && !self.interactive_compact() && self.collapsed && before.compact() {
            effects.push(SplitEffect::RestoreFocus);
        }
        if let Some(intent) = compact_sidebar_auto_focus_intent(&before, self)
            && intent == CompactFocusIntent::FirstControl
        {
            effects.push(SplitEffect::FocusFirstControl);
        }
        effects
    }

    fn set_collapsed(&mut self, collapsed: bool, effects: &mut Vec<SplitEffect>) {
        if self.collapsed == collapsed {
            return;
        }
        self.collapsed = collapsed;
        if !self.compact() {
            effects.push(SplitEffect::PersistCollapsed(collapsed));
        }
    }
}

/// TS `CompactSidebarAutoFocusIntent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactFocusIntent {
    /// Focus the first control (the person opened it).
    FirstControl,
    /// Keep the modal's restoration target.
    PreserveCurrent,
}

/// TS `compactSidebarAutoFocusIntent`.
#[must_use]
pub fn compact_sidebar_auto_focus_intent(previous: &SplitState, next: &SplitState) -> Option<CompactFocusIntent> {
    if !next.interactive_compact() || previous.interactive_compact() {
        return None;
    }
    let resumes = previous.compact() && !previous.collapsed && previous.content_modal_open;
    Some(if resumes { CompactFocusIntent::PreserveCurrent } else { CompactFocusIntent::FirstControl })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_clamped_and_keys_step_by_16_or_40() {
        let mut split = SplitState::new(false, 500.0, 1280.0);
        assert_eq!(split.width, SIDEBAR_MAX_WIDTH);
        split = SplitState::new(false, SIDEBAR_DEFAULT_WIDTH, 1280.0);
        assert_eq!(split.step(SplitEvent::Key(DividerKey::Left, false)), [SplitEffect::PersistWidth(256.0)]);
        split.step(SplitEvent::Key(DividerKey::Left, true));
        assert_eq!(split.width, SIDEBAR_MIN_WIDTH);
        split.step(SplitEvent::Key(DividerKey::End, false));
        assert_eq!(split.width, SIDEBAR_MAX_WIDTH);
        assert_eq!(
            split.step(SplitEvent::Key(DividerKey::Enter, false)),
            [SplitEffect::PersistCollapsed(true), SplitEffect::FocusToggle]
        );
        assert_eq!(parse_saved_width(Some("900")), SIDEBAR_DEFAULT_WIDTH);
        assert_eq!(parse_saved_width(Some("300")), 300.0);
        assert_eq!(parse_saved_width(None), SIDEBAR_DEFAULT_WIDTH);
    }

    /// rust: a split keeps to its own limits (the component fallback 260 within 220-340).
    #[test]
    fn a_split_keeps_to_its_own_limits() {
        let mut split = SplitState::with_limits(SidebarLimits::COMPONENT_DEFAULT, false, f32::NAN, 1280.0);
        assert_eq!(split.width, 260.0);
        split.step(SplitEvent::Key(DividerKey::Home, false));
        assert_eq!(split.width, 220.0);
        assert_eq!(parse_saved_width_in(Some("225"), SidebarLimits::COMPONENT_DEFAULT), 225.0);
        assert_eq!(parse_saved_width(Some("225")), SIDEBAR_DEFAULT_WIDTH, "below the app's 236");
    }

    #[test]
    fn compact_mode_collapses_on_entry_overlays_and_focuses_once() {
        let mut split = SplitState::new(false, 300.0, 1280.0);
        assert_eq!(split.reserved_width(), 300.0);
        split.step(SplitEvent::Viewport(600.0));
        assert!(split.compact() && split.collapsed && !split.divider_visible());
        assert_eq!(split.step(SplitEvent::Toggle), [SplitEffect::FocusFirstControl], "no persistence in compact mode");
        assert_eq!((split.rendered_width(), split.reserved_width()), (300.0, 0.0));
        split.step(SplitEvent::Viewport(320.0));
        assert_eq!(split.rendered_width(), 264.0);
        // A modal covering the open sheet hands focus back to its own target on close.
        split.step(SplitEvent::ContentModal(true));
        assert_eq!(split.step(SplitEvent::ContentModal(false)), []);
        assert_eq!(split.step(SplitEvent::Escape), [SplitEffect::RestoreFocus]);
        assert!(!split.compact_open());
    }
}
