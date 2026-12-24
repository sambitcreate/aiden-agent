//! `OnboardingFeatureGallery` (`renderer/components/onboarding-feature-gallery.tsx` and
//! `renderer/components/onboarding-art/feature-art.tsx`): the grouped bento gallery on the
//! final onboarding step, with code-drawn themed illustrations (no raster assets) and
//! platform-matched command palette shortcuts.

use aiden_core::Platform;
use aiden_settings_core::copy::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::pal::to_shadow;
use rune::{El, col, el, row, text};

use crate::Look;
use crate::provider::{
    FeatureCapabilities, FeatureDescription, OnboardingFeature, onboarding_model_description,
    visible_onboarding_features,
};

/// `BOT_AVATAR_COLORS` (`renderer/shared/bots.ts`): the valid tint palette names.
pub const BOT_AVATAR_COLORS: [&str; 11] =
    ["lilac", "sky", "mint", "peach", "rose", "sun", "aqua", "periwinkle", "coral", "plum", "lime"];

/// The bento's six columns at the tour's width (`grid-cols-6`).
pub const GALLERY_COLUMNS: usize = 6;
/// `gap-2.5`.
pub const GALLERY_GAP: f32 = 10.0;
/// `auto-rows-[minmax(118px,auto)]`.
pub const GALLERY_ROW_MIN: f32 = 118.0;
/// Two rows plus the gap between them (`minmax` rows, the tile's `row-span-2`).
pub const GALLERY_TALL: f32 = GALLERY_ROW_MIN * 2.0 + GALLERY_GAP;
/// The width the gallery lays its six-column grid out in (`< 560` → 2 columns, `< 420` → 1).
pub const GALLERY_NARROW: f32 = 560.0;
/// `max-[420px]`.
pub const GALLERY_NARROWEST: f32 = 420.0;

/// `FeatureGroupId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureGroupId {
    Create,
    Extend,
    Control,
}

impl FeatureGroupId {
    pub const ALL: [Self; 3] = [Self::Create, Self::Extend, Self::Control];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Extend => "extend",
            Self::Control => "control",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Create => "Build in your workspace",
            Self::Extend => "Choose and extend",
            Self::Control => "Automate and stay in control",
        }
    }
}

/// `FeatureArtSize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureArtSize {
    Hero,
    Tall,
    Standard,
    Wide,
}

/// One feature tile in `onboardingFeatures`.
#[derive(Debug, Clone)]
pub struct GalleryFeature {
    pub id: &'static str,
    pub group: FeatureGroupId,
    pub title: &'static str,
    pub description: FeatureDescription,
    pub size: FeatureArtSize,
    pub tint: &'static str,
}

impl GalleryFeature {
    /// The description formatted for `platform`.
    pub fn description_for(&self, platform: Platform) -> String {
        match &self.description {
            FeatureDescription::Text(s) => s.clone(),
            FeatureDescription::ForComputer(f) => f(local_computer_noun(platform)),
        }
    }
}

fn other_apps_desc(computer: &str) -> String {
    format!(
        "Let apps like Claude Code or Codex on this {computer} list and read your Aiden chats. With Supervised access they can also start work, which follows each workspace's approval mode, and only you answer approvals. Turn it on and add each app in Settings → Connections → Apps using Aiden; nothing listens until you do."
    )
}

fn voice_desc(computer: &str) -> String {
    format!(
        "Speak in the composer or dictate system-wide. Tap, hold, or both, and teach Aiden your names and terms in Voice & Speech settings. On-device models keep audio on this {computer}, and on Apple silicon your words appear as you speak. Or explicitly connect cloud transcription and review what it can access."
    )
}

fn on_the_go_desc(computer: &str) -> String {
    format!(
        "Connect your phone or tablet with a guided setup and one-time code. Add custom providers from the paired client; connections and keys stay on your {computer}."
    )
}

