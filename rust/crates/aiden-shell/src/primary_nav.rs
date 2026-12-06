//! Top-level destinations above the workspace outline (TS `sidebar-primary-nav.tsx`): New Agent,
//! with New chat in… beside it when offered (D26), then Scheduled, Bots and Images behind their
//! capabilities. v0.1 shows New Agent and New chat in… only.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_keymap::{StudioFeature, studio_feature_for_path};
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Tx, col, row};

use crate::chat_row::{RowAction, list_item};
use crate::host::NavCapabilities;
use crate::look::Look;

/// A primary destination.
pub type Navigate<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

/// TS `SidebarPrimaryNavProps`.
pub struct PrimaryNav<S> {
    pub pathname: String,
    pub caps: NavCapabilities,
    pub new_agent_disabled: bool,
    /// The open Bot is already selected below (its Inbox row).
    pub open_bot_shown_below: bool,
    /// ARIA form of the New chat in… shortcut.
    pub new_chat_in_shortcut: Option<String>,
    pub on_new_agent: RowAction<S>,
    /// Opens the New chat in… palette; the chevron exists only when this is set.
    pub on_new_chat_in: Option<RowAction<S>>,
    pub on_navigate: Navigate<S>,
}

/// New Agent's key, and the chevron's.
pub const NEW_AGENT_KEY: &str = "nav-new-agent";
pub const NEW_CHAT_IN_KEY: &str = "nav-new-chat-in";

impl<S: 'static> PrimaryNav<S> {
    pub fn build(self, look: &Look) -> El {
        let path = self.pathname.as_str();
        let new_agent = list_item(
            NEW_AGENT_KEY,
            "New Agent",
            Some(&lucide::SQUARE_PEN),
            false,
            self.new_agent_disabled,
            None,
            false,
            self.on_new_agent.clone(),
            look,
        );
        let mut nav = col().key("nav-primary").role("navigation").label("Primary").w_full().gap(2.0).px(10.0).pb(8.0);
        nav = match self.on_new_chat_in.clone() {
            Some(open) => {
                let mut chevron = Button::<S>::new(NEW_CHAT_IN_KEY, "New chat in…")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::CHEVRON_DOWN)
                    .icon_only()
                    .disabled(self.new_agent_disabled)
                    .on_press(move |s: &mut S, tx| open(s, tx))
                    .tint(look.p.text3)
                    .build(&look.p, &look.t)
                    .has_popup(rune::HasPopup::Dialog);
                // `opacity-0 group-hover:opacity-100` for an enabled chevron; while New Agent
                // is disabled the web's `disabled:opacity-45` wins and the chevron stays faint.
                chevron = if self.new_agent_disabled {
                    chevron.opacity(aiden_ui::components::DISABLED_OPACITY)
                } else {
                    chevron.group_opacity(0.0, 1.0)
                };
                if let Some(k) = &self.new_chat_in_shortcut {
                    chevron = chevron.shortcut_hint(k.clone());
                }
                nav.child(
                    row()
                        .key("nav-new-agent-row")
                        .w_full()
                        .items_center()
                        .gap(2.0)
                        .hover_group_pointer()
                        .child(new_agent.grow(1.0).min_w(0.0))
                        .child(chevron),
                )
            }
            None => nav.child(new_agent),
        };
        let go = |dest: &'static str| -> RowAction<S> {
            let navigate = self.on_navigate.clone();
            Rc::new(move |s: &mut S, tx: &mut Tx| navigate(s, dest, tx))
        };
        if self.caps.scheduled {
            nav = nav.child(list_item(
                "nav-scheduled",
                "Scheduled",
                Some(&lucide::CLOCK_3),
                path == "/scheduled",
                false,
                None,
                false,
                go("/scheduled"),
                look,
            ));
        }
        if self.caps.bots {
            let current = path.starts_with("/bots") && !self.open_bot_shown_below;
            nav = nav.child(list_item(
                "nav-bots",
                "Bots",
                Some(&lucide::BOT),
                current,
                false,
                None,
                false,
                go("/bots"),
                look,
            ));
        }
        if self.caps.create_images {
            let current = studio_feature_for_path(path) == Some(StudioFeature::CreateImages);
            nav = nav.child(list_item(
                "nav-images",
                "Images",
                Some(&lucide::IMAGES),
                current,
                false,
                None,
                false,
                go("/images"),
                look,
            ));
        }
        nav
    }
}
