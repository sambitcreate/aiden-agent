//! Declarative priority-ordered banner stack above chat composers
//! (`renderer/components/composer-banner-stack.tsx`, `composer-banner.tsx`).
//!
//! Slots are ordered top-to-bottom by [`BannerGroup`] (`Environment` → `Status` → `Attention`)
//! regardless of insertion order. In `Attached` layout, consecutive [`ComposerBanner`] surfaces
//! join edge to edge with a 1 px hairline separator and shared outer corner radii; in `Detached`
//! layout (floating/modal windows like Quick Chat), each banner renders as a standalone elevated
//! card with vertical gap.
//!
//! When `exclusive_prompt` is active (e.g. an open questionnaire replacing the composer),
//! `Environment` and `Status` slots are suppressed unless marked `keep_during_exclusive_prompt`,
//! while `Attention` slots remain visible unless marked `suppress_during_exclusive_prompt`.
//!
//! port-of: renderer/components/composer-banner-stack.test.tsx

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use rune::{El, Key, Transition, Tx, col, el, icon, row, text};

use crate::components::button::{Button, Size, Variant};
use crate::focus::FocusExt;
use crate::motion::Motion;
use crate::pal::{Pal, Tone};
use crate::typo::Type;

/// Fixed top-to-bottom priority order for composer banners (`COMPOSER_BANNER_GROUPS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BannerGroup {
    /// Workspace, host availability, spending, or onboarding conditions (top).
    Environment,
    /// Session progress, side questions, expiry/recovery notices, consent prompts (middle).
    Status,
    /// Pending approvals, interactive handoffs, and composer-adjacent attention cards (bottom).
    Attention,
}

impl BannerGroup {
    /// All groups in top-to-bottom priority order.
    pub const ALL: [BannerGroup; 3] = [Self::Environment, Self::Status, Self::Attention];

    /// Wire/DOM identifier matching `data-banner-group`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Status => "status",
            Self::Attention => "attention",
        }
    }
}

/// Visual presentation of banners within a [`BannerStack`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BannerSurface {
    /// Docked above an inline composer: consecutive banners join edge-to-edge.
    #[default]
    Attached,
    /// Standalone cards with elevation and spacing (e.g. Quick Chat modal).
    Detached,
}

impl BannerSurface {
    /// Wire/DOM identifier matching `data-layout` / `data-surface`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attached => "attached",
            Self::Detached => "detached",
        }
    }
}

/// Semantic tone of a [`ComposerBanner`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BannerTone {
    #[default]
    Neutral,
    Info,
    Warning,
    Error,
    Success,
}

impl BannerTone {
    /// Default ARIA role derived from tone (`alert` for error/warning, `status` otherwise).
    #[must_use]
    pub const fn default_role(self) -> &'static str {
        match self {
            Self::Warning | Self::Error => "alert",
            Self::Neutral | Self::Info | Self::Success => "status",
        }
    }

    /// Background fill token for this tone.
    #[must_use]
    pub fn surface_color(self, p: &Pal) -> rune::Color {
        match self {
            Self::Neutral => p.well,
            Self::Info => p.status(Tone::Accent).surface,
            Self::Warning => p.status(Tone::Warning).surface,
            Self::Error => p.status(Tone::Red).surface,
            Self::Success => p.status(Tone::Green).surface,
        }
    }

    /// Icon tint token for this tone.
    #[must_use]
    pub fn icon_color(self, p: &Pal) -> rune::Color {
        match self {
            Self::Neutral => p.text2,
            Self::Info => p.status(Tone::Accent).ink,
            Self::Warning => p.status(Tone::Warning).ink,
            Self::Error => p.status(Tone::Red).ink,
            Self::Success => p.status(Tone::Green).ink,
        }
    }
}

/// Minimum height reserved for an `Attention` slot so short viewports crop lower-priority
/// `Environment` and `Status` banners top-first before squeezing approvals.
pub const ATTENTION_MIN_HEIGHT_FLOOR: f32 = 176.0;

/// Builder for a composable notice surface rendered inside a [`BannerStack`].
pub struct ComposerBanner {
    key: String,
    tone: BannerTone,
    role: Option<&'static str>,
    label: Option<String>,
    icon: Option<&'static aiden_icons::Icon>,
    title: Option<String>,
    body: Option<El>,
    actions: Option<El>,
    surface_override: Option<BannerSurface>,
}

