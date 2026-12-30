//! Settings → Web Search (`web-search-settings.tsx`, `web-search-key-pool.tsx`,
//! `web-page-settings.tsx`).

pub mod key_pool;
pub mod model;
mod setup_dialog;
pub mod view;
pub mod web_page;

pub use key_pool::{KeyPoolListCallbacks, KeyPoolSlot, web_search_key_pool_editor, web_search_key_pool_list};
pub use model::{
    CLOUDFLARE_CLAIRIC_MODEL, DEFAULT_FALLBACK_ON, OPENAI_EXISTING_AUTH_CONSENT_COPY, WebExtractModelDefinition,
    WebFetchExtractSettingsDoc, WebFetchExtractState, WebFetchSettingsDoc, WebFetchSnapshot, WebPageUi,
    WebSearchDialogUi, WebSearchExistingAuthModelView, WebSearchExistingAuthOptionView,
    WebSearchExistingAuthStatusView, WebSearchExistingAuthView, WebSearchFilter, WebSearchKeyPoolUi,
    WebSearchProviderView, WebSearchRouteReadinessView, WebSearchSettingsView, WebSearchSnapshot, WebSearchUi,
    normalize_web_extract_account_id, route_for_selection, web_extract_status, web_search_key_pool_entry_status,
};
pub use view::{
    ADD_ROUTE_SELECT_KEY, BROWSE_PROVIDERS_KEY, BROWSER_HEADING_KEY, BROWSER_SEARCH_KEY, DETAIL_HEADING_KEY,
    DIALOG_ENDPOINT_INPUT_KEY, DIALOG_KEY_INPUT_KEY, DIALOG_ZONE_INPUT_KEY, EXISTING_AUTH_MODEL_SELECT_KEY,
    FIXED_PROVIDER_SELECT_KEY, MASTER_SWITCH_KEY, MORE_PROVIDERS_TOGGLE_KEY, ROUTING_TOGGLE_KEY, SETUP_DIALOG_KEY,
    WEB_SEARCH_PAGE_KEY, body, ensure_loaded, overlays, page,
};
pub use web_page::{
    WEB_PAGE_ACCOUNT_CANCEL_KEY, WEB_PAGE_ACCOUNT_INPUT_KEY, WEB_PAGE_ACCOUNT_SAVE_KEY, WEB_PAGE_EXTRACT_SWITCH_KEY,
    WEB_PAGE_READ_SWITCH_KEY, WEB_PAGE_SECTION_KEY, WEB_PAGE_SETUP_BUTTON_KEY, sync_web_page_ui, web_page_settings,
};
