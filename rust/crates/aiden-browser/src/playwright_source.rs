//! Playwright's injected locator runtime, shipped offline with the app
//! (`main/services/browser/playwright-source.generated.ts`, Playwright 1.62.1, Apache-2.0; see
//! `assets/PLAYWRIGHT-LICENSE`). Extracted byte-for-byte from the generated TS string.

/// `playwrightInjectedSource`.
pub const PLAYWRIGHT_INJECTED_SOURCE: &str = include_str!("../assets/playwright-injected.js");
