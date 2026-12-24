//! `hook.propose`: a workspace hook an agent wrote, or a saved hook it asks to turn on.

use std::collections::BTreeSet;

use aiden_hooks::service::{HookOrigin, HookProposalInput, HookService};
use aiden_hooks::types::{HookScope, HookScopeKind, HookStatus};
use aiden_json::Value;

use super::{Approved, Committed, done, strings, writable_folder};
use crate::app::App;
use crate::hosts::settings::{hooks_supported, run_hooks_async};

pub fn apply(s: &mut App, change: &Approved) -> Committed {
    if !hooks_supported() {
        return Err("Hooks are not supported on this platform.".to_owned());
    }
    let service = s.hooks.clone();
    let outcome = if change.text("operation") == Some("enable") {
        enable(s, &service, change)
    } else {
        save(s, &service, change)
    };
    crate::chat_hooks::invalidate_overview();
    s.sync();
    outcome
}

/// A scope's stored name.
pub fn scope_name(scope: &HookScope) -> &'static str {
    match scope.kind() {
        HookScopeKind::Global => "global",
        HookScopeKind::Workspace => "workspace",
        HookScopeKind::Chat => "chat",
        HookScopeKind::Bot => "bot",
    }
}

fn enable(s: &App, service: &HookService, change: &Approved) -> Committed {
    let (id, digest) = (change.need("hookId")?, change.need("expectedDigest")?);
    let scopes = match change.text("workspaceId") {
        Some(workspace) => {
            let (folder, _) =
                writable_folder(s, workspace).map_err(|_| "Workspace folder is no longer available.".to_owned())?;
            Some([HookScope::Global, HookScope::Workspace { workspace_root: folder }])
        }
        None => None,
    };
    let hooks = run_hooks_async(service.list_hooks(scopes.as_ref().map(<[_; 2]>::as_slice)))?.hooks;
    let hook = hooks
        .iter()
        .find(|hook| hook.id == id && hook.status != HookStatus::Unsupported)
        .ok_or_else(|| format!("Hook \"{id}\" is no longer available."))?;
    let moved = |what: &str| Err(format!("Hook {what} changed since this proposal was shown; review it again."));
    if change.text("expectedScope").is_some_and(|scope| scope != scope_name(&hook.scope)) {
        return moved("scope");
    }
    if change.text("expectedMatcher").is_some_and(|matcher| matcher != hook.matcher) {
        return moved("matcher");
    }
    if let Some(expected) = change.payload.get("expectedEnvAllow") {
        let now: BTreeSet<String> = hook.handler.env_allow.iter().flatten().cloned().collect();
        if now != strings(Some(expected)).into_iter().collect() {
            return moved("environment allowlist");
        }
    }
    run_hooks_async(service.approve_digest(id, digest))?;
    done(format!("Enabled and trusted hook \"{id}\" live."))
}

fn save(s: &App, service: &HookService, change: &Approved) -> Committed {
    if change.text("scope") == Some("global") {
        return Err("Global hooks can only be added from Settings.".to_owned());
    }
    let workspace = change.text("workspaceId").ok_or("Missing workspaceId for workspace hook.")?;
    let (folder, _) = writable_folder(s, workspace)?;
    let event = change.need("event")?;
    let expected = change.text("expectedDigest");
    let done_message = format!("Saved and trusted workspace hook for {event} (sealed in hooks-trust.json).");

    // The hook service still holds the proposal the card was made from, scripts pinned.
    let staged = change
        .text("hookProposalId")
        .and_then(|id| service.list_proposals().into_iter().find(|proposal| proposal.id == id));
    if let Some(staged) = staged {
        if expected.is_some_and(|expected| expected != staged.digest) {
            return Err("Hook proposal digest mismatch; propose it again.".to_owned());
        }
        run_hooks_async(service.approve_proposal(&staged.id))?;
        return done(done_message);
    }

    // It is gone after a restart: read the scripts again and require the same digest.
    let expected = expected.ok_or("Hook proposal is missing its pinned script digest; propose it again.")?;
    let mut handler = serde_json::Map::new();
    handler.insert("type".to_owned(), "command".into());
    handler.insert("command".to_owned(), change.need("command")?.into());
    if let Some(seconds) = change.payload.get("timeoutSeconds").and_then(Value::as_i64) {
        handler.insert("timeout".to_owned(), seconds.into());
    }
    if let Some(fail_closed) = change.payload.get("failClosed").and_then(Value::as_bool) {
        handler.insert("failClosed".to_owned(), fail_closed.into());
    }
    let staged = run_hooks_async(service.propose_hook(HookProposalInput {
        scope: HookScope::Workspace { workspace_root: folder },
        event: event.to_owned(),
        matcher: change.text("matcher").filter(|text| !text.is_empty()).map(str::to_owned),
        handler: Some(handler.into()),
        name: change.text("name").filter(|text| !text.is_empty()).map(str::to_owned),
        existing_id: None,
        delete: false,
        origin: HookOrigin::Agent,
    }))?;
    if staged.digest != expected {
        service.reject_proposal(&staged.id);
        return Err("The hook or a script it runs changed after it was proposed; propose it again.".to_owned());
    }
    run_hooks_async(service.approve_proposal(&staged.id))?;
    done(done_message)
}