/// The complete `onboardingFeatures` list (`onboarding-feature-gallery.tsx`).
pub fn onboarding_features() -> Vec<GalleryFeature> {
    let t = |s: &str| FeatureDescription::Text(s.to_owned());
    vec![
        GalleryFeature {
            id: "workspace",
            group: FeatureGroupId::Create,
            title: "Workspace Agent",
            description: t(
                "Read, search, edit, and run commands in your workspace. Queue follow-ups, edit them, or steer the next response. Aiden follows your global and workspace AGENTS.md guidance, refreshing it between model turns.",
            ),
            size: FeatureArtSize::Hero,
            tint: "lilac",
        },
        GalleryFeature {
            id: "computerUse",
            group: FeatureGroupId::Create,
            title: "Computer Use",
            description: t("Inspect and operate Mac apps. Aiden asks once in each chat before it uses your computer."),
            size: FeatureArtSize::Tall,
            tint: "sky",
        },
        GalleryFeature {
            id: "subagents",
            group: FeatureGroupId::Create,
            title: "Helpers",
            description: t(
                "Delegate research, plans, reviews, or coding to a helper. Each helper has its own chat where you can read its findings and ask a follow-up. Helper edits and commands follow your workspace permission.",
            ),
            size: FeatureArtSize::Standard,
            tint: "mint",
        },
        GalleryFeature {
            id: "browser",
            group: FeatureGroupId::Create,
            title: "Browser & Annotations",
            description: t(
                "Browse beside your chat, grab React or DOM components directly into the composer as inspectable context chips, annotate pages, and let Aiden use the same tabs. Browser profiles keep their own local sign-ins; Incognito is temporary. Manage agent access in Browser settings.",
            ),
            size: FeatureArtSize::Standard,
            tint: "peach",
        },
        GalleryFeature {
            id: "inlineVisuals",
            group: FeatureGroupId::Create,
            title: "Inline Visuals",
            description: t(
                "Ask for a chart, dashboard, or checklist and Aiden draws it right in the reply with the app's own components. Tabs, filters, and sliders work without another message, and your phone shows each one as a picture.",
            ),
            size: FeatureArtSize::Standard,
            tint: "rose",
        },
        GalleryFeature {
            id: "workspaceArtifacts",
            group: FeatureGroupId::Create,
            title: "Workspace Artifacts",
            description: t(
                "Ask for a page you'll come back to, like your open pull requests or a release checklist. Aiden keeps it in an Artifacts tab beside the chat, refreshes it from your workspace under its access setting, and its buttons can ask Aiden or run commands you approve.",
            ),
            size: FeatureArtSize::Standard,
            tint: "lilac",
        },
        GalleryFeature {
            id: "designMode",
            group: FeatureGroupId::Create,
            title: "Design Mode",
            description: t(
                "Turn a chat into a design canvas with the Design button or /design. Run your web app's routes and component cards live (localhost only, after approval), inspect real values and tokens, compare directions, and adopt one.",
            ),
            size: FeatureArtSize::Standard,
            tint: "mint",
        },
        GalleryFeature {
            id: "filesEditor",
            group: FeatureGroupId::Create,
            title: "Files & Text Editor",
            description: t(
                "Open Files from the workspace tools launcher to browse, search, edit, and safely save text files beside the chat. On your phone, expand folders on demand and preview source before editing. Activity confirms files written or edited. Large workspace tool outputs can be recovered in the same chat for up to seven days.",
            ),
            size: FeatureArtSize::Standard,
            tint: "sun",
        },
        GalleryFeature {
            id: "reviewDiffs",
            group: FeatureGroupId::Create,
            title: "Review & Diffs",
            description: t("Inspect staged, unstaged, and branch-to-branch diffs before you commit."),
            size: FeatureArtSize::Standard,
            tint: "aqua",
        },
        GalleryFeature {
            id: "terminal",
            group: FeatureGroupId::Create,
            title: "Integrated Terminal",
            description: t(
                "Open Terminal from the workspace tools launcher. Keep shell tabs and split panes at the bottom or move them beside your chat, then reopen it with sanitized local history.",
            ),
            size: FeatureArtSize::Standard,
            tint: "periwinkle",
        },
        GalleryFeature {
            id: "gitWorkflows",
            group: FeatureGroupId::Create,
            title: "Git Workflows",
            description: t(
                "Switch branches, create reviewed commits, push with stale-state guards, and link or open pull requests right from the chat.",
            ),
            size: FeatureArtSize::Wide,
            tint: "coral",
        },
        GalleryFeature {
            id: "workspaces",
            group: FeatureGroupId::Create,
            title: "Workspaces & Worktrees",
            description: t(
                "Start a chat in any folder, clone a repository, use a scratch space, or just chat with no workspace while Aiden keeps a private folder for files and Git. Chats stay grouped with isolated worktrees in one workspace outline.",
            ),
            size: FeatureArtSize::Wide,
            tint: "plum",
        },
        GalleryFeature {
            id: "models",
            group: FeatureGroupId::Extend,
            title: "Model Freedom",
            description: FeatureDescription::Text(onboarding_model_description(Platform::Other)),
            size: FeatureArtSize::Hero,
            tint: "periwinkle",
        },
        GalleryFeature {
            id: "toolScripts",
            group: FeatureGroupId::Extend,
            title: "Tool Scripts",
            description: t(
                "Combine workspace and connected-service tools in short scripts. Every tool keeps its normal permission checks; scripts cannot access your files or network directly.",
            ),
            size: FeatureArtSize::Standard,
            tint: "lime",
        },
        GalleryFeature {
            id: "agentSlider",
            group: FeatureGroupId::Extend,
            title: "Agent Slider",
            description: t(
                "Slide between the models and reasoning efforts you choose, right in the composer, and follow thinking as it streams. Set its 3 to 7 stops, configured custom models included, in Settings → Agent Slider. Live catalog checks happen only when you choose provider setup or Update model catalogs; ordinary browsing stays offline.",
            ),
            size: FeatureArtSize::Tall,
            tint: "sky",
        },
        GalleryFeature {
            id: "vision",
            group: FeatureGroupId::Extend,
            title: "Attachments & Vision",
            description: t(
                "Attach images directly to vision models, explicitly choose an image-understanding companion for a text-only Bot, and let the workspace agent show raster images inline. Generate or edit attached images with configured image models after approving the prompt, reference images, and possible provider charges.",
            ),
            size: FeatureArtSize::Standard,
            tint: "rose",
        },
        GalleryFeature {
            id: "webSearch",
            group: FeatureGroupId::Extend,
            title: "Web Search",
            description: t(
                "Search the live web when needed—on by default with anonymous Exa, with a reviewed provider zoo in Settings.",
            ),
            size: FeatureArtSize::Standard,
            tint: "aqua",
        },
        GalleryFeature {
            id: "skills",
            group: FeatureGroupId::Extend,
            title: "Reusable Skills",
            description: t(
                "Use your local skill folders and enabled installed Claude Code plugin skills. Skills can allow automatic use, explicit attachment with $, or both. Turn all skills off anytime in Settings → Skills.",
            ),
            size: FeatureArtSize::Wide,
            tint: "plum",
        },
        GalleryFeature {
            id: "mcp",
            group: FeatureGroupId::Extend,
            title: "Connectors",
            description: t(
                "Connect apps like Linear, Notion and GitHub, or any MCP server, to use their tools and read the resources they share. Connected services may also provide guidance for using those tools.",
            ),
            size: FeatureArtSize::Wide,
            tint: "mint",
        },
        GalleryFeature {
            id: "otherApps",
            group: FeatureGroupId::Extend,
            title: "Apps using Aiden",
            description: FeatureDescription::ForComputer(other_apps_desc),
            size: FeatureArtSize::Wide,
            tint: "coral",
        },
        GalleryFeature {
            id: "geminiLive",
            group: FeatureGroupId::Control,
            title: "Aiden Live",
            description: t(
                "Press the waveform where Send sits to talk to Aiden. A floating ribbon above your chat lets you pick its voice and speed and approve each app action; say goodbye when you’re done. Live can move through Aiden's screens, read and send to the open chat, and take allow or deny out loud for approvals; you can turn each off in Settings.",
            ),
            size: FeatureArtSize::Hero,
            tint: "lilac",
        },
        GalleryFeature {
            id: "bots",
            group: FeatureGroupId::Control,
            title: "Meet your Bots",
            description: t(
                "Your first Bot asks what you need and sets itself up. Bots remember, ask each other for help, start chats in the workspaces you allow, run routines, hand steps back to you, and shrink into floating bubbles. Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it. Approval covers only listed actions within the Bot's access and limits, for this run and up to 60 minutes.",
            ),
            size: FeatureArtSize::Standard,
            tint: "peach",
        },
        GalleryFeature {
            id: "botComputers",
            group: FeatureGroupId::Control,
            title: "Bot computers",
            description: t(
                "Give a Bot its own Linux virtual machine, apart from your Mac. Watch it work in the Bot's Computer view and take over anytime. Bot computers are moving to Linux, and this version of Aiden can't set them up yet.",
            ),
            size: FeatureArtSize::Standard,
            tint: "aqua",
        },
        GalleryFeature {
            id: "botWatches",
            group: FeatureGroupId::Control,
            title: "Connected-app watches",
            description: t(
                "Watch upcoming Calendar events on Mac or Linux, or a Mail mailbox on Mac. Choose the connected source in a Bot’s Profile, preview its matching metadata, and tell the Bot what to do. Checks continue while Aiden is running and the computer is awake. Manage them from Aiden Agent or a paired phone.",
            ),
            size: FeatureArtSize::Standard,
            tint: "rose",
        },
        GalleryFeature {
            id: "botOpenWork",
            group: FeatureGroupId::Control,
            title: "Open work",
            description: t(
                "Bots keep track of tasks they accept. See what is open or waiting, edit a note, mark work done, dismiss it or undo a change from Aiden Agent or a paired phone.",
            ),
            size: FeatureArtSize::Standard,
            tint: "lilac",
        },
        GalleryFeature {
            id: "botRoutineModels",
            group: FeatureGroupId::Control,
            title: "Models for each routine",
            description: t(
                "Choose a model, thinking level and optional fallback for each Bot routine. Each accepted run keeps its choice, including after a restart. Manage these choices from Aiden Agent or a paired phone.",
            ),
            size: FeatureArtSize::Standard,
            tint: "sun",
        },
        GalleryFeature {
            id: "botPeers",
            group: FeatureGroupId::Control,
            title: "Bot messaging",
            description: t(
                "Approve named Bot pairs to exchange requests. Each Bot keeps its own rules and access. Inspect exchanges and ask its computer to stop linked work from Aiden Agent or a paired phone.",
            ),
            size: FeatureArtSize::Standard,
            tint: "aqua",
        },
        GalleryFeature {
            id: "schedules",
            group: FeatureGroupId::Control,
            title: "Scheduled Automations",
            description: t(
                "Ask Aiden in any chat to schedule recurring work, review its unattended access, then run, change, or pause it anytime. A task made in a chat posts each result there, and Aiden can check back in a chat later.",
            ),
            size: FeatureArtSize::Tall,
            tint: "mint",
        },
        GalleryFeature {
            id: "keepGoing",
            group: FeatureGroupId::Control,
            title: "Keep Going Until Done",
            description: t(
                "Give a chat a goal with /goal, or /until npm test, and Aiden keeps working in new rounds until it is done or needs you, with a bar to pause or clear it. Aiden can suggest a goal too; only your Start begins one.",
            ),
            size: FeatureArtSize::Standard,
            tint: "lilac",
        },
        GalleryFeature {
            id: "chatsRunChats",
            group: FeatureGroupId::Control,
            title: "Chats that run chats",
            description: t(
                "Ask a chat to split up a job: it starts other chats, in this workspace or their own worktrees, and hears back as each finishes. Their approvals still come to you, and Stop all ends the ones you haven't taken over.",
            ),
            size: FeatureArtSize::Tall,
            tint: "peach",
        },
        GalleryFeature {
            id: "voice",
            group: FeatureGroupId::Control,
            title: "Voice & Dictation",
            description: FeatureDescription::ForComputer(voice_desc),
            size: FeatureArtSize::Standard,
            tint: "coral",
        },
        GalleryFeature {
            id: "quickChat",
            group: FeatureGroupId::Control,
            title: "Floating Quick Chat",
            description: t(
                "Summon Aiden from any app with a global hotkey. Start in a Temporary chat, read the reply in a floating mini-modal, attach it to a workspace later, or expand straight into Aiden without interrupting a live stream.",
            ),
            size: FeatureArtSize::Standard,
            tint: "sky",
        },
        GalleryFeature {
            id: "commands",
            group: FeatureGroupId::Control,
            title: "Command Palette",
            description: t("Use Command-K or / for app commands, and $ to attach a reusable skill."),
            size: FeatureArtSize::Standard,
            tint: "periwinkle",
        },
        GalleryFeature {
            id: "chatControls",
            group: FeatureGroupId::Control,
            title: "Settings in chat",
            description: t(
                "Ask how Aiden works or request settings in a conversation. Change theme, memory, Web Search, and skills with real controls. Enabling features needs confirmation; controls for paired devices start off until you allow them in Appearance.",
            ),
            size: FeatureArtSize::Standard,
            tint: "plum",
        },
        GalleryFeature {
            id: "aidenOnTheGo",
            group: FeatureGroupId::Control,
            title: "Aiden On The Go",
            description: FeatureDescription::ForComputer(on_the_go_desc),
            size: FeatureArtSize::Standard,
            tint: "lime",
        },
        GalleryFeature {
            id: "peerProjects",
            group: FeatureGroupId::Control,
            title: "Projects on paired computers",
            description: t(
                "Clone a local repository onto a paired computer from the new-chat computer menu. Choose an approved destination and optionally copy selected environment files. Git credentials stay on each computer; environment files are never selected automatically.",
            ),
            size: FeatureArtSize::Standard,
            tint: "lilac",
        },
        GalleryFeature {
            id: "usage",
            group: FeatureGroupId::Control,
            title: "Private Usage Profile",
            description: t("See on-device activity, token mix, cost coverage, and your top models."),
            size: FeatureArtSize::Standard,
            tint: "sun",
        },
        GalleryFeature {
            id: "permissions",
            group: FeatureGroupId::Control,
            title: "Permissioned by Default",
            description: t("Choose Auto, Ask, or Never ask, per workspace if you like; keys stay encrypted."),
            size: FeatureArtSize::Wide,
            tint: "aqua",
        },
        GalleryFeature {
            id: "themes",
            group: FeatureGroupId::Control,
            title: "Themes & Accessibility",
            description: t("Pick a theme and follow the system, light, or dark appearance."),
            size: FeatureArtSize::Wide,
            tint: "rose",
        },
    ]
}

