//! `main/services/app-proposals/service.ts`: creates, prunes and answers cards. A commit runs
//! once, outside every lock, and only for the exact digest the person approved.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::utf16_prefix;
use aiden_core::{Clock, IdSource};
use aiden_json::Value;
use serde::{Deserialize, Serialize};

use crate::canonical::compute_proposal_digest;
use crate::credentials::{Secrets, is_wire_safe_secret_key, scrub_secret_values};
use crate::kinds::{
    DetailRow, MAX_SUMMARY_CHARS, MAX_TITLE_CHARS, ProposalKind, ProposalRef, ProposalStatus, ProposalView,
    ScopeOption, SecretField, wire,
};
use crate::ownership::persisted_workspace_id;
use crate::store::{MAX_STORED_PROPOSALS, ProposalStore};

const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_PROPOSAL_BYTES: usize = 256 * 1024;
/// Safely under the file's own 2 MiB limit.
const MAX_STORE_BYTES: usize = 1800 * 1024;
/// Phones refuse a whole card whose outcome is longer than this.
const MAX_OUTCOME_CHARS: usize = 1000;
const ID_HEX_CHARS: usize = 20;

/// A stored scope: its option and the payload it approves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredScopeOption {
    /// What the card shows.
    #[serde(flatten)]
    pub option: ScopeOption,
    /// What approving it applies.
    #[serde(default)]
    pub payload: Value,
}

/// `StoredAppProposal`. It has no field a submitted secret could be written to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs, reason = "the fields of `ProposalView`, plus the payload")]
pub struct StoredAppProposal {
    pub version: u8,
    pub id: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub kind: ProposalKind,
    pub status: ProposalStatus,
    pub title: String,
    pub summary: String,
    pub details: Vec<DetailRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_options: Vec<StoredScopeOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_fields: Vec<SecretField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_label: Option<String>,
    /// What approving the default scope applies.
    #[serde(default)]
    pub payload: Value,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_supported: Option<bool>,
}

impl StoredAppProposal {
    fn view(&self) -> ProposalView {
        ProposalView {
            version: 1,
            id: self.id.clone(),
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            kind: self.kind,
            status: self.status,
            title: self.title.clone(),
            summary: self.summary.clone(),
            details: self.details.clone(),
            warnings: self.warnings.clone(),
            digest: self.digest.clone(),
            scope_options: self.scope_options.iter().map(|scope| scope.option.clone()).collect(),
            default_scope_id: self.default_scope_id.clone(),
            secret_fields: self.secret_fields.clone(),
            oauth_server_id: self.oauth_server_id.clone(),
            approve_label: self.approve_label.clone(),
            created_at: self.created_at,
            settled_at: self.settled_at,
            outcome_message: self.outcome_message.clone(),
            remote_supported: self
                .remote_supported
                .map(|supported| supported && is_remotely_eligible(self.kind, &self.payload)),
        }
    }

    fn json_bytes(&self) -> usize {
        aiden_json::to_value(self).map_or(usize::MAX, |value| aiden_json::to_string(&value).len())
    }
}

/// `isProposalRemotelyEligible`: the only kinds a phone may ever approve, read from the payload.
/// A stored `remoteSupported` alone is never enough.
pub fn is_remotely_eligible(kind: ProposalKind, payload: &Value) -> bool {
    match kind {
        ProposalKind::ProviderSettings | ProposalKind::SystemSpending => true,
        ProposalKind::SystemWebSearch => payload.as_object().is_some_and(|data| {
            !data.contains_key("endpoint") && data.get("providerId").and_then(Value::as_str) != Some("searxng")
        }),
        _ => false,
    }
}

/// A scope offered by a new card.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs, reason = "as `ScopeOption`")]
pub struct ScopeInput {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub payload: Value,
}

impl ScopeInput {
    /// A scope without help text.
    pub fn new(id: &str, label: &str, payload: Value) -> Self {
        Self { id: id.to_owned(), label: label.to_owned(), description: None, payload }
    }
}

/// `CreateAppProposalInput`.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs, reason = "as `ProposalView`")]
pub struct CreateProposal {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub kind: ProposalKind,
    pub title: String,
    pub summary: String,
    pub details: Vec<DetailRow>,
    pub warnings: Vec<String>,
    pub payload: Value,
    pub scope_options: Vec<ScopeInput>,
    pub default_scope_id: Option<String>,
    pub secret_fields: Vec<SecretField>,
    pub oauth_server_id: Option<String>,
    pub approve_label: Option<String>,
    /// Asks for remote approval; granted only where [`is_remotely_eligible`] allows it.
    pub remote_supported: bool,
}