impl ComposerBanner {
    /// Starts a neutral banner with element `key`.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            tone: BannerTone::Neutral,
            role: None,
            label: None,
            icon: None,
            title: None,
            body: None,
            actions: None,
            surface_override: None,
        }
    }

    /// The banner's element key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub fn tone(mut self, tone: BannerTone) -> Self {
        self.tone = tone;
        self
    }

    #[must_use]
    pub fn role(mut self, role: &'static str) -> Self {
        self.role = Some(role);
        self
    }

    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn icon(mut self, glyph: &'static aiden_icons::Icon) -> Self {
        self.icon = Some(glyph);
        self
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn body(mut self, body: El) -> Self {
        self.body = Some(body);
        self
    }

    #[must_use]
    pub fn actions(mut self, actions: El) -> Self {
        self.actions = Some(actions);
        self
    }

    #[must_use]
    pub fn surface(mut self, surface: BannerSurface) -> Self {
        self.surface_override = Some(surface);
        self
    }

    /// Renders the banner as a standalone surface (no edge joining).
    #[must_use]
    pub fn build(self, surface: BannerSurface, reduced_motion: bool, p: &Pal, t: &Type) -> El {
        self.build_joined(surface, false, false, reduced_motion, p, t)
    }

    /// Renders the banner with edge-joining flags computed by [`BannerStack`].
    #[must_use]
    pub(crate) fn build_joined(
        self,
        inherited_surface: BannerSurface,
        join_top: bool,
        join_bottom: bool,
        reduced_motion: bool,
        p: &Pal,
        t: &Type,
    ) -> El {
        let surface = self.surface_override.unwrap_or(inherited_surface);
        let role = self.role.unwrap_or_else(|| self.tone.default_role());
        let r = RADII.card;
        let corners = match surface {
            BannerSurface::Detached => [r, r, r, r],
            BannerSurface::Attached => {
                let top = if join_top { 0.0 } else { r };
                let bot = if join_bottom { 0.0 } else { r };
                [top, top, bot, bot]
            }
        };

        let mut content = col().min_w(0.0).grow(1.0).shrink().gap(2.0);
        if let Some(title) = self.title {
            content = content.child(text(title).font(t.small_strong).color(p.text).wrap());
        }
        if let Some(body) = self.body {
            content = content.child(body);
        }

        let mut banner = row()
            .key(self.key)
            .role(role)
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_start()
            .gap(10.0)
            .px(12.0)
            .py(10.0)
            .corners(corners)
            .fill(self.tone.surface_color(p));

        if let Some(label) = self.label {
            banner = banner.label(label);
        }
        if surface == BannerSurface::Attached && join_top {
            banner = banner.border_sides([1.0, 0.0, 0.0, 0.0], p.separator);
        }
        if surface == BannerSurface::Detached {
            banner = p.apply_shadows(banner, p.elevation.control);
        }
        if !reduced_motion {
            let motion = Motion::new(false).small();
            banner = banner
                .transition(Transition::offset(0.0, 4.0).combined(Transition::opacity()))
                .transition_motion(motion, motion);
        }
        if let Some(glyph) = self.icon {
            banner = banner.child(icon(glyph, 16.0).color(self.tone.icon_color(p)).mt(2.0).a11y_hidden());
        }
        banner = banner.child(content);
        if let Some(actions) = self.actions {
            banner = banner.child(row().items_center().justify_end().flex_wrap().gap(6.0).child(actions));
        }
        banner
    }
}

/// Content carried by a [`BannerSlot`].
enum BannerSlotBody {
    /// A [`ComposerBanner`] managed by the stack (receives surface inheritance and edge-joining).
    Banner(Box<ComposerBanner>),
    /// Any custom interactive card or notice (`ApprovalCard`, `TodoPanel`, `BtwCard`, etc.).
    Custom(El),
}

/// Declarative slot inside a [`BannerStack`].
pub struct BannerSlot {
    key: String,
    group: BannerGroup,
    keep_during_exclusive_prompt: bool,
    suppress_during_exclusive_prompt: bool,
    body: BannerSlotBody,
}

impl BannerSlot {
    /// Wraps a custom interactive card or notice in `group`.
    pub fn custom(key: impl Into<String>, group: BannerGroup, content: El) -> Self {
        Self {
            key: key.into(),
            group,
            keep_during_exclusive_prompt: false,
            suppress_during_exclusive_prompt: false,
            body: BannerSlotBody::Custom(content),
        }
    }