/// Filters `onboarding_features()` for `caps`, keeping group, title, size, and tint.
pub fn visible_gallery_features(caps: &FeatureCapabilities) -> Vec<GalleryFeature> {
    let all = onboarding_features();
    let input: Vec<OnboardingFeature> =
        all.iter().map(|f| OnboardingFeature { id: f.id.to_owned(), description: f.description.clone() }).collect();
    let visible = visible_onboarding_features(&input, caps);
    visible
        .into_iter()
        .filter_map(|v| {
            let orig = all.iter().find(|f| f.id == v.id)?;
            Some(GalleryFeature {
                id: orig.id,
                group: orig.group,
                title: orig.title,
                description: FeatureDescription::Text(v.description),
                size: orig.size,
                tint: orig.tint,
            })
        })
        .collect()
}

/// Filters a list of gallery features by category group and search query
/// (`filterOnboardingFeatures` in `onboarding-feature-gallery.tsx`).
pub fn filter_gallery_features(
    features: &[GalleryFeature],
    group: Option<FeatureGroupId>,
    query: &str,
    platform: Platform,
) -> Vec<GalleryFeature> {
    let normalized = query.trim().to_lowercase();
    features
        .iter()
        .filter(|feature| {
            if let Some(active_group) = group
                && feature.group != active_group
            {
                return false;
            }
            if normalized.is_empty() {
                return true;
            }
            feature.title.to_lowercase().contains(&normalized)
                || feature.description_for(platform).to_lowercase().contains(&normalized)
        })
        .cloned()
        .collect()
}

