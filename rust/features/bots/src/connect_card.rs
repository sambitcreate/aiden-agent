//! Transcript connect card appended by the Bot's `suggest_connection` tool
//! (`renderer/components/bots/connect-card.tsx`, `renderer/shared/bot-connections.ts`):
//! the app's logo, its name and why, then Connect, which settles to "Connected".
//! One shape for every case: an app connected in Aiden that a Custom-access Bot
//! leaves out still reads Connect, and pressing it adds the app to this Bot.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Tx, el, icon, text};

use crate::Look;
use crate::shared_cards::{NoticeCard, connected_badge, notice_card};

/// `CONNECT_CARD_REASON_MAX_CHARS`.
pub const CONNECT_CARD_REASON_MAX_CHARS: usize = 280;

/// Where the preset setup flow starts for a suggestion (`BotConnectionSetupEntry`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotConnectionSetupEntry {
    /// The suggestion is itself a connector preset.
    McpPreset { preset_id: String },
    /// Aiden cannot sign in to this app directly; Composio's preset covers it.
    Composio { preset_id: &'static str, app_name: String },
}

/// `BotConnectionSuggestion`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotConnectionSuggestion {
    pub plugin_id: String,
    /// Full display name, used in "Connect {name}".
    pub name: String,
    /// Catalog id understood by the icon map.
    pub icon_id: String,
    pub setup_entry: BotConnectionSetupEntry,
}

/// `ConnectCardStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectCardStatus {
    Pending,
    Connected,
    Dismissed,
    NeedsAccess,
}

impl ConnectCardStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Connected => "connected",
            Self::Dismissed => "dismissed",
            Self::NeedsAccess => "needs_access",
        }
    }
}

/// `ConnectCardEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectCardEntry {
    pub plugin_id: String,
    pub reason: String,
    pub status: ConnectCardStatus,
}

/// Data marker for `data-connect-card-status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectCardStatusMarker(pub &'static str);

/// `COMPOSIO_APPS`: apps people ask for by name that Aiden reaches through Composio.
pub const COMPOSIO_APPS: [(&str, &str); 6] = [
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("outlook-email", "Outlook Email"),
    ("outlook-calendar", "Outlook Calendar"),
    ("slack", "Slack"),
    ("teams", "Teams"),
];

/// Available hosted connectors and local presets from `CONNECTOR_CATALOG` (not Mac-app only,
/// not unavailable). Each one is a `BotConnectionSuggestion` with `icon_id == plugin_id`.
const CONNECTORS: [(&str, &str); 22] = [
    ("composio", "Composio"),
    ("linear", "Linear"),
    ("atlassian-rovo", "Atlassian Rovo"),
    ("canva", "Canva"),
    ("figma-desktop", "Figma Desktop"),
    ("stripe", "Stripe"),
    ("vercel", "Vercel"),
    ("github", "GitHub"),
    ("notion", "Notion"),
    ("cloudflare", "Cloudflare"),
    ("sentry", "Sentry"),
    ("granola", "Granola"),
    ("monday-com", "monday.com"),
    ("supabase", "Supabase"),
    ("datadog", "Datadog (Preview)"),
    ("airtable", "Airtable"),
    ("posthog", "PostHog"),
    ("dropbox", "Dropbox"),
    ("clickup", "ClickUp"),
    ("consensus", "Consensus"),
    ("higgsfield", "Higgsfield"),
    ("gmail", "Gmail"),
];

/// `connectionSuggestionFor`: a connector that can be set up now, or an app Composio covers.
/// A connector served by a Mac app is set up in Settings only.
pub fn connection_suggestion_for(plugin_id: &str) -> Option<BotConnectionSuggestion> {
    let suggestion = |name: &str, setup_entry| {
        Some(BotConnectionSuggestion {
            plugin_id: plugin_id.to_owned(),
            name: name.to_owned(),
            icon_id: plugin_id.to_owned(),
            setup_entry,
        })
    };
    if let Some((_, name)) = COMPOSIO_APPS.iter().find(|(id, _)| *id == plugin_id) {
        return suggestion(
            name,
            BotConnectionSetupEntry::Composio { preset_id: "composio", app_name: (*name).to_owned() },
        );
    }
    let (_, name) = CONNECTORS.iter().find(|(id, _)| *id == plugin_id)?;
    suggestion(name, BotConnectionSetupEntry::McpPreset { preset_id: plugin_id.to_owned() })
}

