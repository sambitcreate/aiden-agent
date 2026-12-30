//! App Proposal cards for paired phones (`main/services/aiden-remote-app-proposals-core.ts`,
//! contract revision 75): `GET`/`POST /chats/{chatId}/proposals/{proposalId}`.
//!
//! A phone sees a card only through the ordinary chat that shows it, without this computer's paths,
//! commands or files. It may decline any card, but approve only the kinds in
//! [`approval_capabilities`], whatever `app-proposals.json` says about a card.

use std::sync::{Arc, LazyLock};

use aiden_app_proposals::{
    AppProposalService, Decision, DetailRow, ProposalError, ProposalErrorKind, ProposalKind, ProposalStatus,
    ProposalView, RespondOptions, Secrets, inspect_url_for_credentials, is_remotely_eligible, is_wire_safe_secret_key,
    looks_like_secret_value, owned_proposal, scrub_secret_values, wire,
};
use aiden_json::{Object, Value};
use aiden_remote_proto::{Capability, ErrorCode};
use regex::Regex;

use crate::util::BoxFut;
use crate::{HostError, HostResult};

/// What a card or settings panel is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAccess {
    /// To see it.
    Read,
    /// To change something through it.
    Write,
}

/// Checks that the device may still use the card's chat.
pub type AuthorizeCard = Arc<dyn Fn(CardAccess) -> BoxFut<'static, HostResult<()>> + Send + Sync>;

/// `RemoteAppProposalAuthority`: the paired device behind a request for a card.
#[derive(Clone)]
pub struct CardAuthority {
    /// The device.
    pub device_id: String,
    /// Its grants.
    pub capabilities: Vec<Capability>,
    /// Whether it is still paired.
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Checks its access to the chat again.
    pub authorize: AuthorizeCard,
}

impl std::fmt::Debug for CardAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CardAuthority").field("device_id", &self.device_id).finish_non_exhaustive()
    }
}

impl CardAuthority {
    /// Whether the device holds `capability`.
    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// What the cards ask of the app they belong to.
pub trait ProposalHost: Send + Sync {
    /// Settings → Approvals → Controls in chat allows paired devices.
    fn remote_controls_enabled(&self) -> bool;
    /// App control is not turned off.
    fn app_control_enabled(&self) -> bool;
    /// The stored chat.
    fn chat(&self, chat_id: &str) -> HostResult<Option<Object>>;
    /// `isProposalRemotelyEligible`: whether a phone may approve this change with the settings as
    /// they are now.
    fn eligible_now(&self, kind: ProposalKind, payload: &Value) -> bool;
}

/// `REMOTE_APPROVAL_REQUIRED_CAPABILITIES`: the only kinds a phone may approve, and the grants each
/// needs. Everything else is finished on this computer.
pub fn approval_capabilities(kind: ProposalKind) -> Option<&'static [Capability]> {
    const SETTINGS: &[Capability] =
        &[Capability::ChatWrite, Capability::WorkspaceManage, Capability::AppControlsRespond];
    matches!(kind, ProposalKind::ProviderSettings | ProposalKind::SystemSpending | ProposalKind::SystemWebSearch)
        .then_some(SETTINGS)
}

/// Rows only this computer's own window shows.
const SENSITIVE_LABELS: [&str; 12] = [
    "folder",
    "path",
    "command",
    "content",
    "file",
    "target",
    "env",
    "headers",
    "instructions",
    "scripts covered",
    "url",
    "endpoint",
];

const ON_YOUR_COMPUTER: &str = "Finish this approval on your computer.";

fn regex(pattern: &str) -> Regex {
    #[allow(clippy::expect_used, reason = "the patterns are literals covered by tests")]
    Regex::new(pattern).expect("a valid pattern")
}

fn row_label(row: &DetailRow) -> String {
    row.label.trim().to_lowercase()
}

/// A search card that names an address is approved on this computer only.
fn names_search_endpoint(view: &ProposalView) -> bool {
    view.kind == ProposalKind::SystemWebSearch && view.details.iter().any(|row| row_label(row) == "endpoint")
}

