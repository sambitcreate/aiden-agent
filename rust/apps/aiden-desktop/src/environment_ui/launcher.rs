//! The New tab page (`workspace-tool-launcher.tsx`): a web address, then every workspace tool, each
//! with the reason when it cannot open now.

use aiden_icons::lucide;
use aiden_keymap::CommandId;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_shell::host::TopBarTools;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, ScrollSpec, Tx, col, row, text};

use super::{EnvironmentTab, FrontSurface, resolve_panel_layout};
use crate::app::App;

/// `@min-[500px]`: a panel this wide shows the tools two to a row.
const TWO_COLUMN_WIDTH: f32 = 500.0;
const TOOL_HEIGHT: f32 = 48.0;
pub const LAUNCHER_MORE_KEY: &str = "env-launch-more";
pub const LAUNCHER_QUICK_VIEW_KEY: &str = "env-launch-quick-view";

struct Tool {
    key: &'static str,
    label: &'static str,
    icon: &'static rune::Icon,
    tab: EnvironmentTab,
}

/// `WORKSPACE_TOOLS`, in its order.
const TOOLS: [Tool; 8] = [
    Tool { key: "env-launch-review", label: "Changes", icon: &lucide::GIT_COMPARE_ARROWS, tab: EnvironmentTab::Review },
    Tool { key: "env-launch-files", label: "Files", icon: &lucide::FILES, tab: EnvironmentTab::Files },
    Tool {
        key: "env-launch-terminal",
        label: "Terminal",
        icon: &lucide::SQUARE_TERMINAL,
        tab: EnvironmentTab::Terminal,
    },
    Tool { key: "env-launch-context", label: "Context", icon: &lucide::CIRCLE_GAUGE, tab: EnvironmentTab::Context },
    Tool { key: "env-launch-browser", label: "Browser", icon: &lucide::GLOBE, tab: EnvironmentTab::Browser },
    Tool { key: "env-launch-subagents", label: "Subagents", icon: &lucide::USERS, tab: EnvironmentTab::Subagents },
    Tool { key: "env-launch-devices", label: "Device", icon: &lucide::SMARTPHONE, tab: EnvironmentTab::Devices },
    Tool {
        key: "env-launch-artifacts",
        label: "Artifacts",
        icon: &lucide::LAYOUT_DASHBOARD,
        tab: EnvironmentTab::Artifacts,
    },
];

/// The icon of `tab` in the workbench strip (`environment-panel-surface.tsx:444`).
pub(super) fn tool_icon(tab: EnvironmentTab) -> &'static rune::Icon {
    TOOLS.iter().find(|tool| tool.tab == tab).map_or(&lucide::PLUS, |tool| tool.icon)
}

/// Why `tab` cannot open now.
fn unavailable(tab: EnvironmentTab, tools: &TopBarTools) -> Option<&'static str> {
    use EnvironmentTab::{Artifacts, Context, Files, Review, Terminal};
    if matches!(tab, Context | Artifacts) {
        None
    } else if !tools.has_workspace {
        Some("Choose a workspace")
    } else if matches!(tab, Review | Files | Terminal) && !tools.has_folder_access {
        Some("Choose a folder and enable workspace access")
    } else {
        None
    }
}

impl App {
    /// `showQuickView`: opens Quick View, or brings an open one to the front.
    pub fn show_quick_view(&mut self, opener: &str, tx: &mut Tx) {
        if self.environment_ui.quick_view_open {
            self.environment_ui.front_surface = FrontSurface::QuickView;
            return;
        }
        self.toggle_quick_view(tx);
        if self.environment_ui.quick_view_open {
            self.environment_ui.quick_view_opener = Some(opener.to_owned());
        }
    }
}

