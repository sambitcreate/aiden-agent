//! The only way a Bot on `aiden serve` gets to act: an admission from the shared capability store,
//! checked again before every effect (`authority` in `packages/cli/src/bots.ts:424-451` and `admitted`
//! in `packages/cli/src/bot-durable.ts:238-258`).

use std::time::UNIX_EPOCH;

use aiden_bots::capability::catalog_main::BotRetainedProvider;
use aiden_bots::capability::credential_signatures_core::pi_credential_grant_identity;
use aiden_bots::managed_workspace::BotManagedWorkspaceCore;
use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityAdmission, BotRuntimeAuthorityDependencies, BotRuntimeAuthorityError,
    BotRuntimeAuthorityFailure, BotRuntimeAuthorityResolver, BotRuntimeCatalogSnapshotInput, BotRuntimeChatRecord,
};
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLease, BotRuntimeInventoryMutation};
use aiden_remote_server::bots::files::{
    BotRuntimeAuthorityAdmission as RemoteBotAdmission, BotRuntimeAuthorityPort as RemoteBotAuthority,
};

use super::super::*;
use super::inventory::{CliBotCatalog, blocking_here};

/// `CLI_BOT_NOTICE_REQUIRED_MESSAGE` (`packages/cli/src/bots.ts:151-152`).
const NOTICE_REQUIRED: &str = "This Bot can't act until the Bot access notice is accepted on this server. Run `aiden bots notice`, then `aiden bots acknowledge`, or give the Bot Custom access.";

/// How often the files a Bot's access stands on are looked at while a Bot works.
const WATCH_EVERY: Duration = Duration::from_secs(1);

/// The files that say what this computer can offer a Bot. main watches them (`bots.ts:433-451`).
const INVENTORY_FILES: [&str; 5] = ["auth.json", "models.json", "aiden-mcp.json", "web-search.json", "remote.json"];

/// The sign-ins of the connections (`InsightCredentials`).
const SIGN_INS_FILE: &str = "credentials/insights.json";

/// How often work in progress looks whether its admission ended.
const LOOK_AGAIN: Duration = Duration::from_millis(250);

type Stamp = Option<(u64, u64, u64, u128)>;

/// Ends every admission made before one of those files changed.
pub(in crate::serve_startup) struct InventoryFiles {
    agent_dir: PathBuf,
    leases: Arc<BotRuntimeInventoryLeaseRegistry>,
    seen: Mutex<[(Stamp, String); INVENTORY_FILES.len()]>,
    sign_ins: Mutex<(Stamp, i64)>,
}

impl InventoryFiles {
    pub(in crate::serve_startup) fn new(agent_dir: &Path, leases: Arc<BotRuntimeInventoryLeaseRegistry>) -> Self {
        let seen = INVENTORY_FILES.map(|name| {
            let file = agent_dir.join(name);
            (stamp(&file), meaning(name, &file))
        });
        let sign_ins = Mutex::new((stamp(&agent_dir.join(SIGN_INS_FILE)), 0));
        Self { agent_dir: agent_dir.to_path_buf(), leases, seen: Mutex::new(seen), sign_ins }
    }

    /// A lease on what this computer offers now. What changed before is seen first, so that it does not
    /// end the new lease.
    pub(in crate::serve_startup) fn lease(&self) -> BotRuntimeInventoryLease {
        self.check();
        self.leases.acquire()
    }

    /// Changes when an earlier reading of the inventory may be out of date. Unlike main it also changes
    /// when a connection signed in: main goes on for up to three seconds with another person's account.
    pub(in crate::serve_startup) fn revision(&self) -> i64 {
        let now = stamp(&self.agent_dir.join(SIGN_INS_FILE));
        let mut sign_ins = self.sign_ins.lock().unwrap_or_else(PoisonError::into_inner);
        if sign_ins.0 != now {
            *sign_ins = (now, sign_ins.1 + 1);
        }
        i64::try_from(self.leases.revision()).unwrap_or(i64::MAX).saturating_add(sign_ins.1)
    }

    fn check(&self) {
        let mut changed = false;
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        for (name, (at, meant)) in INVENTORY_FILES.into_iter().zip(seen.iter_mut()) {
            let file = self.agent_dir.join(name);
            let now = stamp(&file);
            if now == *at {
                continue;
            }
            *at = now;
            let means = meaning(name, &file);
            changed |= means != *meant;
            *meant = means;
        }
        drop(seen);
        if changed {
            self.leases.invalidate(BotRuntimeInventoryMutation::InventoryChanged);
        }
    }
}