fn remote_detail(value: &str) -> String {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| regex(r#"(?i)https?://[^\s"'<>]+"#));
    static HOST_PATH: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?:^|[\s"'=(])(?:/(?:Users|home|var|private|etc|opt|Volumes|tmp|root|System|Library|Applications)/|~/|[A-Za-z]:\\)"#,
        )
    });
    let shown = ADDRESS
        .replace_all(value, |found: &regex::Captures<'_>| inspect_url_for_credentials(&found[0]).masked_url)
        .into_owned();
    if looks_like_secret_value(&shown) {
        "[redacted on paired device]".to_owned()
    } else if HOST_PATH.is_match(&shown) {
        "[hidden host path — view on computer]".to_owned()
    } else {
        shown
    }
}

/// `sanitizeProposalViewForRemote`: the card as a phone may see it. A card it cannot approve loses
/// its masked fields and every row about this computer's files, commands or addresses.
pub fn sanitize_for_remote(mut view: ProposalView) -> ProposalView {
    let approvable = view.remote_supported == Some(true)
        && approval_capabilities(view.kind).is_some()
        && !names_search_endpoint(&view);
    view.details.retain_mut(|row| {
        let label = row_label(row);
        if SENSITIVE_LABELS.contains(&label.as_str())
            && (!approvable || matches!(label.as_str(), "folder" | "path" | "command" | "content"))
        {
            return false;
        }
        if !approvable && row.multiline == Some(true) {
            return false;
        }
        row.value = remote_detail(&row.value);
        approvable || !row.value.starts_with('[')
    });
    if !approvable {
        view.secret_fields.clear();
    }
    view.remote_supported = Some(approvable);
    view
}

fn bad_request(message: &str) -> HostError {
    HostError::service(ErrorCode::InvalidRequest, message, 400)
}

fn denied(message: &str) -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, message, 403)
}

fn unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This proposal is unavailable.", 404)
}

/// `parseRemoteAppProposalDecision`: a strict decision, with nothing it does not know.
pub fn parse_remote_decision(proposal_id: &str, raw: &Value) -> HostResult<Decision> {
    let input = raw.as_object().ok_or_else(|| bad_request("Invalid proposal decision."))?;
    if input.keys().any(|key| !matches!(key.as_str(), "decision" | "digest" | "scopeId" | "secrets")) {
        return Err(bad_request("Unsupported decision field."));
    }
    let approve = match input.get("decision").and_then(Value::as_str) {
        Some("approve") => true,
        Some("decline") => false,
        _ => return Err(bad_request("Invalid proposal decision.")),
    };
    let digest = input
        .get("digest")
        .and_then(Value::as_str)
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or_else(|| bad_request("Invalid proposal digest."))?;
    let scope_id = input
        .get("scopeId")
        .map(|scope| {
            scope
                .as_str()
                .filter(|id| {
                    (1..=64).contains(&id.len())
                        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
                .map(str::to_owned)
                .ok_or_else(|| bad_request("Invalid proposal scope."))
        })
        .transpose()?;
    let secrets = input.get("secrets").map(remote_secrets).transpose()?.unwrap_or_default();
    Ok(Decision { proposal_id: proposal_id.to_owned(), approve, digest: digest.to_owned(), scope_id, secrets })
}

/// Typed values by field. No refusal repeats a key or a value the device sent.
fn remote_secrets(value: &Value) -> HostResult<Secrets> {
    let fields = value.as_object().ok_or_else(|| bad_request("Invalid secrets payload."))?;
    if fields.len() > wire::MAX_SECRET_FIELDS {
        return Err(bad_request("Too many secret fields."));
    }
    let mut total = 0;
    fields
        .iter()
        .map(|(key, value)| {
            let length = |text: &&str| text.encode_utf16().count();
            let text = value
                .as_str()
                .filter(|text| is_wire_safe_secret_key(key) && length(text) <= wire::MAX_SECRET_VALUE_CHARS)
                .ok_or_else(|| bad_request("Invalid secret field value."))?;
            total += length(&text);
            if total > wire::MAX_TOTAL_SECRET_CHARS {
                return Err(bad_request("Secret payload is too large."));
            }
            Ok((key.to_string(), text.to_owned()))
        })
        .collect()
}

/// What a phone hears when a card could not be answered.
fn refusal(error: &ProposalError, secrets: &Secrets) -> HostError {
    static PATH: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:/[A-Za-z0-9._-]+){2,}"));
    let message = scrub_secret_values(&error.message, secrets);
    let lower = message.to_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
    if matches!(error.kind, ProposalErrorKind::NotFound | ProposalErrorKind::WrongChat) || says(&["not found"]) {
        unavailable()
    } else if matches!(error.kind, ProposalErrorKind::DesktopOnly | ProposalErrorKind::OwnerGone)
        || says(&["only be approved on", "not authorized", "permission", "disabled"])
    {
        denied("This proposal cannot be applied from a paired device right now.")
    } else if matches!(
        error.kind,
        ProposalErrorKind::InFlight | ProposalErrorKind::DigestMismatch | ProposalErrorKind::WorkspaceChanged
    ) || says(&["digest", "already", "changed", "workspace no longer", "in progress"])
    {
        HostError::service(
            ErrorCode::RevisionConflict,
            "This proposal changed or was already settled. Refresh to see its latest status.",
            409,
        )
    } else {
        bad_request(&PATH.replace_all(&message, "[path]"))
    }
}

fn wire_view(view: ProposalView) -> HostResult<Value> {
    aiden_json::to_value(&sanitize_for_remote(view)).map_err(|error| HostError::msg(error.to_string()))
}

/// Card files are read and changes applied off the async workers.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> HostResult<T> + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| HostError::msg(error.to_string()))?
}

