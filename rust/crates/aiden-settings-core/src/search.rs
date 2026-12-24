//! Row-level Settings search: one index of every setting row, shared by the Settings sidebar and
//! the command palette, so both find the same rows and jump to them the same way.

use std::borrow::Cow;

use aiden_core::Platform;

use crate::search_rows::{SETTINGS_ROWS, SettingsRow};
use crate::section::{
    SettingsCapabilities, SettingsPage, SettingsPageId, SettingsSection, available_settings_pages,
    is_settings_section_available, page_for, settings_tab_label,
};

/// The most rows a search lists.
pub const SETTINGS_SEARCH_LIMIT: usize = 60;

/// Shown under a list [`SETTINGS_SEARCH_LIMIT`] cut short.
pub const NARROW_YOUR_SEARCH: &str = "Narrow your search to see more.";

/// The host feature a section needs, as [`is_settings_section_available`] gates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsCapability {
    ComputerUse,
    Devices,
    BotComputers,
    Hooks,
    McpServer,
    GeminiLive,
    Bots,
}

impl SettingsCapability {
    /// The capability that hides `section`, or `None` for a section every host shows.
    #[must_use]
    pub const fn for_section(section: SettingsSection) -> Option<Self> {
        match section {
            SettingsSection::ComputerUse => Some(Self::ComputerUse),
            SettingsSection::Simulator => Some(Self::Devices),
            SettingsSection::BotComputers => Some(Self::BotComputers),
            SettingsSection::Hooks => Some(Self::Hooks),
            SettingsSection::OtherApps => Some(Self::McpServer),
            SettingsSection::GeminiLive => Some(Self::GeminiLive),
            SettingsSection::Bots | SettingsSection::BotBubbles => Some(Self::Bots),
            _ => None,
        }
    }
}

/// One setting row a search can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSearchEntry {
    /// Unique in the index.
    pub id: Cow<'static, str>,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
    /// `Page / Section`: the tab on a page with tabs, else the heading the row sits under.
    pub breadcrumb: String,
    pub page: SettingsPageId,
    pub section: SettingsSection,
    /// The element key the page draws the row with.
    pub row_key: Cow<'static, str>,
    /// What to show when the page's state hides the row (a budget with nothing to spend on).
    pub fallback_key: Option<&'static str>,
    /// The disclosure to open before the row can show.
    pub collapsible_parent: Option<&'static str>,
    pub required_capability: Option<SettingsCapability>,
}

struct Indexed {
    entry: SettingsSearchEntry,
    title: String,
    /// Title and keywords.
    named: String,
    /// Title, keywords and description.
    own: String,
    breadcrumb: String,
}

/// How well a row matches; lower is better.
fn rank(row: &Indexed, query: &str, terms: &[&str]) -> Option<u8> {
    let all = |haystack: &str| terms.iter().all(|term| haystack.contains(term));
    if row.title.starts_with(query) {
        Some(0)
    } else if row.title.contains(query) {
        Some(1)
    } else if all(&row.title) {
        Some(2)
    } else if all(&row.named) {
        Some(3)
    } else if all(&row.own) {
        Some(4)
    } else if terms.iter().any(|term| row.own.contains(term))
        && terms.iter().all(|term| row.own.contains(term) || row.breadcrumb.contains(term))
    {
        // The page's name narrows a search ("voice sounds") but doesn't match all its rows alone.
        Some(5)
    } else {
        None
    }
}

/// Rows under one breadcrumb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSearchGroup<'a> {
    pub breadcrumb: &'a str,
    pub entries: Vec<&'a SettingsSearchEntry>,
}

/// What a search found: groups in order of their best match, at most [`SETTINGS_SEARCH_LIMIT`]
/// rows in all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsSearchResults<'a> {
    pub groups: Vec<SettingsSearchGroup<'a>>,
    /// Every match, listed or not.
    pub total: usize,
}

impl<'a> SettingsSearchResults<'a> {
    /// The listed rows, top to bottom.
    pub fn entries(&self) -> impl Iterator<Item = &'a SettingsSearchEntry> {
        self.groups.iter().flat_map(|group| group.entries.iter().copied())
    }

    /// The first listed row (what Enter opens).
    #[must_use]
    pub fn first(&self) -> Option<&'a SettingsSearchEntry> {
        self.entries().next()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Whether the limit left matches out, so the list says [`NARROW_YOUR_SEARCH`].
    #[must_use]
    pub fn is_truncated(&self) -> bool {
        self.total > SETTINGS_SEARCH_LIMIT
    }
}

/// The rows this host can show.
pub struct SettingsSearchIndex {
    pages: Vec<SettingsPage>,
    capabilities: SettingsCapabilities,
    rows: Vec<Indexed>,
}

impl std::fmt::Debug for SettingsSearchIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.rows.iter().map(|row| &row.entry.id)).finish()
    }
}