impl CreateProposal {
    /// A card with only its words and its change.
    pub fn new(
        chat_id: &str,
        kind: ProposalKind,
        title: impl Into<String>,
        summary: impl Into<String>,
        payload: Value,
    ) -> Self {
        Self {
            chat_id: chat_id.to_owned(),
            workspace_id: None,
            kind,
            title: title.into(),
            summary: summary.into(),
            details: Vec::new(),
            warnings: Vec::new(),
            payload,
            scope_options: Vec::new(),
            default_scope_id: None,
            secret_fields: Vec::new(),
            oauth_server_id: None,
            approve_label: None,
            remote_supported: false,
        }
    }
}

/// A new card and what its message keeps of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedProposal {
    /// The card.
    pub view: ProposalView,
    /// The message's reference.
    pub reference: ProposalRef,
}

/// The person's answer to a card.
#[derive(Debug, Clone)]
pub struct Decision {
    /// The card.
    pub proposal_id: String,
    /// Approve, or decline.
    pub approve: bool,
    /// The digest of the change they saw.
    pub digest: String,
    /// The scope they chose.
    pub scope_id: Option<String>,
    /// What they typed in the masked fields.
    pub secrets: Secrets,
}

impl Decision {
    /// Approves the default scope.
    pub fn approve(proposal_id: &str, digest: &str) -> Self {
        Self {
            proposal_id: proposal_id.to_owned(),
            approve: true,
            digest: digest.to_owned(),
            scope_id: None,
            secrets: Secrets::default(),
        }
    }

    /// Declines.
    pub fn decline(proposal_id: &str, digest: &str) -> Self {
        Self { approve: false, ..Self::approve(proposal_id, digest) }
    }
}

/// Whether the person who approved is still there: their window open, their device still paired.
pub type IsCurrent = Arc<dyn Fn() -> bool + Send + Sync>;

/// What an answer is refused with once [`IsCurrent`] turned false.
pub const OWNER_GONE: &str = "Proposal owner is no longer active.";

/// Who is answering.
#[derive(Clone)]
pub struct RespondOptions<'a> {
    is_current: IsCurrent,
    remote: bool,
    chat: Option<(&'a str, Option<&'a str>)>,
}

impl fmt::Debug for RespondOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RespondOptions").field("remote", &self.remote).field("chat", &self.chat).finish()
    }
}

impl<'a> RespondOptions<'a> {
    /// A window on this computer; `is_current` turns false when it closes.
    pub fn local(is_current: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self { is_current: Arc::new(is_current), remote: false, chat: None }
    }

    /// A paired phone.
    #[must_use]
    pub fn remote(self) -> Self {
        Self { remote: true, ..self }
    }

    /// Requires the card to belong to this chat and workspace.
    #[must_use]
    pub fn in_chat(self, chat_id: &'a str, workspace_id: Option<&'a str>) -> Self {
        Self { chat: Some((chat_id, workspace_id)), ..self }
    }
}

/// What a commit handler is given.
#[allow(missing_docs, reason = "named after what they hold")]
pub struct CommitContext<'a> {
    pub proposal: &'a StoredAppProposal,
    /// The approved scope's payload; its digest has just been checked.
    pub payload: &'a Value,
    pub scope_id: Option<&'a str>,
    pub secrets: &'a Secrets,
    /// Check it right before every lasting change, on the thread that makes it.
    pub is_current: IsCurrent,
    pub remote: bool,
}

impl CommitContext<'_> {
    /// Refuses once the approving window or device is gone.
    pub fn assert_current(&self) -> Result<(), String> {
        if (self.is_current)() { Ok(()) } else { Err(OWNER_GONE.to_owned()) }
    }
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    /// One line for the settled card.
    pub outcome_message: String,
    /// The MCP server that still needs a sign-in.
    pub oauth_server_id: Option<String>,
}

impl CommitResult {
    /// An outcome with no sign-in.
    pub fn new(outcome_message: impl Into<String>) -> Self {
        Self { outcome_message: outcome_message.into(), oauth_server_id: None }
    }
}

