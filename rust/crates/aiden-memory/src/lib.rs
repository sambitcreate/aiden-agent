//! SQLite memory: the shared read/write facts store, memory policy, shared surface identity
//! and the context projection (`main/services/memory-store.ts`, `memory-policy.ts`,
//! `memory-shared.ts`, `memory-context.ts`).
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port/storage.md 3.9). The read-only v0.1 reader
//! stays for prompt context; [`MemoryStore`] adds the writes, migrations, legacy imports and
//! scope aliases the desktop and the CLI share.

#![forbid(unsafe_code)]

pub mod context;
mod document_index;
mod fact_archive;
pub mod folder_moves;
pub mod policy;
pub mod shared;
pub mod store;
pub mod workspace_facts;
pub mod writer;

pub use context::{
    DEFAULT_CHAT_WORKSPACE_ID, FORGET_MEMORY_TOOL_NAME, MEMORY_EXTENSION_ID, MemoryApproval, MemoryApprovalAnswer,
    MemoryArtifact, MemoryAttachment, MemoryChat, MemoryChatMessage, MemoryExtension, MemoryProposal, MemoryRemoval,
    MemoryVisual, RECALL_MEMORY_TOOL_NAME, REMEMBER_MEMORY_TOOL_NAME, approved_memory_fact_lines,
    authorize_memory_proposal, authorize_memory_removal, create_memory_extension, format_always_on_memory,
    format_memory_fact_line, memory_approval_summary, memory_metadata_for_chat, memory_provenance_for_generation,
    memory_scope_for_chat, memory_tool_approval_summary, memory_tools, parse_memory_proposal,
    persisted_chat_workspace_id, prepare_memory_approval,
};
pub use folder_moves::{
    FOLDER_MEMORY_MOVES_FILE_NAME, FileFolderMemoryMovesDeps, FolderMemoryMove, FolderMemoryMoveIntent,
    FolderMemoryMoves, FolderMemoryMovesDeps, begin_folder_memory_move, parse_folder_memory_moves,
};
pub use policy::{MemoryPolicyReader, memory_enabled_for_chat, memory_globally_enabled, memory_workspace_enabled};
pub use shared::{
    AIDEN_CONFIG_DIR_ENV, AIDEN_DIR_NAME, aiden_config_dir, canonical_workspace_path, legacy_cli_workspace_scope_id,
    shared_memory_root, shared_workspace_scope_id,
};
pub use store::{
    ChatMessageHit, DEFAULT_BUSY_TIMEOUT_MS, MAIN_MEMORY_BUSY_TIMEOUT_MS, MAX_CHAT_MESSAGE_HITS,
    MEMORY_DATABASE_FILENAME, MemoryConnectionPragmas, MemoryError, MemoryFact, MemoryProvenance, MemoryReader,
    MemoryRecallResult, MemorySearchResult, fts_query, normalize_memory_text,
};
pub use workspace_facts::{MemoryWorkspaceRecord, WorkspaceMemoryFactView, WorkspaceMemoryFacts};
pub use writer::{
    MAX_CHAT_DOCUMENTS, MAX_PREPARED_CHAT_CACHES, MAX_SCOPE_DOCUMENTS, MAX_SCOPE_FACTS, MemoryFactInput,
    MemoryImportSource, MemoryIndexResult, MemoryMetadataInput, MemoryScope, MemoryStore, ScopeAlias,
};