    /// Wraps a [`ComposerBanner`] in `group`; consecutive attached banners join edge-to-edge.
    pub fn banner(group: BannerGroup, banner: ComposerBanner) -> Self {
        let key = banner.key.clone();
        Self {
            key,
            group,
            keep_during_exclusive_prompt: false,
            suppress_during_exclusive_prompt: false,
            body: BannerSlotBody::Banner(Box::new(banner)),
        }
    }

    /// Keep this slot mounted even when `exclusive_prompt` is active (`keepDuringExclusivePrompt`).
    #[must_use]
    pub fn keep_during_exclusive_prompt(mut self) -> Self {
        self.keep_during_exclusive_prompt = true;
        self
    }

    /// Suppress this slot when `exclusive_prompt` is active, even in [`BannerGroup::Attention`].
    #[must_use]
    pub fn suppress_during_exclusive_prompt(mut self) -> Self {
        self.suppress_during_exclusive_prompt = true;
        self
    }

    /// Whether this slot is suppressed under `exclusive_prompt`.
    #[must_use]
    pub fn is_suppressed(&self, exclusive_prompt: bool) -> bool {
        if !exclusive_prompt {
            return false;
        }
        if self.suppress_during_exclusive_prompt {
            return true;
        }
        if self.keep_during_exclusive_prompt {
            return false;
        }
        self.group != BannerGroup::Attention
    }

    fn is_attached_banner(&self, stack_layout: BannerSurface) -> bool {
        match &self.body {
            BannerSlotBody::Banner(b) => b.surface_override.unwrap_or(stack_layout) == BannerSurface::Attached,
            BannerSlotBody::Custom(_) => false,
        }
    }
}

/// Resolved ordering metadata produced by [`BannerStack::resolve_order`], useful for deterministic
/// unit tests without constructing a full view tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedBannerEntry {
    pub key: String,
    pub group: BannerGroup,
    pub join_top: bool,
    pub join_bottom: bool,
}

/// Priority-ordered stack of notices and interactive cards mounted above a composer.
///
/// Uses `justify_end` so short-window overflow crops lower-priority banners from the top
/// (`Environment` → `Status`) while keeping `Attention` cards anchored above the composer.
pub struct BannerStack {
    key: String,
    layout: BannerSurface,
    exclusive_prompt: bool,
    reduced_motion: bool,
    slots: Vec<BannerSlot>,
}

impl BannerStack {
    /// Starts an empty attached banner stack with element `key`.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            layout: BannerSurface::Attached,
            exclusive_prompt: false,
            reduced_motion: false,
            slots: Vec::new(),
        }
    }

    #[must_use]
    pub fn layout(mut self, layout: BannerSurface) -> Self {
        self.layout = layout;
        self
    }

    #[must_use]
    pub fn exclusive_prompt(mut self, active: bool) -> Self {
        self.exclusive_prompt = active;
        self
    }

    #[must_use]
    pub fn reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced_motion = reduced;
        self
    }

    #[must_use]
    pub fn slot(mut self, slot: BannerSlot) -> Self {
        self.slots.push(slot);
        self
    }

    #[must_use]
    pub fn maybe_slot(mut self, slot: Option<BannerSlot>) -> Self {
        if let Some(slot) = slot {
            self.slots.push(slot);
        }
        self
    }

    /// Resolves visible slots in fixed `Environment → Status → Attention` priority order with
    /// edge-joining flags, preserving relative order within each group.
    #[must_use]
    pub fn resolve_order(&self) -> Vec<ResolvedBannerEntry> {
        let mut ordered: Vec<&BannerSlot> = Vec::with_capacity(self.slots.len());
        for group in BannerGroup::ALL {
            for slot in &self.slots {
                if slot.group == group && !slot.is_suppressed(self.exclusive_prompt) {
                    ordered.push(slot);
                }
            }
        }
        let attached: Vec<bool> = ordered.iter().map(|s| s.is_attached_banner(self.layout)).collect();
        ordered
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let is_att = attached[i] && self.layout == BannerSurface::Attached;
                let join_top = is_att && i > 0 && attached[i - 1];
                let join_bottom = is_att && i + 1 < attached.len() && attached[i + 1];
                ResolvedBannerEntry { key: slot.key.clone(), group: slot.group, join_top, join_bottom }
            })
            .collect()
    }

    /// Builds the stack element, returning `None` when no slots are visible (`empty:hidden`).
    #[must_use]
    pub fn build(self, p: &Pal, t: &Type) -> Option<El> {
        let mut buckets: [Vec<BannerSlot>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for slot in self.slots {
            if slot.is_suppressed(self.exclusive_prompt) {
                continue;
            }
            let idx = match slot.group {
                BannerGroup::Environment => 0,
                BannerGroup::Status => 1,
                BannerGroup::Attention => 2,
            };
            buckets[idx].push(slot);
        }
        let ordered: Vec<BannerSlot> = buckets.into_iter().flatten().collect();
        if ordered.is_empty() {
            return None;
        }
        let attached: Vec<bool> = ordered.iter().map(|s| s.is_attached_banner(self.layout)).collect();
        let mut stack = col().key(self.key).w_full().min_w(0.0).shrink().min_h(0.0).justify_end();
        match self.layout {
            BannerSurface::Attached => {
                stack = stack.pb(8.0);
            }
            BannerSurface::Detached => {
                stack = stack.gap(8.0);
            }
        }
        for (i, slot) in ordered.into_iter().enumerate() {
            let is_att = attached[i] && self.layout == BannerSurface::Attached;
            let join_top = is_att && i > 0 && attached[i - 1];
            let join_bottom = is_att && i + 1 < attached.len() && attached[i + 1];
            let group = slot.group;
            let item = match slot.body {
                BannerSlotBody::Banner(banner) => {
                    banner.build_joined(self.layout, join_top, join_bottom, self.reduced_motion, p, t)
                }
                BannerSlotBody::Custom(custom) => custom,
            };
            let mut item =
                if self.layout == BannerSurface::Attached && i > 0 && !join_top { item.mt(8.0) } else { item };
            // `Attention` slots stay unshrunk so low-priority banners push out top-first.
            if group != BannerGroup::Attention {
                item = item.shrink().min_h(0.0);
            }
            stack = stack.child(item);
        }
        Some(stack)
    }
}