/// `createRemoteAppProposals`: the cards as paired phones reach them.
pub struct RemoteAppProposals {
    service: Arc<AppProposalService>,
    host: Arc<dyn ProposalHost>,
}

impl std::fmt::Debug for RemoteAppProposals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteAppProposals").finish_non_exhaustive()
    }
}

/// A card its chat shows, and that chat's workspace.
struct Target {
    view: ProposalView,
    workspace_id: Option<String>,
}

/// What an answer needs once it was read and checked.
enum Checked {
    /// Someone else answered while it was checked.
    Settled(ProposalView),
    /// Ready to run; `true` asks for write access to the chat first.
    Ready(Target, Decision, bool),
}

impl RemoteAppProposals {
    /// The cards of `service` for the app behind `host`.
    pub fn new(service: Arc<AppProposalService>, host: Arc<dyn ProposalHost>) -> Arc<Self> {
        Arc::new(Self { service, host })
    }

    /// `assertRemotePoliciesEnabled`.
    fn allowed(&self, authority: &CardAuthority) -> HostResult<()> {
        if !(authority.current)() || !self.host.remote_controls_enabled() {
            return Err(denied(
                "Allow paired-device chat controls in Aiden Agent on your computer first, in Settings → Approvals & Automation → Controls in chat.",
            ));
        }
        if self.host.app_control_enabled() {
            Ok(())
        } else {
            Err(denied("App control is turned off on your computer."))
        }
    }

    fn stored(&self, proposal_id: &str) -> HostResult<Option<ProposalView>> {
        self.service.get(proposal_id).map_err(|error| HostError::msg(error.message))
    }

    /// `loadTarget` after the device was authorized. A card of another chat, of a Bot's chat, of a
    /// chat that moved, or that no message shows does not exist here.
    fn target(&self, authority: &CardAuthority, chat_id: &str, proposal_id: &str) -> HostResult<Target> {
        self.allowed(authority)?;
        let view = self.stored(proposal_id)?.ok_or_else(unavailable)?;
        let chat = self.host.chat(chat_id)?;
        let workspace_id =
            owned_proposal(Some(&view), proposal_id, chat_id, chat.as_ref()).map_err(|_| unavailable())?;
        if (authority.current)() { Ok(Target { view, workspace_id }) } else { Err(unavailable()) }
    }

    fn eligible_now(&self, proposal_id: &str) -> HostResult<bool> {
        let stored = self.service.payload(proposal_id).map_err(|error| HostError::msg(error.message))?;
        Ok(stored.is_some_and(|(kind, payload)| {
            is_remotely_eligible(kind, &payload) && self.host.eligible_now(kind, &payload)
        }))
    }