/// The command palette tile's platform shortcut labels (`CommandPaletteArt`).
pub const fn command_palette_shortcuts(platform: Platform) -> [&'static str; 5] {
    match platform {
        Platform::MacOs => ["⌘K", "⌘N", "⌘⇧F", "⌘J", "⌘,"],
        Platform::Linux | Platform::Other => ["Ctrl+K", "Ctrl+N", "Ctrl+Shift+F", "Ctrl+J", "Ctrl+,"],
    }
}

/// Key of one gallery tile (`data-onboarding-feature`).
pub fn tile_key(id: &str) -> String {
    format!("onboarding-feature-{id}")
}

/// Key of one tile's code-drawn themed art (`data-onboarding-art`).
pub fn art_key(id: &str) -> String {
    format!("onboarding-art-{id}")
}

/// Key of one tile's hover/focus description layer (`data-onboarding-feature-description`).
pub fn description_key(id: &str) -> String {
    format!("onboarding-feature-desc-{id}")
}

/// The tile's columns in the grid the gallery lays out (`FEATURE_LAYOUTS`).
pub fn tile_span(size: FeatureArtSize, columns: usize) -> usize {
    if columns <= 1 {
        return 1;
    }
    match (size, columns) {
        // `max-[420px]:col-span-1` is handled above; the 2-column breakpoint halves each span.
        (FeatureArtSize::Hero, 2) => 2,
        (FeatureArtSize::Wide, 2) => 2,
        (_, 2) => 1,
        (FeatureArtSize::Hero, _) => 4,
        (FeatureArtSize::Wide, _) => 3,
        (FeatureArtSize::Standard | FeatureArtSize::Tall, _) => 2,
    }
}