fn stamp(file: &Path) -> Stamp {
    let info = fs::metadata(file).ok()?;
    let written = info.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((info.dev(), info.ino(), info.len(), written.as_nanos()))
}

/// What of `file` a Bot's access stands on. A renewed token is the same sign-in.
fn meaning(name: &str, file: &Path) -> String {
    let doc = match read_json::<Value>(file) {
        Ok(doc) => doc.unwrap_or_default(),
        Err(error) => return format!("unreadable: {error}"),
    };
    match name {
        "remote.json" => match doc.get("approvedRoots") {
            None => "[]".to_owned(),
            Some(roots) => roots.to_string(),
        },
        "auth.json" => {
            let entries = doc.get("entries").unwrap_or(&doc).as_object().cloned().unwrap_or_default();
            let grants = entries.iter().map(|(id, entry)| format!("{id}={}", pi_credential_grant_identity(entry)));
            sha256_text(&grants.collect::<Vec<_>>().join("\n"))
        }
        _ => sha256_text(&doc.to_string()),
    }
}

fn sha256_text(text: &str) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What this server needs to admit a Bot.
pub(in crate::serve_startup) struct ServeBotAuthorityDeps {
    pub(in crate::serve_startup) agent_dir: PathBuf,
    pub(in crate::serve_startup) application: BotApplicationService,
    pub(in crate::serve_startup) bot_store: Arc<BotStore>,
    pub(in crate::serve_startup) chat_store: Arc<ChatStore>,
    pub(in crate::serve_startup) capability_store: Arc<BotCapabilityStore>,
    pub(in crate::serve_startup) catalog: CliBotCatalog,
    pub(in crate::serve_startup) managed_workspace: Arc<BotManagedWorkspaceCore>,
    pub(in crate::serve_startup) inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
    pub(in crate::serve_startup) files: Arc<InventoryFiles>,
}

/// Admits the Bots of this server.
#[derive(Clone)]
pub(in crate::serve_startup) struct ServeBotAuthority {
    agent_dir: PathBuf,
    pub(super) application: BotApplicationService,
    resolver: Arc<BotRuntimeAuthorityResolver>,
    files: Arc<InventoryFiles>,
    leases: Arc<BotRuntimeInventoryLeaseRegistry>,
}

/// One admission of a Bot. It ends when the last holder lets go of it.
pub(in crate::serve_startup) struct AdmittedBot {
    admission: BotRuntimeAuthorityAdmission,
    files: Arc<InventoryFiles>,
}

impl Drop for AdmittedBot {
    fn drop(&mut self) {
        self.admission.release();
    }
}

impl AdmittedBot {
    pub(in crate::serve_startup) fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        &self.admission.authority
    }

    pub(in crate::serve_startup) fn signal(&self) -> &BotAbortSignal {
        &self.admission.signal
    }

    /// Whether the Bot may still do what it was admitted for.
    pub(in crate::serve_startup) fn revalidate(&self) -> Result<(), String> {
        self.still_admitted().map_err(|error| error.to_string())
    }

    fn still_admitted(&self) -> Result<(), BotRuntimeAuthorityError> {
        blocking_here(|| {
            self.files.check();
            self.admission.revalidate_before_effect()
        })
    }

    /// Returns when this admission ended: the Bot's access, or what stands behind it, changed.
    pub(in crate::serve_startup) fn ended(&self) -> impl Future<Output = ()> + Send + use<> {
        let signal = self.signal().clone();
        async move {
            while !signal.aborted() {
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        }
    }

    /// Whether the Bot holds the ordinary capability `kind`.
    pub(in crate::serve_startup) fn holds(&self, kind: &str) -> bool {
        self.authority().other_capabilities.iter().any(|grant| grant.kind == kind)
    }

    /// This admission for the shared tool checks. It lasts as long as a tool holds it.
    pub(in crate::serve_startup) fn port(self: &Arc<Self>) -> BotToolAdmissionPort {
        let held = Arc::clone(self);
        BotToolAdmissionPort {
            authority: self.authority().clone(),
            signal: self.signal().clone(),
            revalidate_before_effect: Arc::new(move || held.revalidate()),
            release: Arc::new(|| {}),
        }
    }
}

