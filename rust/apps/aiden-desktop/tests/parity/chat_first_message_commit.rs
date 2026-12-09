//! port-of: main/services/chat-first-message-commit.test.ts
//!
//! The committer is `aiden_chat_orchestration::first_message_commit::FirstMessageCommitter`, the same
//! one the desktop's draft send drives (`turns::first_message`). Each case runs it over a real
//! [`ChatStore`] in a temp folder (with the TS `syncFile` seam as a [`ChatStoreIo`]), a real
//! [`ChatTurnAdmission`] and a real [`WorkspaceOperationRegistry`]. Skill cases resolve through real
//! `aiden_skills::HostSkills` and the desktop's `prepare_skill_for_first_message`. The TS awaits
//! that interleave a commit with a cancellation or an owner loss are real threads here.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::admission::PreparedSkillInvocation;
use aiden_chat_orchestration::first_message_commit::{
    FirstMessageCommitDeps, FirstMessageCommitError, FirstMessageCommitter, FirstMessageSkillRequest,
    FirstMessageWorkspace, FirstMessageWorkspaceAssignment,
};
use aiden_chat_orchestration::renderer_mutations::RendererDocumentOwner;
use aiden_chat_orchestration::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ParsedChatFirstMessage, ParsedSkillInvocation,
    parse_chat_first_message,
};
use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_chats::renderer::chat_for_renderer;
use aiden_chats::store::{ChatStore, ChatStoreIo, ChatStoreOptions, NewChat};
use aiden_desktop::turns::skills::prepare_skill_for_first_message;
use aiden_json::{Object, Value, json};
use aiden_skills::{ConfiguredSkill, HostSkills, RegistryWorkspace, SkillHostSources, WorkspacePermission};

type GetWorkspace = dyn Fn(&str) -> Result<Option<FirstMessageWorkspace>, String> + Send + Sync;
type PrepareWorkspace = dyn Fn(&str) -> Result<Option<FirstMessageWorkspaceAssignment>, String> + Send + Sync;
type Analytics = Arc<Mutex<Vec<(String, Object)>>>;
type SyncFile = dyn Fn(&Path) -> io::Result<()> + Send + Sync;

static NEXT_TURN: AtomicUsize = AtomicUsize::new(0);

/// `request(overrides)`.
fn request(overrides: Value) -> Value {
    let turn = NEXT_TURN.fetch_add(1, Ordering::SeqCst) + 1;
    let mut base = json!({
        "draftId": uuid(), "workspaceId": "workspace", "providerId": "openai", "model": "test-model",
        "turnId": format!("turn-{turn}"), "message": { "role": "user", "content": "Investigate the failing build" },
    });
    let (Some(base_object), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) else {
        unreachable!("both are objects")
    };
    for (key, value) in overrides {
        if value.is_null() && key != "thinkingLevel" {
            // `{ providerId: undefined }` drops the field.
            base_object.remove(key);
        } else {
            base_object.insert(key.clone(), value.clone());
        }
    }
    base
}

fn uuid() -> String {
    use aiden_core::{IdSource, RandomIds};
    RandomIds.uuid()
}

fn parse(value: &Value) -> ParsedChatFirstMessage {
    parse_chat_first_message(Some(value)).expect("valid first-message request")
}

/// The TS `syncFile` durability seam.
struct SyncSeam(Box<SyncFile>);

impl ChatStoreIo for SyncSeam {
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        (self.0)(target)
    }
}

fn real_sync(target: &Path) -> io::Result<()> {
    aiden_fs::sync_file(target)
}

fn open_store(directory: &Path, seam: Option<SyncSeam>) -> ChatStore {
    ChatStore::new(
        directory,
        ChatStoreOptions { io: seam.map(|seam| Arc::new(seam) as Arc<dyn ChatStoreIo>), ..ChatStoreOptions::default() },
    )
}