/// How many rows a tile spans (`row-span-2` for heroes and talls).
pub const fn tile_row_span(size: FeatureArtSize) -> usize {
    match size {
        FeatureArtSize::Hero | FeatureArtSize::Tall => 2,
        FeatureArtSize::Standard | FeatureArtSize::Wide => 1,
    }
}

/// The grid's column count at `width` (`grid-cols-6 max-[560px]:grid-cols-2 max-[420px]:grid-cols-1`).
pub fn gallery_columns(width: f32) -> usize {
    if width < GALLERY_NARROWEST {
        1
    } else if width < GALLERY_NARROW {
        2
    } else {
        GALLERY_COLUMNS
    }
}

/// One tile's width in `columns`: `span` columns plus the gaps between them.
pub fn tile_width(width: f32, columns: usize, span: usize) -> f32 {
    if columns == 0 {
        return width;
    }
    let column = (width - GALLERY_GAP * (columns.saturating_sub(1) as f32)) / columns as f32;
    (column * span as f32 + GALLERY_GAP * (span.saturating_sub(1) as f32)).max(0.0)
}

/// The tile background: `color-mix(in srgb, var(--oa-tint) 12%, var(--surface-popover))`
/// (10% in dark mode), and 18%/15% while hovered or focused.
pub fn tile_tint(name: &str, p: &aiden_ui::Pal) -> (rune::Color, rune::Color) {
    // The `--bot-avatar-*` hues live on `:root` only; dark surfaces take them as-is.
    let cascade = aiden_theme::statics::Cascade::fallback(aiden_theme::Scheme::Light);
    let tint = cascade.color(&format!("--bot-avatar-{name}")).map(aiden_ui::pal::to_color).unwrap_or(p.popover);
    let (rest, hovered) = if p.dark { (0.10, 0.15) } else { (0.12, 0.18) };
    (srgb_mix(tint, p.popover, rest), srgb_mix(tint, p.popover, hovered))
}

/// `color-mix(in srgb, a P, b)` on Rune's linear colours: `share` of `a` over `b`, interpolated on
/// the sRGB-encoded channels as CSS does (`Color::mix` interpolates in linear light).
fn srgb_mix(a: rune::Color, b: rune::Color, share: f32) -> rune::Color {
    use rune::color::{srgb_decode, srgb_encode};
    let channel = |x: f32, y: f32| srgb_decode(srgb_encode(x) * share + srgb_encode(y) * (1.0 - share));
    rune::Color {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: a.a * share + b.a * (1.0 - share),
    }
}

