//! The page registry: pages other feature crates draw (Providers from
//! `aiden-feature-providers`) are mounted by the app, so no feature depends on another.

use aiden_settings_core::{SettingsPageId, SettingsSection};
use rune::El;

use crate::Look;

/// Draws a page's body for the section it shows.
pub type PageView<H> = fn(&H, SettingsSection, &Look) -> El;

/// Opens a disclosure on a registered page.
pub type OpenDisclosure<H> = fn(&mut H);

/// Whether something open in a registered page's section takes the whole page's place.
pub type SubpageOpen<H> = fn(&H) -> bool;

/// Pages the app registered for Settings, by page.
pub struct PageRegistry<H> {
    pages: Vec<(SettingsPageId, PageView<H>)>,
    disclosures: Vec<(&'static str, OpenDisclosure<H>)>,
    subpages: Vec<(SettingsSection, SubpageOpen<H>)>,
}

impl<H> std::fmt::Debug for PageRegistry<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.pages.iter().map(|(id, _)| id)).finish()
    }
}

impl<H> Default for PageRegistry<H> {
    fn default() -> Self {
        Self { pages: Vec::new(), disclosures: Vec::new(), subpages: Vec::new() }
    }
}

impl<H> PageRegistry<H> {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) the view for `page`.
    pub fn register(&mut self, page: SettingsPageId, view: PageView<H>) -> &mut Self {
        self.pages.retain(|(id, _)| *id != page);
        self.pages.push((page, view));
        self
    }

    /// Registers how to open the disclosure keyed `key` on a registered page, so a search can
    /// jump to a row inside it.
    pub fn register_disclosure(&mut self, key: &'static str, open: OpenDisclosure<H>) -> &mut Self {
        self.disclosures.push((key, open));
        self
    }

    /// Opens the disclosure keyed `key`, if a registered page has it.
    pub fn disclosure(&self, key: &str) -> Option<OpenDisclosure<H>> {
        self.disclosures.iter().find(|(id, _)| *id == key).map(|(_, open)| *open)
    }

    /// Registers how to tell that `section` shows a subpage, so the shell leaves out the page's
    /// heading and tabs.
    pub fn register_subpage(&mut self, section: SettingsSection, open: SubpageOpen<H>) -> &mut Self {
        self.subpages.push((section, open));
        self
    }

    /// Whether `section` of a registered page shows a subpage.
    pub fn subpage_open(&self, host: &H, section: SettingsSection) -> bool {
        self.subpages.iter().any(|(id, open)| *id == section && open(host))
    }

    /// The view registered for `page`.
    pub fn get(&self, page: SettingsPageId) -> Option<PageView<H>> {
        self.pages.iter().find(|(id, _)| *id == page).map(|(_, view)| *view)
    }
}