    async fn admit(&self, authority: &CardAuthority) -> HostResult<()> {
        if !authority.has(Capability::AppControlsRead) || !authority.has(Capability::AppProposalsRead) {
            return Err(denied("This device does not have permission to read proposals."));
        }
        (authority.authorize)(CardAccess::Read).await
    }

    /// `get(authority, chatId, proposalId)`.
    pub async fn get(
        self: &Arc<Self>,
        authority: &CardAuthority,
        chat_id: &str,
        proposal_id: &str,
    ) -> HostResult<Value> {
        self.admit(authority).await?;
        let (this, authority) = (Arc::clone(self), authority.clone());
        let (chat_id, proposal_id) = (chat_id.to_owned(), proposal_id.to_owned());
        blocking(move || {
            let mut view = this.target(&authority, &chat_id, &proposal_id)?.view;
            if view.status == ProposalStatus::Pending && !this.eligible_now(&proposal_id)? {
                view.remote_supported = Some(false);
            }
            wire_view(view)
        })
        .await
    }

    /// Checks an answer against the card as it is now (`respond`, before the commit).
    fn check(&self, authority: &CardAuthority, chat_id: &str, proposal_id: &str, body: &Value) -> HostResult<Checked> {
        let target = self.target(authority, chat_id, proposal_id)?;
        let decision = parse_remote_decision(proposal_id, body)?;
        if !decision.approve {
            return Ok(Checked::Ready(target, decision, false));
        }
        let required = approval_capabilities(target.view.kind).ok_or_else(|| denied(ON_YOUR_COMPUTER))?;
        if let Some(missing) = required.iter().find(|capability| !authority.has(**capability)) {
            let missing = missing.as_str();
            return Err(denied(&format!("This device requires \"{missing}\" permission to approve this proposal.")));
        }
        // An answered card returns its receipt to a retry whatever the settings are now.
        if target.view.status != ProposalStatus::Pending {
            return Ok(Checked::Ready(target, decision, false));
        }
        if target.view.remote_supported != Some(true) || names_search_endpoint(&target.view) {
            return Err(denied(ON_YOUR_COMPUTER));
        }
        if !self.eligible_now(proposal_id)? {
            return match self.stored(proposal_id)?.filter(|latest| latest.status != ProposalStatus::Pending) {
                Some(latest) => Ok(Checked::Settled(latest)),
                None => Err(denied(ON_YOUR_COMPUTER)),
            };
        }
        Ok(Checked::Ready(target, decision, true))
    }

    /// `respond(authority, chatId, proposalId, body)`.
    pub async fn respond(
        self: &Arc<Self>,
        authority: &CardAuthority,
        chat_id: &str,
        proposal_id: &str,
        body: Value,
    ) -> HostResult<Value> {
        if !authority.has(Capability::AppControlsRespond) {
            return Err(denied("This device does not have permission to respond to proposals."));
        }
        self.admit(authority).await?;
        let checked = {
            let (this, authority) = (Arc::clone(self), authority.clone());
            let (chat_id, proposal_id) = (chat_id.to_owned(), proposal_id.to_owned());
            blocking(move || this.check(&authority, &chat_id, &proposal_id, &body)).await?
        };
        let (target, decision, writes) = match checked {
            Checked::Settled(view) => return wire_view(view),
            Checked::Ready(target, decision, writes) => (target, decision, writes),
        };
        if writes {
            (authority.authorize)(CardAccess::Write).await?;
        }
        let (this, authority, chat_id) = (Arc::clone(self), authority.clone(), chat_id.to_owned());
        blocking(move || {
            this.allowed(&authority)?;
            let secrets = decision.secrets.clone();
            let current = Arc::clone(&authority.current);
            let options =
                RespondOptions::local(move || current()).remote().in_chat(&chat_id, target.workspace_id.as_deref());
            this.service.respond(decision, options).map_err(|error| refusal(&error, &secrets)).and_then(wire_view)
        })
        .await
    }
}