/// Packs features into the bento's rows: a feature starts a new row when its span no longer
/// fits the current one (`grid-cols-6`'s auto-flow).
pub fn gallery_rows<'a>(features: &[&'a GalleryFeature], columns: usize) -> Vec<Vec<&'a GalleryFeature>> {
    let mut rows: Vec<Vec<&'a GalleryFeature>> = Vec::new();
    let mut used = 0;
    for feature in features {
        let span = tile_span(feature.size, columns);
        if used > 0 && used + span > columns {
            rows.push(Vec::new());
            used = 0;
        }
        if rows.is_empty() {
            rows.push(Vec::new());
        }
        if let Some(row) = rows.last_mut() {
            row.push(feature);
        }
        used += span;
    }
    rows
}

/// Renders the grouped bento gallery (`OnboardingFeatureGallery`) at `width`: six columns of
/// spanning tiles at the tour's size, two below 560 pt and one below 420 pt, each tinted by its
/// feature and revealing its description on hover or keyboard focus.
pub fn gallery_view(features: &[GalleryFeature], platform: Platform, width: f32, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let columns = gallery_columns(width);
    let mut root = col().key("onboarding-bento").w_full().mt(20.0).gap(28.0).pb(4.0);
    for group in FeatureGroupId::ALL {
        let group_features: Vec<&GalleryFeature> = features.iter().filter(|f| f.group == group).collect();
        if group_features.is_empty() {
            continue;
        }
        let header = row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .mb(10.0)
            .px(2.0)
            .child(
                text(group.title())
                    .key(format!("onboarding-feature-group-{}", group.id()))
                    .role("heading")
                    .level(3)
                    .font(t.small_strong)
                    .color(p.text2),
            )
            .child(text(format!("{} features", group_features.len())).font(t.mini).color(p.text3));

        let mut grid = col().key(format!("onboarding-grid-{}", group.id())).w_full().gap(GALLERY_GAP);
        for row_features in gallery_rows(&group_features, columns) {
            let mut band = row().w_full().items_stretch().gap(GALLERY_GAP);
            for feature in row_features {
                band = band.child(gallery_tile(feature, platform, width, columns, look));
            }
            grid = grid.child(band);
        }
        root = root.child(
            col()
                .key(format!("onboarding-section-{}", group.id()))
                .role("region")
                .label(group.title())
                .w_full()
                .child(header)
                .child(grid),
        );
    }
    root
}

/// One bento tile (`<article data-onboarding-feature>`): tinted fill, the code-drawn art and
/// title, and the description layer that replaces them on hover or focus.
fn gallery_tile(feature: &GalleryFeature, platform: Platform, width: f32, columns: usize, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let desc = feature.description_for(platform);
    let span = tile_span(feature.size, columns);
    let (fill, hover_fill) = tile_tint(feature.tint, p);
    let min_h = if tile_row_span(feature.size) == 2 { GALLERY_TALL } else { GALLERY_ROW_MIN };
    let w = tile_width(width, columns, span);
    let art = feature_art(feature, platform, look);
    let title = text(feature.title).font(t.small_strong).color(p.text);

    // The art layer sits behind the description (`absolute inset-0`); it fades out while the
    // tile is hovered or focused.
    let art_layer = col()
        .key(format!("{}-art-layer", tile_key(feature.id)))
        .a11y_hidden()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .padding(12.0)
        .gap(6.0)
        .justify_between()
        .group_opacity(1.0, 0.0)
        .group_motion(look.m.small(), look.m.fast())
        .child(art)
        .child(title.clone());
    // `relative flex min-h-full flex-col justify-end bg-popover p-3 opacity-0
    // group-hover:opacity-100 group-focus:opacity-100`: laid out (so the tile grows to its
    // description) but invisible until the tile is hovered or focused.
    let reveal = col()
        .key(description_key(feature.id))
        .a11y_hidden()
        .w_full()
        .min_h(min_h - 24.0)
        .justify_end()
        .gap(4.0)
        .group_opacity(0.0, 1.0)
        .group_motion(look.m.small(), look.m.fast())
        .child(title)
        .child(text(desc.clone()).font(t.small).color(p.text2).wrap());
    let mut tile = col()
        .key(tile_key(feature.id))
        .role("article")
        .label(format!("{}. {desc}", feature.title))
        .focusable(true)
        .w(w)
        .min_h(min_h)
        .radius(RADII.card)
        .clip_rounded(RADII.card)
        .fill(fill)
        .hover_fill(hover_fill)
        .hover_group()
        .padding(12.0)
        .gap(6.0)
        .child(art_layer)
        .child(reveal);
    for s in p.elevation.control {
        tile = tile.box_shadow(to_shadow(s));
    }
    tile
}

/// Key of the Bot's pointer inside the `botComputers` tile art (`.oa-bc-pointer`).
pub const BOT_COMPUTERS_ART_POINTER_KEY: &str = "onboarding-art-bot-computers-pointer";

