//! The page registry: pages other feature crates draw (Providers from
//! `aiden-feature-providers`) are mounted by the app, so no feature depends on another.

use aiden_settings_core::{SettingsPageId, SettingsSection};
use rune::El;

use crate::Look;

/// Draws a page's body for the section it shows.
pub type PageView<H> = fn(&H, SettingsSection, &Look) -> El;

/// Opens a disclosure on a registered page.
pub type OpenDisclosure<H> = fn(&mut H);

/// Pages the app registered for Settings, by page.
pub struct PageRegistry<H> {
    pages: Vec<(SettingsPageId, PageView<H>)>,
    disclosures: Vec<(&'static str, OpenDisclosure<H>)>,
}

impl<H> std::fmt::Debug for PageRegistry<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.pages.iter().map(|(id, _)| id)).finish()
    }
}

impl<H> Default for PageRegistry<H> {
    fn default() -> Self {
        Self { pages: Vec::new(), disclosures: Vec::new() }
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

    /// The view registered for `page`.
    pub fn get(&self, page: SettingsPageId) -> Option<PageView<H>> {
        self.pages.iter().find(|(id, _)| *id == page).map(|(_, view)| *view)
    }
}