/// `deps` with the TS fixture's defaults: any workspace exists, every skill is unavailable.
struct TestDeps {
    store: Arc<ChatStore>,
    admission: ChatTurnAdmission,
    workspaces: Arc<WorkspaceOperationRegistry>,
    get_workspace: Box<GetWorkspace>,
    prepare_workspace: Option<Box<PrepareWorkspace>>,
    removed: Arc<Mutex<Vec<String>>>,
    skills: Option<HostSkills>,
    analytics: Analytics,
}

impl FirstMessageCommitDeps for TestDeps {
    fn store(&self) -> &ChatStore {
        &self.store
    }

    fn admission(&self) -> &ChatTurnAdmission {
        &self.admission
    }

    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.workspaces
    }

    fn get_workspace(&self, workspace_id: &str) -> Result<Option<FirstMessageWorkspace>, String> {
        (self.get_workspace)(workspace_id)
    }

    fn prepare_workspace(&self, source: &str) -> Result<Option<FirstMessageWorkspaceAssignment>, String> {
        self.prepare_workspace.as_ref().map_or(Ok(None), |prepare| prepare(source))
    }

    fn release_unused_workspace(&self, workspace_id: &str) {
        self.removed.lock().unwrap().push(workspace_id.to_owned());
    }

    fn prepare_skill(&self, request: &FirstMessageSkillRequest<'_>) -> Result<PreparedSkillInvocation, String> {
        match &self.skills {
            Some(skills) => prepare_skill_for_first_message(skills, request),
            None => Err("Skill is unavailable".to_owned()),
        }
    }

    fn report_analytics(&self, event: &str, props: Object) {
        self.analytics.lock().unwrap().push((event.to_owned(), props));
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    store: Arc<ChatStore>,
    owner: Arc<RendererDocumentOwner>,
    turns: ChatTurnAdmission,
    workspaces: Arc<WorkspaceOperationRegistry>,
    analytics: Analytics,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // `t.after(() => owner.invalidate())`.
        self.owner.invalidate();
    }
}

fn fixture() -> Fixture {
    fixture_with(None, ChatTurnAdmissionOptions::default())
}

fn fixture_with(seam: Option<SyncSeam>, admission: ChatTurnAdmissionOptions) -> Fixture {
    let directory = tempfile::Builder::new().prefix("aiden-first-message-").tempdir().unwrap();
    let store = Arc::new(open_store(directory.path(), seam));
    Fixture {
        store,
        owner: RendererDocumentOwner::new(uuid()),
        turns: ChatTurnAdmission::new(admission),
        workspaces: Arc::new(WorkspaceOperationRegistry::new()),
        analytics: Analytics::default(),
        directory,
    }
}

impl Fixture {
    fn deps(&self) -> TestDeps {
        TestDeps {
            store: Arc::clone(&self.store),
            admission: self.turns.clone(),
            workspaces: Arc::clone(&self.workspaces),
            get_workspace: Box::new(|_| Ok(Some(FirstMessageWorkspace::default()))),
            prepare_workspace: None,
            removed: Arc::default(),
            skills: None,
            analytics: Arc::clone(&self.analytics),
        }
    }

    fn committer(&self, deps: TestDeps) -> Arc<FirstMessageCommitter<TestDeps>> {
        Arc::new(FirstMessageCommitter::new(Arc::new(deps)))
    }

    fn owns(&self, input: &ParsedChatFirstMessage) -> bool {
        self.turns.owns(&input.append.chat_id, &input.append.turn_id, self.owner.document_id())
    }

    fn list_ids(&self) -> Vec<String> {
        self.store.list(None).unwrap().iter().map(|meta| str_at(meta, "id")).collect()
    }

    fn handoff(&self, input: &ParsedChatFirstMessage, mut seen: impl FnMut(Option<&PreparedSkillInvocation>)) -> bool {
        let handed = self.turns.handoff(
            &input.append.chat_id,
            &input.append.turn_id,
            self.owner.document_id(),
            |prepared, _release| {
                seen(prepared);
                Ok::<(), String>(())
            },
        );
        matches!(handed, Ok(true))
    }
}