/// Code-drawn themed illustration for one tile (never raster assets).
fn feature_art(feature: &GalleryFeature, platform: Platform, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    if feature.id == "botComputers" {
        return bot_computers_art(look);
    }
    if feature.id == "botWatches" {
        return bot_watches_art(look);
    }
    if feature.id == "designMode" {
        return design_mode_art(look);
    }
    if let Some(art) = crate::art::feature_vignette(feature.id, platform, look) {
        return art;
    }
    let mut box_el = row()
        .key(art_key(feature.id))
        .a11y_hidden()
        .w_full()
        .min_h(28.0)
        .radius(RADII.control)
        .fill(p.well)
        .px(8.0)
        .py(6.0)
        .gap(6.0)
        .items_center();
    if feature.id == "commands" {
        box_el = box_el.flex_wrap().gap(4.0).px(6.0);
        for shortcut in command_palette_shortcuts(platform) {
            box_el = box_el.child(
                el().radius(RADII.xs).fill(p.control).px(5.0).py(2.0).child(text(shortcut).font(t.mini).color(p.text2)),
            );
        }
    } else {
        // Pure vector decorative bar (no raster assets).
        box_el = box_el.child(el().h(6.0).w(48.0).radius(RADII.pill).fill(p.control));
    }
    box_el
}

/// `BotComputersArt` (`renderer/components/onboarding-art/control-art.tsx`): the Computer tab bar
/// with "Take over" above a mini macOS screen and the Bot's pointer.
fn bot_computers_art(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let bar = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(6.0)
        .px(8.0)
        .py(5.0)
        .child(el().h(5.0).w(36.0).radius(RADII.pill).fill(p.control))
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(
                    row()
                        .items_center()
                        .gap(3.0)
                        .px(5.0)
                        .py(2.0)
                        .radius(RADII.xs)
                        .fill(p.control)
                        .child(rune::icon(&aiden_icons::lucide::MOUSE_POINTER_CLICK, 10.0).color(p.text2))
                        .child(text("Take over").font(t.mini).color(p.text)),
                )
                .child(rune::icon(&aiden_icons::lucide::PICTURE_IN_PICTURE_2, 10.0).color(p.text3)),
        );
    let guest = col()
        .min_w(0.0)
        .grow(1.0)
        .radius(RADII.xs)
        .fill(p.background)
        .padding(6.0)
        .gap(4.0)
        .child(
            row()
                .items_center()
                .gap(3.0)
                .child(el().w(4.0).h(4.0).radius(RADII.pill).fill(p.text3))
                .child(el().w(4.0).h(4.0).radius(RADII.pill).fill(p.text3))
                .child(el().w(4.0).h(4.0).radius(RADII.pill).fill(p.text3))
                .child(el().h(4.0).w(28.0).radius(RADII.pill).fill(p.control)),
        )
        .child(el().h(4.0).w(72.0).radius(RADII.pill).fill(p.control))
        .child(el().h(4.0).w(54.0).radius(RADII.pill).fill(p.control));
    let pointer = el()
        .key(BOT_COMPUTERS_ART_POINTER_KEY)
        .w(18.0)
        .h(18.0)
        .radius(RADII.pill)
        .fill(p.accent)
        .items_center()
        .justify_center()
        .child(rune::icon(&aiden_icons::lucide::BOT, 10.0).color(p.accent_foreground));
    let screen = col()
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(el().h(4.0).w(14.0).radius(RADII.pill).fill(p.text2))
                .child(el().h(4.0).w(20.0).radius(RADII.pill).fill(p.control)),
        )
        .child(row().w_full().items_end().justify_between().gap(6.0).child(guest).child(pointer));
    col()
        .key(art_key("botComputers"))
        .a11y_hidden()
        .w_full()
        .radius(RADII.control)
        .fill(p.well)
        .child(bar)
        .child(el().w_full().h(1.0).fill(p.separator))
        .child(screen)
}

/// `BotWatchesArt` (`renderer/components/onboarding-art/bot-watches-art.tsx`): cropped Profile
/// watch row ("Calendar · Team events", "Next 2 hours") and test check result.
fn bot_watches_art(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    col()
        .key(art_key("botWatches"))
        .a11y_hidden()
        .w_full()
        .radius(RADII.control)
        .fill(p.well)
        .padding(8.0)
        .gap(6.0)
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(rune::icon(&aiden_icons::lucide::CALENDAR_CLOCK, 11.0).color(p.text2))
                .child(text("Connected-app watches").font(t.mini).color(p.text)),
        )
        .child(
            col()
                .w_full()
                .radius(RADII.xs)
                .fill(p.background)
                .padding(6.0)
                .gap(4.0)
                .child(text("Calendar · Team events").font(t.mini).color(p.text))
                .child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(rune::icon(&aiden_icons::lucide::CHECK, 10.0).color(p.text2))
                        .child(text("Next 2 hours").font(t.mini).color(p.text2)),
                ),
        )
}

