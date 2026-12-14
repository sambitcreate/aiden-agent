//! One-shot commit + finalize + recovery-preservation transaction state machine
//! (1:1 port of `main/services/subagents/subagent-file-mutation-transaction.ts`).

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::file_mutation::io::{MutatorClientStateKind, SubagentFileMutationCommit, SubagentFileMutatorError};

/// How one approved file mutation ended, after its one-shot approval was spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentFileMutationOutcome {
    Committed,
    RecoveryKept,
    CleanupUnknown,
    NotCommitted(SubagentFileMutatorError),
    Unknown(SubagentFileMutatorError),
}

impl SubagentFileMutationOutcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::RecoveryKept => "recovery_kept",
            Self::CleanupUnknown => "cleanup_unknown",
            Self::NotCommitted(_) => "not_committed",
            Self::Unknown(_) => "unknown",
        }
    }
}

#[async_trait]
pub trait FileMutationTransactionClient: Send + Sync {
    fn current_state(&self) -> MutatorClientStateKind;
    async fn commit(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<SubagentFileMutationCommit, SubagentFileMutatorError>;
    async fn finalize(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError>;
    async fn preserve(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError>;
}

async fn preserve_recovery(client: &dyn FileMutationTransactionClient, effect_id: &str) -> bool {
    let state = client.current_state();
    if state != MutatorClientStateKind::Committed && state != MutatorClientStateKind::Indeterminate {
        return false;
    }
    client.preserve(effect_id, None).await.is_ok()
}

/// Commits a prepared mutation, then finalizes it, keeping recovery evidence on any failure
/// (`commitSubagentFileMutation`).
pub async fn commit_subagent_file_mutation(
    client: &dyn FileMutationTransactionClient,
    effect_id: &str,
    cancel: Option<&CancellationToken>,
) -> SubagentFileMutationOutcome {
    let committed = match client.commit(effect_id, cancel).await {
        Ok(c) => c,
        Err(error) => {
            let state = client.current_state();
            let unknown = state == MutatorClientStateKind::Committed || state == MutatorClientStateKind::Indeterminate;
            let _ = preserve_recovery(client, effect_id).await;
            return if unknown {
                SubagentFileMutationOutcome::Unknown(error)
            } else {
                SubagentFileMutationOutcome::NotCommitted(error)
            };
        }
    };
    if committed.recovery_name.is_none() {
        return SubagentFileMutationOutcome::Committed;
    }
    match client.finalize(effect_id, None).await {
        Ok(()) => SubagentFileMutationOutcome::Committed,
        Err(_) => {
            if preserve_recovery(client, effect_id).await {
                SubagentFileMutationOutcome::RecoveryKept
            } else {
                SubagentFileMutationOutcome::CleanupUnknown
            }
        }
    }
}