impl SettingsSearchIndex {
    /// Indexes [`SETTINGS_ROWS`] for a host, leaving out sections and rows it doesn't have.
    #[must_use]
    pub fn new(capabilities: &SettingsCapabilities, platform: Platform) -> Self {
        let mut index = Self {
            pages: available_settings_pages(capabilities),
            capabilities: *capabilities,
            rows: Vec::with_capacity(SETTINGS_ROWS.len()),
        };
        for row in SETTINGS_ROWS.iter().filter(|row| row.platform.is_none_or(|only| only == platform)) {
            index.push(row, Cow::Borrowed(row.row_key));
        }
        index
    }

    /// Adds a row whose key is built at run time (a keyboard shortcut); `row.row_key` is ignored.
    pub fn push_keyed(&mut self, row: &SettingsRow, row_key: String) {
        self.push(row, Cow::Owned(row_key));
    }

    fn push(&mut self, row: &SettingsRow, row_key: Cow<'static, str>) {
        if !is_settings_section_available(row.section, &self.capabilities) {
            return;
        }
        let id = page_for(row.section).id;
        let Some(page) = self.pages.iter().find(|page| page.id == id) else { return };
        let tab = settings_tab_label(row.section);
        let place = if page.tabs.len() > 1 && tab != page.title { tab } else { row.group };
        let breadcrumb = if place == page.title { page.title.to_owned() } else { format!("{} / {place}", page.title) };
        let entry = SettingsSearchEntry {
            id: row_key.clone(),
            title: row.title,
            description: row.description,
            keywords: row.keywords,
            breadcrumb,
            page: id,
            section: row.section,
            row_key,
            fallback_key: row.fallback_key,
            collapsible_parent: row.collapsible_parent,
            required_capability: SettingsCapability::for_section(row.section),
        };
        let named = format!("{} {}", row.title, row.keywords.join(" ")).to_lowercase();
        self.rows.push(Indexed {
            title: row.title.to_lowercase(),
            own: format!("{named} {}", row.description.to_lowercase()),
            named,
            breadcrumb: entry.breadcrumb.to_lowercase(),
            entry,
        });
    }

    /// Every row, in sidebar order.
    pub fn entries(&self) -> impl Iterator<Item = &SettingsSearchEntry> {
        self.rows.iter().map(|row| &row.entry)
    }