/// `AppProposalCommitHandler`: applies one kind of change. It may block.
pub type CommitHandler = Arc<dyn Fn(&CommitContext<'_>) -> Result<CommitResult, String> + Send + Sync>;

/// A card was created or answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalChanged {
    /// Its chat.
    pub chat_id: String,
    /// The card.
    pub proposal_id: String,
    /// Where it is now.
    pub status: ProposalStatus,
}

/// Told about changes, outside every lock.
pub trait ProposalEvents: Send + Sync {
    /// A card was created or answered.
    fn changed(&self, event: &ProposalChanged);
    /// An applied card's receipt could not be written to disk.
    fn save_failed(&self, _error: &str) {}
}

/// Tells no one.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProposalEvents;

impl ProposalEvents for NoProposalEvents {
    fn changed(&self, _event: &ProposalChanged) {}
}

/// Why a card was not created or answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalErrorKind {
    /// The new card breaks a limit.
    Invalid,
    /// The file could not be read or written.
    Store,
    /// The approving window or device is gone.
    OwnerGone,
    /// No such card.
    NotFound,
    /// The card belongs to another chat.
    WrongChat,
    /// The chat moved to another workspace.
    WorkspaceChanged,
    /// Another answer is being applied.
    InFlight,
    /// The digest is not the stored change's.
    DigestMismatch,
    /// No such scope.
    UnknownScope,
    /// A phone may not approve it.
    DesktopOnly,
    /// A required masked field is empty.
    SecretRequired,
    /// Nothing applies this kind here.
    NoHandler,
    /// The change was refused or failed; the card stays pending.
    Commit,
}

/// A refused card or answer. The message never holds a submitted secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ProposalError {
    /// Why.
    pub kind: ProposalErrorKind,
    /// For the person or the model.
    pub message: String,
}

impl ProposalError {
    fn new(kind: ProposalErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

type Outcome<T> = Result<T, ProposalError>;

/// One approved change, ready to run outside the lock.
struct Reserved {
    proposal: StoredAppProposal,
    payload: Value,
    scope_id: Option<String>,
    handler: CommitHandler,
}

enum Prepared {
    Settled(Box<ProposalView>, Option<ProposalChanged>),
    Run(Box<Reserved>),
}

/// Releases the reservation however the commit ends, a panic included.
struct InFlight<'a> {
    service: &'a AppProposalService,
    id: String,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        lock(&self.service.in_flight).remove(&self.id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `AppProposalService`.
pub struct AppProposalService {
    store: Arc<dyn ProposalStore>,
    events: Arc<dyn ProposalEvents>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    handlers: Mutex<HashMap<ProposalKind, CommitHandler>>,
    /// Held across one read-change-write; reads never take it.
    writing: Mutex<()>,
    cards: Mutex<Option<Arc<Vec<StoredAppProposal>>>>,
    in_flight: Mutex<HashSet<String>>,
}

impl fmt::Debug for AppProposalService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppProposalService").finish_non_exhaustive()
    }
}

impl AppProposalService {
    /// A service over `store`.
    pub fn new(
        store: Arc<dyn ProposalStore>,
        events: Arc<dyn ProposalEvents>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        Self {
            store,
            events,
            clock,
            ids,
            handlers: Mutex::default(),
            writing: Mutex::default(),
            cards: Mutex::default(),
            in_flight: Mutex::default(),
        }
    }

    /// Sets what applies `kind`.
    pub fn register(&self, kind: ProposalKind, handler: CommitHandler) {
        lock(&self.handlers).insert(kind, handler);
    }