pub(super) fn launcher_view(s: &App, p: &Pal, t: &Type, reduced: bool) -> El {
    let ui = &s.environment_ui;
    let tools = s.top_bar_tools().unwrap_or_default();
    let more = ui.launcher_more;
    let tile = |button: Button<App>| {
        button
            .variant(Variant::Transparent)
            .icon_size(16.0)
            .reduced(reduced)
            .build(p, t)
            .fill(p.well)
            .justify_start()
            .w_full()
            .min_h(TOOL_HEIGHT)
            .px(16.0)
            .py(12.0)
            .gap(12.0)
    };
    let offered = TOOLS.iter().filter(|tool| match tool.tab {
        EnvironmentTab::Subagents => more && tools.subagents_enabled,
        EnvironmentTab::Devices => more && tools.devices_enabled,
        EnvironmentTab::Artifacts => s.artifacts_tab.launcher_offers_artifacts(),
        _ => true,
    });
    let mut tiles: Vec<El> = offered
        .map(|tool| {
            let reason = unavailable(tool.tab, &tools);
            let tab = tool.tab;
            let words = col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(tool.label).font(t.button).color(p.text))
                .children(reason.map(|reason| text(reason).font(t.mini).color(p.text3).wrap()));
            let shortcut =
                (tab == EnvironmentTab::Terminal).then(|| terminal_shortcut(s)).filter(|keys| !keys.is_empty());
            let content = row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(12.0)
                .child(words)
                .children(shortcut.map(|keys| text(keys).font(t.mini).color(p.text3).nowrap()));
            let button = tile(
                Button::new(tool.key, tool.label)
                    .icon(tool.icon)
                    .content(content)
                    .disabled(ui.git_busy || reason.is_some())
                    .on_press(move |s: &mut App, tx| {
                        // "+ → Device" opens the device picker; choosing a device there adds its tab.
                        if tab == EnvironmentTab::Devices {
                            s.devices.open_picker();
                        }
                        s.open_environment_tab(tab, tx);
                    }),
            );
            match reason {
                Some(reason) => button.help(reason).description(reason),
                None => button.help(tool.label),
            }
        })
        .collect();
    if tools.subagents_enabled || tools.devices_enabled {
        let (label, glyph) = if more { ("Fewer tools", &lucide::MINUS) } else { ("More tools…", &lucide::PLUS) };
        tiles.push(tile(
            Button::new(LAUNCHER_MORE_KEY, label)
                .icon(glyph)
                .expanded(more)
                .on_press(|s: &mut App, _| s.environment_ui.launcher_more ^= true),
        ));
    }
    tiles.push(tile(
        Button::new(LAUNCHER_QUICK_VIEW_KEY, "Quick View")
            .icon(&lucide::LIST)
            .disabled(!tools.has_workspace || ui.git_busy)
            .on_press(|s: &mut App, tx| s.show_quick_view(LAUNCHER_QUICK_VIEW_KEY, tx)),
    ));

    let width = resolve_panel_layout(ui.width, s.environment_container_width()).width;
    let columns = if width >= TWO_COLUMN_WIDTH { 2 } else { 1 };
    let mut grid = col().w_full().gap(8.0);
    let mut tiles = tiles.into_iter().peekable();
    while tiles.peek().is_some() {
        let mut line = row().w_full().gap(8.0).items_stretch();
        for _ in 0..columns {
            let cell = col().grow(1.0).flex_basis(0.0).min_w(0.0);
            line = line.child(match tiles.next() {
                Some(tile) => cell.child(tile.grow(1.0)),
                None => cell,
            });
        }
        grid = grid.child(line);
    }

    col()
        .key("environment-new-tab-panel")
        .role("tabpanel")
        .label("New tab")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            col()
                .role("region")
                .label("Workspace tools")
                .w_full()
                .padding(20.0)
                .child(address_field(s, !tools.has_workspace || ui.git_busy, p, t))
                .child(text("Tools").role("heading").level(2).font(t.large_plain).color(p.text).mb(12.0))
                .child(grid)
                .child(
                    text("Open tools beside your chat. Use + to open another tab.")
                        .font(t.small)
                        .color(p.text3)
                        .wrap()
                        .mt(20.0),
                ),
        )
}

fn address_field(s: &App, disabled: bool, p: &Pal, t: &Type) -> El {
    let field = input_submitting(
        crate::browser::LAUNCHER_URL_KEY,
        "Open a URL",
        &s.browser.launcher_url,
        |s: &mut App| &mut s.browser.launcher_url,
        "Enter a URL",
        (false, disabled),
        Focus {
            focused: s.environment_ui.launcher_url_focused,
            set: |s: &mut App, on| s.environment_ui.launcher_url_focused = on,
        },
        Some(App::browser_open_from_launcher),
        p,
        t,
    );
    let error = s.browser.launcher_error.as_ref().map(|error| {
        text(error.clone())
            .key("environment-launcher-alert")
            .role("alert")
            .font(t.small)
            .color(p.status(Tone::Red).ink)
            .wrap()
            .mt(8.0)
    });
    col().w_full().mb(28.0).child(field).children(error)
}

fn terminal_shortcut(s: &App) -> String {
    let platform = KeyboardPlatform::from_host(s.env.platform);
    pretty_accelerator_for_platform(s.bindings().get(CommandId::TerminalToggle), platform)
}