    /// The row with this id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&SettingsSearchEntry> {
        self.entries().find(|entry| entry.id == id)
    }

    /// The rows every word of `query` matches, best first; none for a blank query.
    #[must_use]
    pub fn search(&self, query: &str) -> SettingsSearchResults<'_> {
        let query = query.trim().to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        if terms.is_empty() {
            return SettingsSearchResults::default();
        }
        let mut hits: Vec<(u8, &SettingsSearchEntry)> =
            self.rows.iter().filter_map(|row| Some((rank(row, &query, &terms)?, &row.entry))).collect();
        let total = hits.len();
        hits.sort_by_key(|(rank, _)| *rank);
        hits.truncate(SETTINGS_SEARCH_LIMIT);
        let mut groups: Vec<SettingsSearchGroup<'_>> = Vec::new();
        for (_, entry) in hits {
            match groups.iter_mut().find(|group| group.breadcrumb == entry.breadcrumb) {
                Some(group) => group.entries.push(entry),
                None => groups.push(SettingsSearchGroup { breadcrumb: &entry.breadcrumb, entries: vec![entry] }),
            }
        }
        SettingsSearchResults { groups, total }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::section::SETTINGS_SECTIONS;

    fn full() -> SettingsCapabilities {
        SettingsCapabilities {
            gemini_live: Some(true),
            bots: Some(true),
            ..SettingsCapabilities::electron(true, true, true, true, true)
        }
    }

    fn index() -> SettingsSearchIndex {
        SettingsSearchIndex::new(&full(), Platform::MacOs)
    }

    fn keys(results: &SettingsSearchResults<'_>) -> Vec<String> {
        results.entries().map(|entry| entry.row_key.to_string()).collect()
    }

    #[test]
    fn every_row_is_unique_and_opens_a_page_this_host_shows() {
        for platform in [Platform::MacOs, Platform::Linux] {
            let index = SettingsSearchIndex::new(&full(), platform);
            let pages = available_settings_pages(&full());
            let mut ids = HashSet::new();
            for entry in index.entries() {
                assert!(ids.insert(entry.id.clone()), "duplicate id {}", entry.id);
                assert!(is_settings_section_available(entry.section, &full()), "{} is unavailable", entry.id);
                let page = pages.iter().find(|page| page.id == entry.page).unwrap();
                assert!(page.tabs.contains(&entry.section), "{} opens no tab of {}", entry.id, page.title);
                assert!(entry.breadcrumb.starts_with(page.title), "{}: {}", entry.id, entry.breadcrumb);
                assert_ne!(entry.collapsible_parent, Some(entry.row_key.as_ref()));
            }
            // Every page a person can open has at least one row; shortcuts come from the registry.
            for page in pages.iter() {
                for tab in &page.tabs {
                    if *tab == SettingsSection::Shortcut {
                        continue;
                    }
                    assert!(index.entries().any(|entry| entry.section == *tab), "{tab:?} has no rows");
                }
            }
        }
    }

    #[test]
    fn a_missing_capability_hides_its_rows_and_no_others() {
        use SettingsCapability as C;
        let off = |capability: C| {
            let mut caps = full();
            match capability {
                C::ComputerUse => caps.computer_use = false,
                C::Devices => caps.devices = false,
                C::BotComputers => caps.bot_computers = false,
                C::Hooks => caps.hooks = false,
                C::McpServer => caps.mcp_server = false,
                C::GeminiLive => caps.gemini_live = Some(false),
                C::Bots => caps.bots = Some(false),
            }
            caps
        };
        for capability in [C::ComputerUse, C::Devices, C::BotComputers, C::Hooks, C::McpServer, C::GeminiLive, C::Bots]
        {
            let caps = off(capability);
            let hidden_by = |section: SettingsSection| {
                SettingsCapability::for_section(section) == Some(capability)
                    || (capability == C::Bots && section == SettingsSection::BotComputers)
            };
            for section in SETTINGS_SECTIONS {
                assert_eq!(
                    !is_settings_section_available(section, &caps),
                    hidden_by(section),
                    "{section:?} without {capability:?}"
                );
            }
            let shown: HashSet<_> =
                SettingsSearchIndex::new(&caps, Platform::MacOs).entries().map(|entry| entry.id.clone()).collect();
            for entry in index().entries() {
                assert_eq!(shown.contains(&entry.id), !hidden_by(entry.section), "{} without {capability:?}", entry.id);
            }
        }
    }

    #[test]
    fn rows_a_platform_lacks_stay_out_of_its_index() {
        let title_bar = "appearance-system-title-bar-row";
        assert!(index().get(title_bar).is_none());
        let linux = SettingsSearchIndex::new(&full(), Platform::Linux);
        assert_eq!(linux.get(title_bar).unwrap().breadcrumb, "Preferences / Appearance");
        assert!(linux.get("providers-foundation-models").is_none());
    }

    #[test]
    fn everyday_words_find_the_exact_row() {
        let index = index();
        for (query, row) in [
            ("compact", "limits-compaction-engine"),
            ("slider", "agent-slider-home-group"),
            ("sandbox", "bot-computers-base-field"),
            ("sound", "sounds"),
            ("play sounds", "sounds"),
            ("dark mode", "appearance-mode"),
            ("telemetry", "about-usage-data-field"),
            ("stop when idle", "bot-computers-idle-stop-field"),
        ] {
            assert!(keys(&index.search(query)).iter().any(|key| key == row), "{query:?} misses {row}");
        }
        assert_eq!(index.search("  Play  Sounds ").first().unwrap().row_key, "sounds");
        assert_eq!(index.search("play sounds").first().unwrap().row_key, "sounds");
        assert!(index.search("   ").is_empty());
        assert!(index.search("zzq-no-match").is_empty());
    }

    #[test]
    fn a_title_match_comes_before_a_keyword_or_description_match() {
        let index = index();
        let voice = index.search("voice");
        assert!(voice.first().unwrap().title.to_lowercase().starts_with("voice"));
        // The page's name narrows a search, but on its own it doesn't list every row of the page.
        let narrowed = index.search("voice sounds");
        assert!(keys(&narrowed).iter().any(|key| key == "sounds"));
        assert!(!keys(&index.search("speech sounds zzq")).iter().any(|key| key == "sounds"));
        assert!(!keys(&index.search("appearance")).iter().any(|key| key == "appearance-busy-send-row"));
    }

    #[test]
    fn hits_are_grouped_by_breadcrumb_and_capped() {
        let mut index = index();
        let results = index.search("dictation");
        let mut seen = HashSet::new();
        for group in &results.groups {
            assert!(seen.insert(group.breadcrumb), "{} listed twice", group.breadcrumb);
            assert!(group.entries.iter().all(|entry| entry.breadcrumb == group.breadcrumb));
        }
        assert!(!results.is_truncated());
        assert_eq!(results.entries().count(), results.total);

        let row = crate::search_rows::settings_row(SettingsSection::Shortcut, "", "Zzq", "In app", "", &[]);
        for n in 0..=SETTINGS_SEARCH_LIMIT {
            index.push_keyed(&row, format!("shortcut-{n}"));
        }
        let results = index.search("zzq");
        assert_eq!(results.entries().count(), SETTINGS_SEARCH_LIMIT);
        assert_eq!(results.total, SETTINGS_SEARCH_LIMIT + 1);
        assert!(results.is_truncated());
    }

    #[test]
    fn a_page_left_with_one_tab_names_its_rows_by_heading() {
        let caps = SettingsCapabilities { bots: Some(false), bot_computers: false, devices: false, ..full() };
        let index = SettingsSearchIndex::new(&caps, Platform::MacOs);
        // `Devices & Bots` with only Computer Use left is titled by that tab.
        assert_eq!(index.get("computer-use-enable-field").unwrap().breadcrumb, "Computer Use");
        let both = self::index();
        assert_eq!(both.get("computer-use-enable-field").unwrap().breadcrumb, "Devices & Bots / Computer Use");
        assert_eq!(both.get("approval-mode").unwrap().breadcrumb, "Approvals & Automation / Approvals");
    }
}