    /// The cards, read from disk once.
    fn cards(&self) -> Outcome<Arc<Vec<StoredAppProposal>>> {
        let mut cards = lock(&self.cards);
        if let Some(cards) = &*cards {
            return Ok(Arc::clone(cards));
        }
        let loaded = Arc::new(self.store.load().map_err(|e| ProposalError::new(ProposalErrorKind::Store, e))?);
        *cards = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    fn publish(&self, items: Vec<StoredAppProposal>) {
        *lock(&self.cards) = Some(Arc::new(items));
    }

    fn save(&self, items: &[StoredAppProposal]) -> Outcome<()> {
        self.store.save(items).map_err(|e| ProposalError::new(ProposalErrorKind::Store, e))
    }

    /// `prune`: 30 days, 500 cards and the file's budget; answered cards go first, and the newest
    /// card, the one being written, never goes for space.
    fn prune(&self, mut items: Vec<StoredAppProposal>) -> Vec<StoredAppProposal> {
        let cutoff = self.clock.now_ms() - RETENTION_MS;
        items.retain(|item| item.created_at > cutoff);
        let mut dropped: HashSet<usize> = HashSet::new();
        let settled_then_pending = |items: &[StoredAppProposal]| -> Vec<usize> {
            let (settled, pending): (Vec<usize>, Vec<usize>) =
                (0..items.len()).partition(|index| items[*index].status != ProposalStatus::Pending);
            settled.into_iter().chain(pending).collect()
        };
        let excess = items.len().saturating_sub(MAX_STORED_PROPOSALS);
        dropped.extend(settled_then_pending(&items).into_iter().take(excess));
        let mut index = 0;
        items.retain(|_| {
            index += 1;
            !dropped.contains(&(index - 1))
        });

        let sizes: Vec<usize> = items.iter().map(|item| item.json_bytes().saturating_add(1)).collect();
        let mut total = sizes.iter().fold(1usize, |sum, size| sum.saturating_add(*size));
        dropped.clear();
        for candidate in settled_then_pending(&items) {
            if total <= MAX_STORE_BYTES {
                break;
            }
            if candidate + 1 != items.len() {
                dropped.insert(candidate);
                total -= sizes[candidate];
            }
        }
        let mut index = 0;
        items.retain(|_| {
            index += 1;
            !dropped.contains(&(index - 1))
        });
        items
    }

    /// Stores a new pending card.
    pub fn create(&self, input: CreateProposal) -> Outcome<CreatedProposal> {
        let invalid = |message: String| ProposalError::new(ProposalErrorKind::Invalid, message);
        if input.secret_fields.len() > wire::MAX_SECRET_FIELDS {
            return Err(invalid(format!("A proposal may define at most {} secret fields.", wire::MAX_SECRET_FIELDS)));
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for field in &input.secret_fields {
            if !is_wire_safe_secret_key(&field.key) || !seen.insert(&field.key) {
                return Err(invalid(format!("Invalid or duplicate proposal secret field key \"{}\".", field.key)));
            }
        }
        let scope_options: Vec<StoredScopeOption> = input
            .scope_options
            .into_iter()
            .map(|scope| StoredScopeOption {
                option: ScopeOption {
                    digest: compute_proposal_digest(input.kind, &scope.payload),
                    id: scope.id,
                    label: scope.label,
                    description: scope.description,
                },
                payload: scope.payload,
            })
            .collect();
        let default_scope = scope_options
            .iter()
            .find(|scope| Some(&scope.option.id) == input.default_scope_id.as_ref())
            .or_else(|| scope_options.first());
        let payload = default_scope.map_or(input.payload, |scope| scope.payload.clone());
        let digest = compute_proposal_digest(input.kind, &payload);
        let hex: String = self.ids.uuid().chars().filter(|c| *c != '-').take(ID_HEX_CHARS).collect();
        let stored = StoredAppProposal {
            version: 1,
            id: format!("prop_{hex}"),
            chat_id: input.chat_id,
            workspace_id: input.workspace_id.filter(|id| !id.is_empty()),
            kind: input.kind,
            status: ProposalStatus::Pending,
            title: utf16_prefix(&input.title, MAX_TITLE_CHARS).to_owned(),
            summary: utf16_prefix(&input.summary, MAX_SUMMARY_CHARS).to_owned(),
            details: input.details,
            warnings: input.warnings,
            digest,
            default_scope_id: default_scope.map(|scope| scope.option.id.clone()),
            scope_options,
            secret_fields: input.secret_fields,
            oauth_server_id: input.oauth_server_id,
            approve_label: input.approve_label,
            created_at: self.clock.now_ms(),
            settled_at: None,
            outcome_message: None,
            remote_supported: Some(input.remote_supported && is_remotely_eligible(input.kind, &payload)),
            payload,
        };
        if stored.json_bytes() > MAX_PROPOSAL_BYTES {
            return Err(invalid("Proposal payload exceeds the maximum allowed size.".to_owned()));
        }
        let view = stored.view();
        {
            let _writing = lock(&self.writing);
            let mut items = self.cards()?.as_ref().clone();
            items.push(stored);
            let items = self.prune(items);
            self.save(&items)?;
            self.publish(items);
        }
        self.events.changed(&changed(&view));
        Ok(CreatedProposal { reference: view.reference(), view })
    }

    /// Whether a card was never answered in its 30 days. It is gone from then on, although [`Self::prune`]
    /// removes it only with the next card that is written: what it says about the project is that old.
    fn expired(&self, item: &StoredAppProposal) -> bool {
        item.status == ProposalStatus::Pending && item.created_at <= self.clock.now_ms() - RETENTION_MS
    }

    fn live(&self, item: &StoredAppProposal, proposal_id: &str) -> bool {
        item.id == proposal_id && !self.expired(item)
    }

    /// One card.
    pub fn get(&self, proposal_id: &str) -> Outcome<Option<ProposalView>> {
        Ok(self.cards()?.iter().find(|item| self.live(item, proposal_id)).map(StoredAppProposal::view))
    }

    /// `getPayload`: what a card would apply, for live policy checks. Never leaves the host.
    pub fn payload(&self, proposal_id: &str) -> Outcome<Option<(ProposalKind, Value)>> {
        let cards = self.cards()?;
        Ok(cards.iter().find(|item| self.live(item, proposal_id)).map(|item| (item.kind, item.payload.clone())))
    }

    /// A chat's cards, oldest first.
    pub fn list(&self, chat_id: &str) -> Outcome<Vec<ProposalView>> {
        let cards = self.cards()?;
        let shown = cards.iter().filter(|item| item.chat_id == chat_id && !self.expired(item));
        Ok(shown.map(StoredAppProposal::view).collect())
    }

    /// Answers a card. An answered card returns its receipt and is never applied again; a commit
    /// that fails leaves the card pending.
    pub fn respond(&self, decision: Decision, options: RespondOptions<'_>) -> Outcome<ProposalView> {
        let reserved = match self.prepare(&decision, &options)? {
            Prepared::Run(reserved) => reserved,
            Prepared::Settled(view, event) => {
                if let Some(event) = event {
                    self.events.changed(&event);
                }
                return Ok(*view);
            }
        };
        let _in_flight = InFlight { service: self, id: reserved.proposal.id.clone() };
        let result = (reserved.handler)(&CommitContext {
            proposal: &reserved.proposal,
            payload: &reserved.payload,
            scope_id: reserved.scope_id.as_deref(),
            secrets: &decision.secrets,
            is_current: options.is_current,
            remote: options.remote,
        })
        .map_err(|message| {
            ProposalError::new(ProposalErrorKind::Commit, scrub_secret_values(&message, &decision.secrets))
        })?;
        Ok(self.settle_applied(reserved.proposal, result, &decision.secrets))
    }

    /// Phase 1: checks everything and reserves the card, so a commit never runs under a lock.
    fn prepare(&self, decision: &Decision, options: &RespondOptions<'_>) -> Outcome<Prepared> {
        use ProposalErrorKind as Kind;
        let refuse = |kind: Kind, message: &str| Err(ProposalError::new(kind, message));
        if !(options.is_current)() {
            return refuse(Kind::OwnerGone, OWNER_GONE);
        }
        let _writing = lock(&self.writing);
        let cards = self.cards()?;
        let Some(index) = cards.iter().position(|item| self.live(item, &decision.proposal_id)) else {
            return refuse(Kind::NotFound, "Proposal was not found.");
        };
        let proposal = &cards[index];
        if let Some((chat_id, workspace_id)) = options.chat {
            if proposal.chat_id != chat_id {
                return refuse(Kind::WrongChat, "Proposal does not belong to this chat.");
            }
            if persisted_workspace_id(proposal.workspace_id.as_deref()) != persisted_workspace_id(workspace_id) {
                return refuse(Kind::WorkspaceChanged, "Proposal workspace no longer matches this chat.");
            }
        }
        if proposal.status != ProposalStatus::Pending {
            return Ok(Prepared::Settled(Box::new(proposal.view()), None));
        }
        if lock(&self.in_flight).contains(&proposal.id) {
            return refuse(Kind::InFlight, "This proposal is already being applied.");
        }
        if !decision.approve {
            return self.decline(&cards, index, &decision.digest);
        }

        let scope = if proposal.scope_options.is_empty() {
            None
        } else {
            let options = &proposal.scope_options;
            let by_id = |id: Option<&String>| options.iter().find(|scope| Some(&scope.option.id) == id);
            let found = match &decision.scope_id {
                Some(id) => by_id(Some(id)),
                None => by_id(proposal.default_scope_id.as_ref()).or_else(|| options.first()),
            };
            let Some(scope) = found else { return refuse(Kind::UnknownScope, "Unknown proposal scope option.") };
            Some(scope)
        };
        let payload = scope.map_or(&proposal.payload, |scope| &scope.payload);
        let stored_digest = scope.map_or(&proposal.digest, |scope| &scope.option.digest);
        if options.remote && !(proposal.remote_supported == Some(true) && is_remotely_eligible(proposal.kind, payload))
        {
            return refuse(Kind::DesktopOnly, "This proposal must be confirmed on your desktop computer.");
        }
        let digest = compute_proposal_digest(proposal.kind, payload);
        if digest != *stored_digest || digest != decision.digest {
            return refuse(Kind::DigestMismatch, "Proposal digest mismatch. Refresh the card before approving.");
        }
        if let Some(field) = proposal
            .secret_fields
            .iter()
            .find(|field| field.required == Some(true) && decision.secrets.filled(&field.key).is_none())
        {
            return refuse(Kind::SecretRequired, &format!("{} is required before approving.", field.label));
        }
        let Some(handler) = lock(&self.handlers).get(&proposal.kind).cloned() else {
            let kind = proposal.kind.as_str();
            return refuse(Kind::NoHandler, &format!("No handler is registered for proposal kind \"{kind}\"."));
        };
        lock(&self.in_flight).insert(proposal.id.clone());
        Ok(Prepared::Run(Box::new(Reserved {
            proposal: proposal.clone(),
            payload: payload.clone(),
            scope_id: scope.map(|scope| scope.option.id.clone()),
            handler,
        })))
    }

    fn decline(&self, cards: &[StoredAppProposal], index: usize, digest: &str) -> Outcome<Prepared> {
        let mut items = cards.to_vec();
        let item = &mut items[index];
        let known = std::iter::once(&item.payload)
            .chain(item.scope_options.iter().map(|scope| &scope.payload))
            .any(|payload| compute_proposal_digest(item.kind, payload) == digest);
        if !known {
            return Err(ProposalError::new(
                ProposalErrorKind::DigestMismatch,
                "Proposal digest mismatch. Refresh the card before declining.",
            ));
        }
        item.status = ProposalStatus::Declined;
        item.settled_at = Some(self.clock.now_ms());
        item.outcome_message = Some("Declined.".to_owned());
        let view = item.view();
        let items = self.prune(items);
        self.save(&items)?;
        self.publish(items);
        let event = changed(&view);
        Ok(Prepared::Settled(Box::new(view), Some(event)))
    }

    /// Phase 3. The change is already made, so the card settles for this session even when its
    /// receipt cannot be written: a pending card would let it be applied twice.
    fn settle_applied(&self, reserved: StoredAppProposal, result: CommitResult, secrets: &Secrets) -> ProposalView {
        let (view, saved) = {
            let _writing = lock(&self.writing);
            let mut items = self.cards().map(|cards| cards.as_ref().clone()).unwrap_or_default();
            let index = match items.iter().position(|item| item.id == reserved.id) {
                Some(index) => index,
                None => {
                    items.push(reserved);
                    items.len() - 1
                }
            };
            let item = &mut items[index];
            item.status = ProposalStatus::Approved;
            item.settled_at = Some(self.clock.now_ms());
            let outcome = scrub_secret_values(&result.outcome_message, secrets);
            item.outcome_message = Some(utf16_prefix(&outcome, MAX_OUTCOME_CHARS).to_owned());
            if result.oauth_server_id.is_some() {
                item.oauth_server_id = result.oauth_server_id;
            }
            let view = item.view();
            let items = self.prune(items);
            let saved = self.save(&items);
            self.publish(items);
            (view, saved)
        };
        if let Err(error) = saved {
            self.events.save_failed(&error.message);
        }
        self.events.changed(&changed(&view));
        view
    }
}

fn changed(view: &ProposalView) -> ProposalChanged {
    ProposalChanged { chat_id: view.chat_id.clone(), proposal_id: view.id.clone(), status: view.status }
}