fn at(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn set(value: &mut Value, key: &str, field: Value) {
    value.as_object_mut().expect("an object").insert(key, field);
}

fn str_at(object: &Object, key: &str) -> String {
    object.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn messages(chat: &Object) -> Vec<Value> {
    chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn first_message_id(chat: &Object) -> String {
    messages(chat).first().and_then(|m| m.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn error_text(error: &FirstMessageCommitError) -> String {
    error.to_string()
}

/// `cancelAndSettle(workspace)` with a short bound: it aborts the workspace's operations and must
/// still be waiting (time out) while the commit holds its operation.
fn not_drained(workspaces: &WorkspaceOperationRegistry) -> bool {
    workspaces.cancel_and_settle("workspace", None, Some(Duration::from_millis(50))).is_err()
}

/// A configured "Review" skill, available in every workspace.
fn review_skills(instructions: &str, folder: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> HostSkills {
    let instructions = instructions.to_owned();
    let sources = SkillHostSources::new(
        move || {
            vec![ConfiguredSkill {
                id: "review".to_owned(),
                name: "Review".to_owned(),
                description: "Review changes".to_owned(),
                instructions: instructions.clone(),
                enabled: true,
            }]
        },
        move |id| {
            Some(RegistryWorkspace {
                id: id.to_owned(),
                folder_path: folder(id),
                permission: WorkspacePermission::Ask,
                disabled_skills: Vec::new(),
            })
        },
        || true,
    );
    HostSkills::new(sources).expect("host skills")
}

fn review_invocation_id(skills: &HostSkills) -> String {
    let catalog = skills.catalog("workspace").expect("skill catalog");
    catalog.iter().find(|entry| entry.name == "Review").expect("Review in the catalog").invocation_id.clone()
}

/// ts: first-message parser rejects empty, forged, and oversized requests
#[test]
fn first_message_parser_rejects_empty_forged_and_oversized_requests() {
    for value in [
        request(json!({ "draftId": "../chat" })),
        request(json!({ "message": { "role": "assistant", "content": "forged" } })),
        request(json!({ "message": { "role": "user", "content": "  " } })),
        request(json!({ "message": { "role": "user", "content": "x".repeat(1_048_577) } })),
        // The composer no longer opts a chat into Computer Use; the field is gone.
        request(json!({ "computerUseEnabled": true })),
        request(json!({ "botId": "bot" })),
        request(json!({ "workspaceId": "" })),
    ] {
        assert!(parse_chat_first_message(Some(&value)).is_err(), "{value:?} must be refused");
    }
    let mut original = request(json!({}));
    let parsed = parse(&original);
    set(&mut original, "message", json!({ "role": "user", "content": "changed after admission" }));
    assert_eq!(parsed.append.content, "Investigate the failing build");
}

/// ts: first message publishes a nonempty chat, title, settings, and private durable receipt
#[test]
fn first_message_publishes_a_nonempty_chat_title_settings_and_private_durable_receipt() {
    let f = fixture();
    let parsed = parse(&request(json!({})));
    assert!(f.list_ids().is_empty());
    let committed = f.committer(f.deps()).commit(&parsed, &f.owner).expect("committed");
    let chat = &committed.chat;
    assert_eq!(str_at(chat, "id"), parsed.append.chat_id);
    assert_eq!(str_at(chat, "title"), parsed.append.content);
    assert_eq!(messages(chat).len(), 1);
    assert_eq!(at(&messages(chat)[0], "role"), json!("user"));
    assert!(chat.get("computerUseAllowed").is_none(), "a new chat starts without a Computer Use grant");
    assert_eq!(f.list_ids().first(), Some(&str_at(chat, "id")));
    assert!(f.owns(&parsed));
    assert!(chat_for_renderer(chat).get("firstMessageCommit").is_none());
    let restart = open_store(f.directory.path(), None);
    let reread = restart.get(&parsed.append.chat_id).unwrap().expect("saved chat");
    assert!(chat.get("firstMessageCommit").is_some());
    assert_eq!(reread.get("firstMessageCommit"), chat.get("firstMessageCommit"));
}

/// ts: a new chat's first send saves the new-chat effort on the chat, and only a known level
#[test]
fn a_new_chats_first_send_saves_the_new_chat_effort_on_the_chat_and_only_a_known_level() {
    for value in [request(json!({ "thinkingLevel": "extreme" })), request(json!({ "thinkingLevel": 3 }))] {
        let error = parse_chat_first_message(Some(&value)).expect_err("unknown level refused");
        assert!(error.to_string().contains("Invalid thinking level"), "{error}");
    }
    // No model, no level: a level only describes the model it was picked with.
    let mut no_model = request(json!({ "thinkingLevel": "high" }));
    no_model.as_object_mut().unwrap().remove("providerId");
    no_model.as_object_mut().unwrap().remove("model");
    assert_eq!(parse(&no_model).thinking_level, None);
    assert_eq!(parse(&request(json!({ "thinkingLevel": null }))).thinking_level, None);

    let f = fixture();
    let commit = f.committer(f.deps());
    let chat = commit.commit(&parse(&request(json!({ "thinkingLevel": "high" }))), &f.owner).unwrap().chat.clone();
    assert_eq!(chat.get("thinkingLevel"), Some(&json!("high")));
    // It is the chat's own level from now on: a fresh read and the chat list both carry it.
    let restart = open_store(f.directory.path(), None);
    let id = str_at(&chat, "id");
    assert_eq!(restart.get(&id).unwrap().unwrap().get("thinkingLevel"), Some(&json!("high")));
    let listed = restart.list(None).unwrap();
    let row = listed.iter().find(|meta| str_at(meta, "id") == id).unwrap();
    assert_eq!(row.get("thinkingLevel"), Some(&json!("high")));

    let plain = commit.commit(&parse(&request(json!({}))), &f.owner).unwrap();
    assert!(
        plain.chat.get("thinkingLevel").is_none(),
        "a first send without a level leaves the chat on the model's saved level"
    );
}

/// ts: attachment-only first send retains attachments and an explicit draft title
#[test]
fn attachment_only_first_send_retains_attachments_and_an_explicit_draft_title() {
    let f = fixture();
    let attachment = json!({ "id": "text-1", "name": "notes.txt", "kind": "text", "mimeType": "text/plain", "size": 5, "text": "notes" });
    let parsed = parse(&request(json!({
        "title": "My investigation",
        "message": { "role": "user", "content": "", "attachments": [attachment.clone()] },
    })));
    let chat = f.committer(f.deps()).commit(&parsed, &f.owner).unwrap().chat.clone();
    assert_eq!(str_at(&chat, "title"), "My investigation");
    assert_eq!(at(&messages(&chat)[0], "attachments"), json!([attachment]));
}

/// ts: first send prepares skill instructions for the exact durable user message
#[test]
fn first_send_prepares_skill_instructions_for_the_exact_durable_user_message() {
    let f = fixture();
    let skills = review_skills("Inspect the diff carefully.", |_| None);
    let invocation_id = review_invocation_id(&skills);
    let parsed = parse(&request(json!({
        "skillInvocation": { "version": 1, "invocationId": invocation_id, "displayName": "Review", "source": "configured" },
    })));
    let committed =
        f.committer(TestDeps { skills: Some(skills), ..f.deps() }).commit(&parsed, &f.owner).expect("committed");
    let chat = &committed.chat;
    assert_eq!(at(&messages(chat)[0], "skill"), json!({ "version": 1, "name": "Review", "source": "configured" }));
    let mut prepared_id = None;
    assert!(f.handoff(&parsed, |prepared| prepared_id = prepared.map(|p| p.user_message_id.clone())));
    assert_eq!(prepared_id, Some(first_message_id(chat)));
}

/// ts: duplicate first sends share one operation and mismatched identities cannot overwrite
#[test]
fn duplicate_first_sends_share_one_operation_and_mismatched_identities_cannot_overwrite() {
    let f = fixture();
    // Hold the first commit inside its workspace check so the duplicates arrive while it runs.
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let gate = Mutex::new(Some((entered_tx, release)));
    let commit = f.committer(TestDeps {
        get_workspace: Box::new(move |_| {
            if let Some((entered, release)) = gate.lock().unwrap().take() {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            Ok(Some(FirstMessageWorkspace::default()))
        }),
        ..f.deps()
    });
    let input = request(json!({}));
    let parsed = parse(&input);
    let first = {
        let (commit, parsed, owner) = (Arc::clone(&commit), parsed.clone(), Arc::clone(&f.owner));
        std::thread::spawn(move || commit.commit(&parsed, &owner))
    };
    entered.recv().unwrap();
    let duplicate = {
        let (commit, parsed, owner) = (Arc::clone(&commit), parse(&input), Arc::clone(&f.owner));
        std::thread::spawn(move || commit.commit(&parsed, &owner))
    };
    let mut different = input.clone();
    set(&mut different, "message", json!({ "role": "user", "content": "different" }));
    assert!(commit.commit(&parse(&different), &f.owner).is_err());
    release_tx.send(()).unwrap();
    let first = first.join().unwrap().expect("first send committed");
    let duplicate = duplicate.join().unwrap().expect("duplicate shares the outcome");
    assert!(Arc::ptr_eq(&first, &duplicate), "one operation, one outcome");
    let chat = &first.chat;
    f.turns.release_matching(&str_at(chat, "id"), &parsed.append.turn_id, f.owner.document_id());
    let replay = commit.commit(&parsed, &f.owner).expect("replay");
    assert_eq!(messages(&replay.chat).len(), 1);
    assert_eq!(first_message_id(&replay.chat), first_message_id(chat));
    assert!(!f.owns(&parsed), "replay must not authorize another generation");
    let mut reused = input.clone();
    set(&mut reused, "turnId", json!("turn-reused"));
    let error = commit.commit(&parse(&reused), &f.owner).expect_err("reused draft refused");
    assert!(error_text(&error).contains("already been used"), "{error}");
    assert_eq!(messages(&f.store.get(&str_at(chat, "id")).unwrap().unwrap()).len(), 1);
}

/// ts: a regular or Bot chat identity cannot be claimed by a first-message retry
#[test]
fn a_regular_or_bot_chat_identity_cannot_be_claimed_by_a_first_message_retry() {
    let f = fixture();
    let input = request(json!({}));
    let draft_id = at(&input, "draftId").as_str().unwrap().to_owned();
    f.store
        .create(NewChat {
            id: Some(draft_id.clone()),
            bot_id: Some("bot".to_owned()),
            workspace_id: Some("managed".to_owned()),
            ..NewChat::default()
        })
        .unwrap();
    let error = f.committer(f.deps()).commit(&parse(&input), &f.owner).expect_err("identity is taken");
    assert!(error_text(&error).contains("already been used"), "{error}");
    let stored = f.store.get(&draft_id).unwrap().unwrap();
    assert_eq!(stored.get("botId"), Some(&json!("bot")));
    assert_eq!(messages(&stored).len(), 0);
}

/// ts: completed first-send receipts retain quota until handoff or abandonment
#[test]
fn completed_first_send_receipts_retain_quota_until_handoff_or_abandonment() {
    let f =
        fixture_with(None, ChatTurnAdmissionOptions { max_append_turns: 1.0, ..ChatTurnAdmissionOptions::default() });
    let commit = f.committer(f.deps());
    let first = parse(&request(json!({})));
    let next = parse(&request(json!({})));
    let receipt = commit.commit(&first, &f.owner).expect("first receipt");
    let again = commit.commit(&first, &f.owner).expect("same-lease retry");
    assert!(Arc::ptr_eq(&again, &receipt), "same-lease retry reuses the bounded receipt");
    let error = commit.commit(&next, &f.owner).expect_err("quota is held");
    assert!(error_text(&error).contains("Too many messages"), "{error}");
    assert!(!f.owns(&next));
    assert!(f.handoff(&first, |_| {}));
    let second_receipt = commit.commit(&next, &f.owner).expect("quota returned on handoff");
    assert_eq!(messages(&second_receipt.chat).len(), 1);
    let third = parse(&request(json!({})));
    let error = commit.commit(&third, &f.owner).expect_err("quota is held again");
    assert!(error_text(&error).contains("Too many messages"), "{error}");
    f.turns.release_matching(&next.append.chat_id, &next.append.turn_id, f.owner.document_id());
    assert_eq!(messages(&commit.commit(&third, &f.owner).expect("quota returned on release").chat).len(), 1);
}

/// ts: corrupt and mismatched UUID payload collisions are preserved byte-for-byte
#[test]
fn corrupt_and_mismatched_uuid_payload_collisions_are_preserved_byte_for_byte() {
    let f = fixture();
    let commit = f.committer(f.deps());
    let preserved = |chat_id: &str| -> String {
        // A torn payload is set aside under a hidden sibling by the first read;
        // a parseable mismatched payload stays where it is.
        let names: Vec<String> = std::fs::read_dir(f.directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| {
                *name == format!("{chat_id}.json")
                    || (name.starts_with(&format!(".{chat_id}.json.")) && name.ends_with(".corrupt"))
            })
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        std::fs::read_to_string(f.directory.path().join(&names[0])).unwrap()
    };
    let mismatched = json!({ "id": "another-id", "title": "Keep me", "messages": [], "createdAt": 1, "updatedAt": 1 });
    let mismatched = aiden_json::to_string(&mismatched);
    for contents in ["{interrupted payload".to_owned(), mismatched] {
        let input = parse(&request(json!({})));
        std::fs::write(f.directory.path().join(format!("{}.json", input.append.chat_id)), &contents).unwrap();
        for _attempt in 0..2 {
            let error = commit.commit(&input, &f.owner).expect_err("collision refused");
            assert!(error_text(&error).contains("unreadable existing chat"), "{error}");
            assert_eq!(preserved(&input.append.chat_id), contents);
            assert!(!f.owns(&input));
        }
    }
    assert!(f.list_ids().is_empty());
}

/// ts: missing workspace and skill rejection leave no chat or lease
#[test]
fn missing_workspace_and_skill_rejection_leave_no_chat_or_lease() {
    let f = fixture();
    for kind in ["workspace", "skill"] {
        let mut parsed = parse(&request(json!({})));
        if kind == "skill" {
            parsed.append.skill_reference = Some(ParsedSkillInvocation {
                invocation_id: "configured:test".to_owned(),
                display_name: "test".to_owned(),
                source: "configured",
            });
        }
        let missing = kind == "workspace";
        let commit = f.committer(TestDeps {
            get_workspace: Box::new(move |_| Ok((!missing).then(FirstMessageWorkspace::default))),
            ..f.deps()
        });
        assert!(commit.commit(&parsed, &f.owner).is_err());
        assert!(!f.owns(&parsed));
    }
    assert!(f.list_ids().is_empty());
}

/// ts: owner invalidation before installation aborts without an empty chat
#[test]
fn owner_invalidation_before_installation_aborts_without_an_empty_chat() {
    let f = fixture();
    let owner = Arc::clone(&f.owner);
    let commit = f.committer(TestDeps {
        get_workspace: Box::new(move |_| {
            owner.invalidate();
            Ok(Some(FirstMessageWorkspace::default()))
        }),
        ..f.deps()
    });
    let error = commit.commit(&parse(&request(json!({}))), &f.owner).expect_err("owner lost");
    assert!(error_text(&error).contains("changed"), "{error}");
    assert!(f.list_ids().is_empty());
}

/// ts: workspace cancellation drains first-message preparation before releasing its operation
#[test]
fn workspace_cancellation_drains_first_message_preparation_before_releasing_its_operation() {
    let f = fixture();
    let (started_tx, started) = mpsc::channel::<()>();
    let (complete_tx, waiting) = mpsc::channel::<()>();
    let gate = Mutex::new(Some((started_tx, waiting)));
    let commit = f.committer(TestDeps {
        get_workspace: Box::new(move |_| {
            if let Some((started, waiting)) = gate.lock().unwrap().take() {
                started.send(()).unwrap();
                waiting.recv().unwrap();
            }
            Ok(Some(FirstMessageWorkspace::default()))
        }),
        ..f.deps()
    });
    let writing = {
        let (commit, parsed, owner) = (Arc::clone(&commit), parse(&request(json!({}))), Arc::clone(&f.owner));
        std::thread::spawn(move || commit.commit(&parsed, &owner))
    };
    started.recv().unwrap();
    // The cancellation aborts the operation but cannot settle while the preparation still runs.
    assert!(not_drained(&f.workspaces));
    complete_tx.send(()).unwrap();
    let error = writing.join().unwrap().expect_err("the cancelled commit is refused");
    assert!(error_text(&error).contains("changed"), "{error}");
    f.workspaces.cancel_and_settle("workspace", None, None).expect("drained once the commit settled");
    assert!(f.list_ids().is_empty());
}

/// ts: an owner lost during the durable write keeps ownership until that write settles
#[test]
fn an_owner_lost_during_the_durable_write_keeps_ownership_until_that_write_settles() {
    let (reached_tx, writing) = mpsc::channel::<()>();
    let (finish_tx, held) = mpsc::channel::<()>();
    let gate = Mutex::new(Some((reached_tx, held)));
    let f = fixture_with(
        Some(SyncSeam(Box::new(move |target| {
            if target.to_string_lossy().ends_with(".chat-write.tmp")
                && let Some((reached, held)) = gate.lock().unwrap().take()
            {
                reached.send(()).unwrap();
                held.recv().unwrap();
            }
            real_sync(target)
        }))),
        ChatTurnAdmissionOptions::default(),
    );
    let input = parse(&request(json!({})));
    let commit = f.committer(f.deps());
    let outcome = {
        let (commit, input, owner) = (Arc::clone(&commit), input.clone(), Arc::clone(&f.owner));
        std::thread::spawn(move || commit.commit(&input, &owner))
    };
    writing.recv().unwrap();
    f.owner.invalidate();
    assert!(not_drained(&f.workspaces), "the workspace must wait for the write that is still running");

    finish_tx.send(()).unwrap();
    let settled = outcome.join().unwrap();
    f.workspaces.cancel_and_settle("workspace", None, None).expect("drained once the write settled");
    let durable = f.store.get(&input.append.chat_id).unwrap();
    // The sender's answer and the disk agree, and the message exists at most once.
    assert_eq!(durable.as_ref().map_or(0, |chat| messages(chat).len()), usize::from(settled.is_ok()));

    let next = RendererDocumentOwner::new(uuid());
    let retry = f.committer(f.deps());
    let replayed = retry.commit(&input, &next).expect("a new document replays the draft");
    assert_eq!(messages(&replayed.chat).len(), 1);
    assert_eq!(f.list_ids(), vec![input.append.chat_id.clone()]);
    next.invalidate();
}

/// ts: payload failure keeps draft retryable; index uncertainty blocks retry and recovers a nonempty chat
#[test]
fn payload_failure_keeps_draft_retryable_index_uncertainty_blocks_retry_and_recovers_a_nonempty_chat() {
    for phase in ["chat-write", "index-write"] {
        let suffix = format!(".{phase}.tmp");
        let f = fixture_with(
            Some(SyncSeam(Box::new(move |target| {
                if target.to_string_lossy().ends_with(&suffix) {
                    return Err(io::Error::other(format!("Injected {phase} failure")));
                }
                real_sync(target)
            }))),
            ChatTurnAdmissionOptions::default(),
        );
        let input = parse(&request(json!({})));
        let assignment_released = Arc::new(AtomicBool::new(false));
        let deps = {
            let released = Arc::clone(&assignment_released);
            TestDeps {
                prepare_workspace: Some(Box::new(move |_| {
                    let released = Arc::clone(&released);
                    Ok(Some(FirstMessageWorkspaceAssignment::new("private-target", move || {
                        released.store(true, Ordering::SeqCst);
                    })))
                })),
                ..f.deps()
            }
        };
        let removed = Arc::clone(&deps.removed);
        let failure = f.committer(deps).commit(&input, &f.owner).expect_err("injected failure");
        assert_eq!(
            assignment_released.load(Ordering::SeqCst),
            phase == "chat-write",
            "an uncertain target stays reserved until reconciliation"
        );
        let expected_removed: Vec<String> =
            if phase == "chat-write" { vec!["private-target".to_owned()] } else { Vec::new() };
        assert_eq!(*removed.lock().unwrap(), expected_removed);
        assert_eq!(failure.is_append_reconciliation_required(), phase == "index-write", "{failure}");
        assert_eq!(f.turns.requires_append_reconciliation(f.owner.document_id()), phase == "index-write");
        let restart = open_store(f.directory.path(), None);
        let chat = restart.get(&input.append.chat_id).unwrap();
        assert_eq!(chat.as_ref().map_or(0, |chat| messages(chat).len()), usize::from(phase == "index-write"));
        assert_eq!(restart.list(None).unwrap().len(), usize::from(phase == "index-write"));
    }
}

/// ts: private first send keeps its selected skill authoritative through folder allocation and replay
#[test]
fn private_first_send_keeps_its_selected_skill_authoritative_through_folder_allocation_and_replay() {
    let f = fixture();
    let skills = review_skills("Look for incorrect behavior.", |id| Some(format!("/private/{id}")));
    let invocation_id = review_invocation_id(&skills);
    let allocated = Arc::new(AtomicUsize::new(0));
    let commit = {
        let allocated = Arc::clone(&allocated);
        f.committer(TestDeps {
            prepare_workspace: Some(Box::new(move |_| {
                let n = allocated.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(Some(FirstMessageWorkspaceAssignment::new(format!("private-{n}"), || {})))
            })),
            skills: Some(skills),
            ..f.deps()
        })
    };
    let parsed = parse(&request(json!({
        "skillInvocation": { "version": 1, "invocationId": invocation_id, "displayName": "Review", "source": "configured" },
    })));
    let chat = commit.commit(&parsed, &f.owner).expect("committed").chat.clone();
    assert_eq!(str_at(&chat, "workspaceId"), "private-1");
    assert_eq!(at(&at(&messages(&chat)[0], "skill"), "name"), json!("Review"));
    let mut prepared_workspace = None;
    let mut prepared_prompt = None;
    assert!(f.handoff(&parsed, |prepared| {
        prepared_workspace = prepared.map(|p| p.workspace_id.clone());
        prepared_prompt = prepared.map(|p| p.formatted_prompt.clone());
    }));
    assert_eq!(prepared_workspace, Some(str_at(&chat, "workspaceId")));
    assert!(prepared_prompt.is_some_and(|prompt| prompt.contains("Look for incorrect behavior.")));
    f.turns.release_matching(&str_at(&chat, "id"), &parsed.append.turn_id, f.owner.document_id());
    let replay = commit.commit(&parsed, &f.owner).expect("replay");
    assert_eq!(str_at(&replay.chat, "id"), str_at(&chat, "id"));
    assert_eq!(str_at(&replay.chat, "workspaceId"), "private-1");
    assert_eq!(allocated.load(Ordering::SeqCst), 1, "a replay never allocates another folder");
}

/// ts: a first message counts its new chat once, not on a replay and not when the workspace is gone
#[test]
fn a_first_message_counts_its_new_chat_once_not_on_a_replay_and_not_when_the_workspace_is_gone() {
    let f = fixture();
    let sent = Arc::clone(&f.analytics);
    let commit = f.committer(TestDeps {
        get_workspace: Box::new(|_| {
            Ok(Some(FirstMessageWorkspace { scratch: true, ..FirstMessageWorkspace::default() }))
        }),
        ..f.deps()
    });
    let parsed = parse(&request(json!({})));
    commit.commit(&parsed, &f.owner).expect("committed");
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "chat_created");
        assert_eq!(Value::Object(sent[0].1.clone()), json!({ "workspace_kind": "scratch" }));
    }
    commit.commit(&parsed, &f.owner).expect("replay");
    assert_eq!(sent.lock().unwrap().len(), 1, "a replay confirms delivery; it creates nothing");

    let gone = f.committer(TestDeps { get_workspace: Box::new(|_| Ok(None)), ..f.deps() });
    assert!(gone.commit(&parse(&request(json!({}))), &f.owner).is_err());
    assert_eq!(sent.lock().unwrap().len(), 1);
}