impl ServeBotAuthority {
    pub(in crate::serve_startup) fn new(deps: ServeBotAuthorityDeps) -> Self {
        let ServeBotAuthorityDeps {
            agent_dir,
            application,
            bot_store,
            chat_store,
            catalog,
            managed_workspace,
            files,
            ..
        } = deps;
        let revalidated = Arc::clone(&managed_workspace);
        let resolver = BotRuntimeAuthorityResolver::new(BotRuntimeAuthorityDependencies {
            get_bot: Arc::new(move |bot_id| bot_store.get(bot_id).map_err(|error| error.to_string())),
            get_chat: Arc::new(move |chat_id| {
                let chat = chat_store.get(chat_id).map_err(|error| error.to_string())?;
                Ok(chat.map(|chat| {
                    let text = |key: &str| chat.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
                    BotRuntimeChatRecord {
                        id: text("id").unwrap_or_default(),
                        bot_id: text("botId"),
                        workspace_id: text("workspaceId"),
                        provider_id: text("providerId").unwrap_or_default(),
                        model: text("model").unwrap_or_default(),
                    }
                }))
            }),
            capability_store: deps.capability_store,
            snapshot_for_runtime: Arc::new(move |input: BotRuntimeCatalogSnapshotInput| {
                let providers: Vec<BotRetainedProvider> = input
                    .retained_providers
                    .into_iter()
                    .map(|provider| BotRetainedProvider {
                        source_provider_id: provider.source_provider_id,
                        source_model_id: provider.source_model_id,
                    })
                    .collect();
                let bindings = input.retained_bindings.unwrap_or_default();
                catalog.runtime_snapshot(Some(&input.bot_id), &bindings, &providers).map_err(|error| error.to_string())
            }),
            resolve_managed_workspace: Arc::new(move |bot_id| {
                managed_workspace.resolve(bot_id).map_err(|error| error.to_string())
            }),
            revalidate_managed_workspace: Arc::new(move |home| {
                revalidated.revalidate(home).map_err(|error| error.to_string())
            }),
            inventory_leases: Some(Arc::clone(&deps.inventory_leases)),
            skills_enabled: None,
            notice_required_message: Some(NOTICE_REQUIRED.to_owned()),
        });
        Self { agent_dir, application, resolver: Arc::new(resolver), files, leases: deps.inventory_leases }
    }

    /// Admits `bot_id` to its own conversation.
    pub(in crate::serve_startup) fn admit(&self, bot_id: &str) -> Result<Arc<AdmittedBot>, String> {
        blocking_here(|| {
            refuse_old_limits(&self.agent_dir, bot_id)?;
            let chat = self.application.get_canonical_chat(bot_id).map_err(|error| error.to_string())?;
            let chat = match chat {
                Some(chat) => chat,
                None => self
                    .application
                    .create_chat(&CreateBotChatInput {
                        audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                        bot_id: bot_id.to_owned(),
                        provider_id: None,
                        model: None,
                        chat_id: None,
                        assert_current: None,
                    })
                    .map_err(|error| error.to_string())?,
            };
            self.admit_chat(CLI_BOT_OWNER_AUDIENCE_ID, bot_id, &chat.id)
        })
    }

