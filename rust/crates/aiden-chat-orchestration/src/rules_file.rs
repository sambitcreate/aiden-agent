//! The `tool-approval-rules.json` adapter (D22): the approval rule book's store is an aiden-fs
//! `DataStore` in the app's data folder, using aiden-approvals' codec (normalize on read, reload
//! before write, 512 KiB cap, mode 0600). "Always in this workspace" grants persist there, in
//! the exact bytes the TS loader reads back unchanged; "this chat" grants stay in memory.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::rules::{
    NewId, NowMs, RulesStore, TOOL_APPROVAL_RULES_FILE, ToolApprovalRuleBook, empty_tool_approval_rules_document,
    rules_data_store_options,
};
use aiden_core::{Clock, IdSource};
use aiden_fs::DataStore;

/// The rules file's store under `data_root`.
pub fn open_rules_store(data_root: impl Into<PathBuf>) -> Arc<dyn RulesStore> {
    Arc::new(DataStore::at(
        TOOL_APPROVAL_RULES_FILE,
        empty_tool_approval_rules_document(),
        data_root.into(),
        rules_data_store_options(),
    ))
}

/// The rule book over the rules file, stamping rules from `clock` and naming them from `ids`.
pub fn open_rule_book(
    data_root: impl Into<PathBuf>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
) -> ToolApprovalRuleBook {
    let now: NowMs = Arc::new(move || clock.now_ms());
    let new_id: NewId = Arc::new(move || ids.uuid());
    ToolApprovalRuleBook::new(open_rules_store(data_root), Some(now), Some(new_id), None)
}