/// The Design Mode art's running-app pill ("Running app status").
pub const DESIGN_ART_STATUS_KEY: &str = "onboarding-art-design-status";
/// The Design Mode art's second frame ("Live direction frame /pricing-v2").
pub const DESIGN_ART_DIRECTION_KEY: &str = "onboarding-art-design-direction";
/// The Design Mode art's element popover ("Element inspector popover").
pub const DESIGN_ART_INSPECTOR_KEY: &str = "onboarding-art-design-inspector";

/// A placeholder text line (`Bar`): `share` of its column wide.
fn art_bar(share: f32, height: f32, color: rune::Color) -> El {
    el().w_frac(share).h(height).radius(RADII.pill).fill(color)
}

/// `DesignModeArt` (`renderer/components/onboarding-art/create-art.tsx`): the canvas toolbar and
/// the running app's address over two live route frames, with the element inspector open.
fn design_mode_art(look: &Look) -> El {
    use aiden_icons::lucide;
    let (p, t) = (&look.p, &look.t);
    let tiny = rune::TextStyle { size: 7.0, ..t.mini }.lh(9.0);
    let label = |s: &'static str| text(s).font(tiny.mono()).color(p.text2);
    let raised = |mut surface: El| {
        for shadow in p.elevation.control {
            surface = surface.box_shadow(to_shadow(shadow));
        }
        surface
    };
    let mut toolbar = row().padding(2.0).gap(1.0).radius(RADII.pill).fill(p.popover);
    for (index, icon) in [&lucide::MOUSE_POINTER_2, &lucide::SCAN_SEARCH, &lucide::MESSAGE_CIRCLE, &lucide::SQUARE]
        .into_iter()
        .enumerate()
    {
        let mut tool = el().w(12.0).h(12.0).radius(RADII.pill).items_center().justify_center();
        if index == 1 {
            tool = tool.fill(p.control);
        }
        toolbar = toolbar.child(tool.child(rune::icon(icon, 8.0).color(p.text2)));
    }
    let status = row()
        .key(DESIGN_ART_STATUS_KEY)
        .h(16.0)
        .px(4.0)
        .gap(2.5)
        .items_center()
        .radius(RADII.pill)
        .fill(p.popover)
        .child(el().w(5.0).h(5.0).radius(RADII.pill).fill(p.status(aiden_ui::pal::Tone::Green).ink))
        .child(label("Vite · :5173"));
    let page = col()
        .w(57.0)
        .h(64.0)
        .radius(6.0)
        .fill(p.popover)
        .px(7.0)
        .py(6.0)
        .gap(5.0)
        .child(art_bar(0.62, 6.0, p.text2))
        .child(
            col()
                .w_full()
                .px(6.0)
                .py(5.0)
                .gap(4.0)
                .radius(4.0)
                .fill(p.accent.alpha(0.16))
                .child(art_bar(0.78, 4.0, p.control))
                .child(el().w(28.0).h(8.0).radius(4.0).fill(p.fill_accent.rest)),
        );
    let column = |first: f32, second: f32| {
        col()
            .w(23.5)
            .px(3.0)
            .py(2.0)
            .gap(3.0)
            .radius(3.0)
            .fill(p.background)
            .child(art_bar(first, 3.5, p.text2))
            .child(art_bar(second, 3.5, p.control))
    };
    let direction = row()
        .key(DESIGN_ART_DIRECTION_KEY)
        .w(64.0)
        .h(24.0)
        .radius(6.0)
        .fill(p.popover)
        .px(6.0)
        .py(4.0)
        .gap(5.0)
        .child(column(0.72, 0.9))
        .child(column(0.64, 0.84));
    let token =
        |lead: El, share: f32| row().w_full().items_center().gap(4.0).child(lead).child(art_bar(share, 3.5, p.control));
    let inspector = col()
        .key(DESIGN_ART_INSPECTOR_KEY)
        .w(64.0)
        .px(5.0)
        .py(4.0)
        .gap(3.0)
        .radius(RADII.control)
        .fill(p.popover)
        .child(text("PlanCard").font(tiny.mono()).color(p.text))
        .child(token(el().w(7.0).h(7.0).radius(2.0).fill(p.fill_accent.rest), 0.54))
        .child(token(art_bar(0.22, 3.5, p.text2), 0.46))
        .child(
            row().w_full().justify_end().child(
                row()
                    .h(13.0)
                    .px(5.0)
                    .items_center()
                    .radius(RADII.pill)
                    .fill(p.fill_accent.rest)
                    .child(text("Ask Aiden").font(tiny).color(p.accent_foreground)),
            ),
        );
    col()
        .key(art_key("designMode"))
        .a11y_hidden()
        .w_full()
        .radius(RADII.control)
        .clip_rounded(RADII.control)
        .fill(p.well)
        .padding(4.0)
        .gap(3.0)
        .child(row().gap(4.0).items_center().child(raised(toolbar)).child(raised(status)))
        .child(row().gap(4.0).items_start().child(col().gap(1.0).child(label("/pricing")).child(raised(page))).child(
            col().gap(1.0).child(label("/pricing-v2")).child(raised(direction)).child(raised(inspector).mt(5.0)),
        ))
}