/// `ConnectionIconTile`: the app's logo tile (or its initial), hidden from assistive tech.
pub fn connection_icon_tile(suggestion: &BotConnectionSuggestion, small: bool, p: &Pal) -> El {
    let side = if small { 24.0 } else { 32.0 };
    let glyph = if small { 14.0 } else { 18.0 };
    let ink = p.text;
    let mut tile = el()
        .key("connection-icon-tile")
        .a11y_hidden()
        .size(side, side)
        .radius(RADII.control)
        .fill(p.control)
        .items_center()
        .justify_center();
    if suggestion.icon_id == "gmail" {
        tile = tile.child(icon(&lucide::MAIL, glyph).color(ink));
    } else if suggestion.icon_id == "google-calendar" || suggestion.icon_id == "outlook-calendar" {
        tile = tile.child(icon(&lucide::CALENDAR_CLOCK, glyph).color(ink));
    } else {
        tile = tile.child(icon(&lucide::LINK_2, glyph).color(ink));
    }
    tile
}

/// What `ConnectCard` needs from its host.
pub trait ConnectCardHost {
    fn connect_card(&self) -> &ConnectCardEntry;
    /// Visible Connect text; phones use "Finish on your Mac". The accessible name stays
    /// "Connect {name}".
    fn connect_label(&self) -> &str {
        "Connect"
    }
    /// Setup, a connection request, or adding the app to this Bot is in progress.
    fn connect_busy(&self) -> bool {
        false
    }
    /// "Not now"; left out where the person cannot dismiss the card from this device.
    fn connect_has_dismiss(&self) -> bool {
        false
    }
    /// What Connect does for an app connected in Aiden but left out of this Bot's access:
    /// add it to the Bot. Without it, Connect connects.
    fn connect_has_add_to_bot(&self) -> bool {
        false
    }
    fn connect_on_connect(&mut self, plugin_id: &str);
    fn connect_on_dismiss(&mut self, _plugin_id: &str) {}
    fn connect_on_add_to_bot(&mut self, _plugin_id: &str) {}
}

/// `ConnectCard`. Returns an empty element for an unknown plugin.
pub fn connect_card_with<H: ConnectCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let card = h.connect_card();
    let Some(suggestion) = connection_suggestion_for(&card.plugin_id) else {
        return el();
    };
    let title = format!("Connect {}", suggestion.name);
    if card.status == ConnectCardStatus::Connected || card.status == ConnectCardStatus::Dismissed {
        let connected = card.status == ConnectCardStatus::Connected;
        let mut row_el = rune::row()
            .key("connect-card-record")
            .role("group")
            .label(suggestion.name.clone())
            .data(ConnectCardStatusMarker(card.status.as_str()))
            .min_w(0.0)
            .max_w(448.0)
            .items_center()
            .gap(12.0)
            .radius(RADII.card)
            .fill(p.well)
            .px(12.0)
            .py(10.0)
            .child(connection_icon_tile(&suggestion, true, p))
            .child(text(suggestion.name.clone()).font(t.regular).color(p.text).nowrap());
        row_el = if connected {
            row_el.child(connected_badge(p, t))
        } else {
            row_el.child(text("Not connected").font(t.small).color(p.text2).nowrap())
        };
        return row_el;
    }
    let adds_to_bot = card.status == ConnectCardStatus::NeedsAccess && h.connect_has_add_to_bot();
    let mut actions = Vec::new();
    if h.connect_has_dismiss() {
        let plugin_id = card.plugin_id.clone();
        let label = format!("Not now for {}", suggestion.name);
        actions.push(
            Button::<H>::new("connect-card-not-now", "Not now")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .aria_label(label)
                .on_press(move |s: &mut H, _tx: &mut Tx| s.connect_on_dismiss(&plugin_id))
                .build(p, t),
        );
    }
    let plugin_id = card.plugin_id.clone();
    let connect = Button::<H>::new("connect-card-connect", h.connect_label())
        .variant(Variant::Accent)
        .size(Size::Small)
        .aria_label(title.clone())
        .disabled(h.connect_busy())
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            if adds_to_bot {
                s.connect_on_add_to_bot(&plugin_id);
            } else {
                s.connect_on_connect(&plugin_id);
            }
        });
    actions.push(connect.build(p, t));
    let mut notice = NoticeCard::new("connect-card", title, suggestion.name.clone())
        .icon_tile(connection_icon_tile(&suggestion, false, p))
        .actions(actions);
    if !card.reason.is_empty() {
        notice.body = Some(text(card.reason.clone()).font(t.small).color(p.text2).wrap());
    }
    let status = if adds_to_bot { "needs_access" } else { "pending" };
    rune::col()
        .key("connect-card-entry")
        .data(ConnectCardStatusMarker(status))
        .max_w(448.0)
        .child(notice_card(notice, p, t))
}

/// The mounted view function.
pub fn connect_card<H: ConnectCardHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    connect_card_with(h, &look.p, &look.t)
}
