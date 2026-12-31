//! The folders a Bot may read and change (`botFileLocations` in
//! `bot-runtime/bot-tool-sources-main.ts` and `resolveBotRuntimeApprovedRoots` in
//! `bot-runtime-authority-main.ts`).
//!
//! Every location comes from the admitted authority. A grant whose approved folder is gone, moved or
//! was re-approved under another policy fails the whole turn instead of being dropped silently.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bot_runtime::bot_access_target::BotAccessTargetDeps;
use aiden_bot_runtime::bot_run_access::{BotRunAccess, BotRunAccessGrant, RunAccessIdentity, RunAccessOwner};
use aiden_bot_runtime::error::BotError;
use aiden_bots::capability::inventory_support::BotApprovedLocationInput;
use aiden_bots::capability::shared::{bot_capability_facts_fingerprint, bot_full_computer_label};
use aiden_bots::file_tool_router::{
    BotFileToolAccess, BotFileToolLocation, PinnedWorkspaceRootIdentity, bot_access_private_roots,
};
use aiden_bots::plans::domain as plans;
use aiden_bots::plans::model::{AccessIdentity, PlanFileAccess};
use aiden_bots::plans::{BotRunAccessPort, PlanError};
use aiden_bots::runtime_authority::BotRuntimeEffectiveAuthority;
use aiden_json::Object;
use aiden_remote_host::handles::{ApprovedRootView, SystemFilesystem, verify_approved_root_identity};
use aiden_remote_host::state::{STATE_FILE, STATE_MAX_BYTES, parse_state_document};
use serde_json::json;

/// `BOT_HOME_LOCATION_ID`.
pub const BOT_HOME_LOCATION_ID: &str = "builtin.bot_home.v1";

/// The folders the person approved, as the Remote state document stores them. No document yet means
/// none are approved; one that cannot be read, a link in its place included, is an error, never an empty
/// list.
pub fn stored_approved_roots(user_data: &Path) -> Result<Vec<ApprovedRootView>, String> {
    Ok(stored_root_objects(user_data)?.into_iter().map(|(root, _)| root).collect())
}

/// [`stored_approved_roots`], each with the saved object it was read from.
pub(super) fn stored_root_objects(user_data: &Path) -> Result<Vec<(ApprovedRootView, Object)>, String> {
    let path = user_data.join(STATE_FILE);
    let bytes = match aiden_fs::read::read_regular_file(&path, Some(STATE_MAX_BYTES), None) {
        Ok(bytes) => bytes,
        Err(error) if error.is_not_found() => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    let value = aiden_json::parse(text).map_err(|error| error.to_string())?;
    let document = parse_state_document(&value, Some("")).map_err(|error| error.to_string())?;
    Ok(document
        .approved_roots
        .into_iter()
        .filter_map(|object| Some((ApprovedRootView::from_object(&object)?, object)))
        .collect())
}

fn scope_fingerprint(root: &ApprovedRootView) -> String {
    bot_capability_facts_fingerprint(&json!({
        "device": root.device,
        "inode": root.inode,
        "policyRevision": root.policy_revision,
    }))
}

/// `listApprovedLocations`: what Custom access may offer.
pub fn approved_location_inventory(user_data: &Path) -> Result<Vec<BotApprovedLocationInput>, String> {
    Ok(stored_approved_roots(user_data)?
        .into_iter()
        .map(|root| BotApprovedLocationInput {
            scope_fingerprint: scope_fingerprint(&root),
            source_id: root.id,
            label: root.label,
            description: Some(format!("A folder approved on this {}.", local_noun())),
            available: true,
        })
        .collect())
}

fn local_noun() -> &'static str {
    aiden_bots::plans::model::local_computer_noun()
}

/// `botFileLocations(admission)`.
pub fn bot_file_locations(
    authority: &BotRuntimeEffectiveAuthority,
    user_data: &Path,
) -> Result<Vec<BotFileToolLocation>, String> {
    let mut locations = Vec::new();
    if authority.files.bot_home {
        locations.push(BotFileToolLocation {
            id: BOT_HOME_LOCATION_ID.to_owned(),
            label: "Bot folder".to_owned(),
            root: PathBuf::from(&authority.working_directory),
            expected_identity: Some(PinnedWorkspaceRootIdentity {
                device: authority.managed_home.incarnation.device.clone(),
                inode: authority.managed_home.incarnation.inode.clone(),
            }),
            access: None,
        });
    }
    if let Some(full_mac) = &authority.files.full_mac {
        locations.push(BotFileToolLocation {
            id: full_mac.source_id.clone(),
            label: bot_full_computer_label(Some(super::authority::current_capability_authority_platform())),
            root: PathBuf::from("/"),
            expected_identity: None,
            access: None,
        });
    }
    if authority.files.approved_locations.is_empty() {
        return Ok(locations);
    }
    let roots = stored_approved_roots(user_data)?;
    for grant in &authority.files.approved_locations {
        let candidate = roots
            .iter()
            .find(|root| root.id == grant.source_id)
            .ok_or_else(|| "A selected Bot file location is no longer available.".to_owned())?;
        let live = verify_approved_root_identity(&SystemFilesystem, candidate, &user_data.to_string_lossy())
            .filter(|_| scope_fingerprint(candidate) == grant.scope_fingerprint)
            .ok_or_else(|| "A selected Bot file location changed and must be reviewed.".to_owned())?;
        locations.push(BotFileToolLocation {
            id: grant.source_id.clone(),
            label: candidate.label.clone(),
            root: PathBuf::from(live.root),
            expected_identity: Some(PinnedWorkspaceRootIdentity { device: live.device, inode: live.inode }),
            access: None,
        });
    }
    Ok(locations)
}