/// State for a truncated notice's overflow details popover (`ComposerBannerNoticeText`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BannerNoticeDetailsUi {
    pub open: bool,
}

/// Renders single-line truncated notice text with an explicit `Info` overflow details trigger
/// button and popover (`ComposerBannerNoticeText`).
///
/// When `details` is `Some` or `always_show_details` is true, renders an accessible info button
/// (`aria-label = details_label`, `aria-expanded = ui.open`) that toggles an anchored details
/// popover; pressing Escape closes the popover and returns focus to the trigger button.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn banner_notice_text<S: 'static>(
    key: &str,
    summary: impl Into<String>,
    details: Option<String>,
    details_label: &str,
    ui: &BannerNoticeDetailsUi,
    access: fn(&mut S) -> &mut BannerNoticeDetailsUi,
    p: &Pal,
    t: &Type,
) -> El {
    let summary = summary.into();
    let trigger_key = format!("{key}-overflow-trigger");
    let details_key = format!("{key}-overflow-details");
    let show_trigger = details.is_some();
    let mut line = row()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(text(summary.clone()).font(t.small).color(p.text2).truncate().min_w(0.0).grow(1.0));

    if show_trigger {
        let open = ui.open;
        let trigger_key_esc = trigger_key.clone();
        let trigger = Button::<S>::new(trigger_key.clone(), details_label.to_owned())
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::INFO)
            .icon_only()
            .on_press(move |s: &mut S, _tx: &mut Tx| {
                let state = access(s);
                state.open = !state.open;
            })
            .build(p, t)
            .expanded(open)
            .focus_default(p);
        line = line.child(trigger);
        if open && let Some(full) = details {
            let pop = p.apply_shadows(
                el().key(details_key)
                    .role("dialog")
                    .label(details_label.to_owned())
                    .focusable(true)
                    .tab_index(-1)
                    .max_w(320.0)
                    .padding(12.0)
                    .radius(RADII.popover)
                    .fill(p.popover)
                    .on_key(move |s: &mut S, ev, tx: &mut Tx| {
                        if ev.key == Key::Escape {
                            access(s).open = false;
                            tx.focus(trigger_key_esc.clone(), true);
                            return true;
                        }
                        false
                    })
                    .child(text(full).font(t.small).color(p.text).wrap()),
                p.elevation.popover,
            );
            return col().w_full().min_w(0.0).gap(4.0).child(pop).child(line);
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_theme::Scheme;

    fn pal_type() -> (Pal, Type) {
        (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0))
    }

    #[test]
    fn empty_stack_returns_none() {
        let (p, t) = pal_type();
        assert!(BannerStack::new("stack").build(&p, &t).is_none());
    }

    /// ts: ComposerBannerStack orders items by fixed priority groups regardless of JSX order
    #[test]
    fn orders_slots_by_priority_group_and_preserves_in_group_order() {
        let stack = BannerStack::new("stack")
            .slot(BannerSlot::custom("att-1", BannerGroup::Attention, el().key("att-1")))
            .slot(BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("status-1")))
            .slot(BannerSlot::banner(BannerGroup::Environment, ComposerBanner::new("env-1")))
            .slot(BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("status-2")))
            .slot(BannerSlot::banner(BannerGroup::Environment, ComposerBanner::new("env-2")))
            .slot(BannerSlot::custom("att-2", BannerGroup::Attention, el().key("att-2")));

        let order = stack.resolve_order();
        let keys: Vec<&str> = order.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, vec!["env-1", "env-2", "status-1", "status-2", "att-1", "att-2"]);

        // Consecutive attached banners (`env-1`, `env-2`, `status-1`, `status-2`) join edge-to-edge.
        assert!(!order[0].join_top && order[0].join_bottom);
        assert!(order[1].join_top && order[1].join_bottom);
        assert!(order[2].join_top && order[2].join_bottom);
        assert!(order[3].join_top && !order[3].join_bottom);
        // Custom attention cards do not edge-join.
        assert!(!order[4].join_top && !order[4].join_bottom);
        assert!(!order[5].join_top && !order[5].join_bottom);
    }

    #[test]
    fn detached_layout_never_edge_joins_banners() {
        let stack = BannerStack::new("stack")
            .layout(BannerSurface::Detached)
            .slot(BannerSlot::banner(BannerGroup::Environment, ComposerBanner::new("a")))
            .slot(BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("b")));
        let order = stack.resolve_order();
        assert_eq!(order.len(), 2);
        assert!(!order[0].join_top && !order[0].join_bottom);
        assert!(!order[1].join_top && !order[1].join_bottom);
    }

    /// ts: ComposerBannerStack exclusivePrompt suppresses secondary groups and restores them in order
    #[test]
    fn exclusive_prompt_suppresses_environment_and_status_unless_opted_in() {
        let stack = BannerStack::new("stack")
            .exclusive_prompt(true)
            .slot(BannerSlot::banner(BannerGroup::Environment, ComposerBanner::new("env-drop")))
            .slot(
                BannerSlot::banner(BannerGroup::Environment, ComposerBanner::new("env-keep"))
                    .keep_during_exclusive_prompt(),
            )
            .slot(BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("status-drop")))
            .slot(
                BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("status-keep"))
                    .keep_during_exclusive_prompt(),
            )
            .slot(BannerSlot::custom("att-keep", BannerGroup::Attention, el().key("att-keep")))
            .slot(
                BannerSlot::custom("att-drop", BannerGroup::Attention, el().key("att-drop"))
                    .suppress_during_exclusive_prompt(),
            );

        let keys: Vec<String> = stack.resolve_order().into_iter().map(|e| e.key).collect();
        assert_eq!(keys, vec!["env-keep", "status-keep", "att-keep"]);
    }

    #[test]
    fn banner_tones_derive_expected_aria_roles() {
        assert_eq!(BannerTone::Neutral.default_role(), "status");
        assert_eq!(BannerTone::Info.default_role(), "status");
        assert_eq!(BannerTone::Success.default_role(), "status");
        assert_eq!(BannerTone::Warning.default_role(), "alert");
        assert_eq!(BannerTone::Error.default_role(), "alert");
    }

    #[test]
    fn builds_attached_and_detached_stacks_without_panicking() {
        let (p, t) = pal_type();
        let attached = BannerStack::new("attached")
            .reduced_motion(true)
            .slot(BannerSlot::banner(
                BannerGroup::Environment,
                ComposerBanner::new("env")
                    .tone(BannerTone::Warning)
                    .icon(&lucide::TRIANGLE_ALERT)
                    .title("Workspace missing")
                    .body(text("Restore the folder to keep sending.").font(t.small).color(p.text2)),
            ))
            .slot(BannerSlot::banner(
                BannerGroup::Status,
                ComposerBanner::new("status")
                    .tone(BannerTone::Neutral)
                    .body(text("1 follow-up queued").font(t.small).color(p.text2)),
            ))
            .build(&p, &t);
        assert!(attached.is_some());

        let detached = BannerStack::new("detached")
            .layout(BannerSurface::Detached)
            .slot(BannerSlot::banner(BannerGroup::Status, ComposerBanner::new("s").tone(BannerTone::Error)))
            .build(&p, &t);
        assert!(detached.is_some());
    }
}