    /// Admits `bot_id` to the chat `chat_id` for the person `audience_id`.
    pub(in crate::serve_startup) fn admit_chat(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> Result<Arc<AdmittedBot>, String> {
        self.admitted(audience_id, bot_id, chat_id).map_err(|error| error.to_string())
    }

    fn admitted(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> Result<Arc<AdmittedBot>, BotRuntimeAuthorityError> {
        blocking_here(|| {
            refuse_old_limits(&self.agent_dir, bot_id).map_err(|error| {
                BotRuntimeAuthorityError::with_message(BotRuntimeAuthorityFailure::AccessUnavailable, error, false)
            })?;
            self.files.check();
            let admission = BotRuntimeAuthorityResolver::admit(&self.resolver, audience_id, bot_id, chat_id)?;
            let admitted = Arc::new(AdmittedBot { admission, files: Arc::clone(&self.files) });
            admitted.still_admitted()?;
            Ok(admitted)
        })
    }

    /// Looks at the files while a Bot works, so that what it does now ends when its access changes.
    pub(in crate::serve_startup) fn watch(&self, stopping: CancellationToken) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (files, leases) = (Arc::downgrade(&self.files), Arc::downgrade(&self.leases));
        runtime.spawn(async move {
            while timeout(WATCH_EVERY, stopping.cancelled()).await.is_err() {
                let (Some(files), Some(leases)) = (files.upgrade(), leases.upgrade()) else { return };
                if leases.active_count() > 0 {
                    files.check();
                }
            }
        });
    }
}

/// The Bot files a phone opens go through the same admission.
impl RemoteBotAuthority for ServeBotAuthority {
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> BoxFut<'_, Result<Box<dyn RemoteBotAdmission>, BotRuntimeAuthorityError>> {
        let authority = self.clone();
        let (audience_id, bot_id, chat_id) = (audience_id.to_owned(), bot_id.to_owned(), chat_id.to_owned());
        Box::pin(async move {
            let admitted = tokio::task::spawn_blocking(move || authority.admitted(&audience_id, &bot_id, &chat_id));
            match admitted.await {
                Ok(admitted) => Ok(Box::new(RemoteFiles(admitted?)) as Box<dyn RemoteBotAdmission>),
                Err(_) => Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable)),
            }
        })
    }
}

struct RemoteFiles(Arc<AdmittedBot>);

impl RemoteBotAdmission for RemoteFiles {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        self.0.authority()
    }

    fn is_aborted(&self) -> bool {
        self.0.signal().aborted()
    }

    fn revalidate_before_effect(&self) -> BoxFut<'_, Result<(), BotRuntimeAuthorityError>> {
        Box::pin(async move { self.0.still_admitted() })
    }

    fn release(&self) {
        self.0.admission.release();
    }
}

const OLD_LIMITS_CHANGED: &str = "This Bot has access limits from an earlier version of this server, which this version does not read. Check its access with `aiden bots access <bot-id>` and save it again before the Bot works.";

/// Files in which an earlier version of this server kept a Bot's limits by itself.
fn old_limit_files(agent_dir: &Path) -> [PathBuf; 2] {
    [agent_dir.join("authority").join("bot-grants.json"), agent_dir.join("bot-service").join("bot-meta.json")]
}

/// What such a file says of each Bot. One that is no list of Bots may have limited any of them.
fn old_limits(file: &Path) -> Result<serde_json::Map<String, Value>, String> {
    match read_json(file)? {
        None => Ok(serde_json::Map::new()),
        Some(Value::Object(saved)) => Ok(saved),
        Some(_) => Err(format!("Cannot read {}: it does not say which Bot its limits are for.", file.display())),
    }
}

/// A Bot must not get more than such a file left it, and what the file says has no equal here.
pub(super) fn refuse_old_limits(agent_dir: &Path, bot_id: &str) -> Result<(), String> {
    let [grants, meta] = old_limit_files(agent_dir);
    let (grants, meta) = (old_limits(&grants)?, old_limits(&meta)?);
    let limited = |saved: &Value| {
        let Some(saved) = saved.as_object() else { return true };
        let limits = |key: &str| saved.get(key).filter(|limit| !limit.is_null());
        ["customTools", "allowedTools", "approvalRequired", "approvalMode"]
            .into_iter()
            .any(|key| limits(key).is_some_and(|limit| *limit != json!([]) && *limit != json!(false)))
            || limits("accessMode").is_some_and(|mode| *mode != json!("full") && *mode != json!("default"))
    };
    if grants.contains_key(bot_id) || meta.get(bot_id).is_some_and(limited) {
        return Err(OLD_LIMITS_CHANGED.to_owned());
    }
    Ok(())
}

/// The person looked at the access of `bot_id` and saved it, or the Bot is gone. One file it can't read
/// or change does not keep the other.
pub(in crate::serve_startup) fn forget_old_limits(agent_dir: &Path, bot_id: &str) -> Result<(), String> {
    let forget = |file: &PathBuf| -> Result<(), String> {
        let mut saved = old_limits(file)?;
        if saved.remove(bot_id).is_some() {
            atomic_json(file, &saved)?;
        }
        Ok(())
    };
    let failed: Vec<String> = old_limit_files(agent_dir).iter().filter_map(|file| forget(file).err()).collect();
    if failed.is_empty() { Ok(()) } else { Err(failed.join(" ")) }
}