fn target_root(root: ApprovedRootView) -> plans::ApprovedRoot {
    plans::ApprovedRoot {
        id: root.id,
        folder_path: root.folder_path,
        device: Some(root.device),
        inode: Some(root.inode),
    }
}

/// The same folders as the plans domain types them.
pub fn plan_file_locations(
    authority: &BotRuntimeEffectiveAuthority,
    user_data: &Path,
) -> Result<Vec<plans::BotFileToolLocation>, String> {
    Ok(bot_file_locations(authority, user_data)?
        .into_iter()
        .map(|location| plans::BotFileToolLocation {
            id: location.id,
            label: location.label,
            root: location.root,
            access: location.access.map(|access| match access {
                BotFileToolAccess::Read => PlanFileAccess::Read,
                BotFileToolAccess::Write => PlanFileAccess::Write,
            }),
            expected_identity: location
                .expected_identity
                .map(|id| AccessIdentity { device: id.device, inode: id.inode }),
        })
        .collect())
}

/// `resolveBotAccessTarget` ports for an access card.
pub fn access_target_deps(home: PathBuf, user_data: PathBuf, config_dir: PathBuf) -> BotAccessTargetDeps {
    let roots_dir = user_data.clone();
    BotAccessTargetDeps::new(
        move || home.clone(),
        move || bot_access_private_roots(&user_data, &config_dir),
        move || {
            stored_approved_roots(&roots_dir)
                .map(|roots| roots.into_iter().map(target_root).collect())
                .map_err(BotError::new)
        },
    )
}

/// `resolveBotAccessTarget` ports for a plan's folders.
pub fn plan_target_deps(home: PathBuf, user_data: PathBuf, config_dir: PathBuf) -> plans::BotAccessTargetDeps {
    let roots_dir = user_data.clone();
    plans::BotAccessTargetDeps::new(
        move || home.clone(),
        move || bot_access_private_roots(&user_data, &config_dir),
        move || {
            stored_approved_roots(&roots_dir)
                .map(|roots| roots.into_iter().map(target_root).collect())
                .map_err(PlanError::new)
        },
    )
}

/// The plans' view of the one [`BotRunAccess`] the file tools read, so a folder a plan was allowed is
/// a folder its run can open.
pub struct SharedPlanRunAccess(pub Arc<BotRunAccess>);

fn runtime_owner(owner: &plans::RunAccessOwner) -> RunAccessOwner {
    let kind = match owner.kind {
        plans::RunAccessOwnerKind::Access => "access",
        plans::RunAccessOwnerKind::Plan => "plan",
    };
    RunAccessOwner { kind: kind.to_owned(), id: owner.id.clone() }
}

impl BotRunAccessPort for SharedPlanRunAccess {
    fn grant(&self, bot_id: &str, grant: plans::RunAccessGrant) -> Result<(), PlanError> {
        let grant = BotRunAccessGrant {
            request_ids: grant.request_ids,
            target: grant.target,
            key: grant.key,
            root: grant.root,
            label: grant.label,
            identity: grant.identity.map(|id| RunAccessIdentity { device: id.device, inode: id.inode }),
            policy_revision: grant.policy_revision,
            access: match grant.access {
                PlanFileAccess::Read => BotFileToolAccess::Read,
                PlanFileAccess::Write => BotFileToolAccess::Write,
            },
            owner: runtime_owner(&grant.owner),
            expires_at: grant.expires_at,
            granted_at: grant.granted_at,
        };
        self.0.grant(bot_id, grant).map_err(|error| PlanError::new(error.message().to_owned()))
    }

    fn location(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        policy_revision: &str,
    ) -> Option<plans::RunAccessLocation> {
        self.0.location(bot_id, request_ids, policy_revision).map(|location| plans::RunAccessLocation {
            id: location.id,
            label: location.label,
            root: location.root.to_string_lossy().into_owned(),
            access: match location.access {
                Some(BotFileToolAccess::Read) => PlanFileAccess::Read,
                _ => PlanFileAccess::Write,
            },
            expected_identity: location
                .expected_identity
                .map(|id| AccessIdentity { device: id.device, inode: id.inode }),
        })
    }

    fn revoke_owner(&self, bot_id: &str, owner: plans::RunAccessOwner) {
        self.0.revoke_owner(bot_id, runtime_owner(&owner));
    }

    fn clear_bot(&self, bot_id: &str) {
        self.0.clear_bot(bot_id);
    }

    fn clear_all(&self) {
        self.0.clear_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `aiden-remote-state.ts` reads the state only as a regular file of at most 512 KiB, so a Bot is
    /// offered no folders from another file.
    #[test]
    fn a_link_or_an_oversized_file_in_place_of_the_remote_state_offers_no_folders() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(stored_approved_roots(folder.path()).map(|roots| roots.len()), Ok(0), "no state yet");
        let (state, elsewhere) = (folder.path().join(STATE_FILE), folder.path().join("elsewhere.json"));
        std::fs::write(
            &elsewhere,
            r#"{"version":1,"instanceId":"this-computer","enabled":false,"displayName":"Mac","connectionMode":"lan",
                "lanPort":8788,"lanPortCommitted":false,"devices":[],"approvedRoots":[]}"#,
        )
        .unwrap();
        std::fs::copy(&elsewhere, &state).unwrap();
        assert_eq!(stored_approved_roots(folder.path()).map(|roots| roots.len()), Ok(0), "a state without folders");
        std::fs::remove_file(&state).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &state).unwrap();
        stored_approved_roots(folder.path()).expect_err("a link");
        std::fs::remove_file(&state).unwrap();
        std::fs::write(&state, " ".repeat(600 * 1024)).unwrap();
        stored_approved_roots(folder.path()).expect_err("600 KB");
    }
}
