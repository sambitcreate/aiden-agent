//! 1:1 Rust port of `renderer/lib/hosts/remote-turn-selection.ts`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::hosts::host_chat_adapter::HostTurnModel;
use crate::hosts::host_resources::{HostModel, HostModelCatalog, HostModelChoice, find_host_model};

/// `RemoteTurnPick`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteTurnPick {
    pub model: Option<HostModelChoice>,
    pub thinking_level: Option<String>,
}

/// `RemoteTurnExtras`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteTurnExtras {
    pub model: Option<HostTurnModel>,
    pub thinking_level: Option<String>,
}

/// `RemoteTurnSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTurnSelection {
    pub model: Option<HostModelChoice>,
    pub host_model: Option<HostModel>,
    pub levels: Vec<String>,
    pub thinking_level: Option<String>,
    pub can_disable: bool,
    pub extras: RemoteTurnExtras,
}

fn same_model(a: Option<&HostModelChoice>, b: Option<&HostModelChoice>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.provider_id == b.provider_id && a.model_id == b.model_id)
}

/// `resolveRemoteTurnSelection`.
pub fn resolve_remote_turn_selection(
    catalog: Option<&HostModelCatalog>,
    chat_model: Option<&HostModelChoice>,
    pick: &RemoteTurnPick,
) -> RemoteTurnSelection {
    let picked =
        pick.model.as_ref().filter(|m| catalog.is_none() || find_host_model(catalog, Some(m)).is_some()).cloned();
    let model = picked.clone().or_else(|| chat_model.cloned());
    let host_model = find_host_model(catalog, model.as_ref()).cloned();
    let levels = host_model.as_ref().map(|m| m.thinking_levels.clone()).unwrap_or_default();
    let picked_level = pick.thinking_level.as_ref().filter(|lvl| levels.iter().any(|l| l == *lvl)).cloned();
    let thinking_level = picked_level
        .clone()
        .or_else(|| host_model.as_ref().and_then(|m| m.default_thinking_level.clone()))
        .or_else(|| levels.first().cloned());
    let can_disable = host_model.as_ref().map(|m| m.thinking_can_disable).unwrap_or(true);
    let extras = RemoteTurnExtras {
        model: picked
            .filter(|p| !same_model(Some(p), chat_model))
            .map(|p| HostTurnModel { provider_id: p.provider_id, model_id: p.model_id }),
        thinking_level: picked_level,
    };
    RemoteTurnSelection { model, host_model, levels, thinking_level, can_disable, extras }
}

/// In-memory store keeping per-remote-chat picks while Aiden runs.
#[derive(Default)]
pub struct RemoteTurnPickStore {
    picks: Mutex<BTreeMap<String, RemoteTurnPick>>,
}

impl RemoteTurnPickStore {
    pub fn get(&self, key: &str) -> RemoteTurnPick {
        self.picks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned().unwrap_or_default()
    }

    pub fn set(&self, key: &str, pick: RemoteTurnPick) {
        self.picks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key.to_owned(), pick);
    }
}
