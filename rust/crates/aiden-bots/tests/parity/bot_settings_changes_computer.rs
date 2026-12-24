//! port-of: main/services/bot-settings-changes/ports.test.ts
//! port-of: main/services/bot-settings-changes/service.test.ts
//! port-of: main/services/bot-settings-changes/tool.test.ts
//!
//! The Bot's Linux computer and its schedules, asked for from chat.

use std::sync::{Arc, Mutex};

use aiden_bots::capability::shared::{
    BotAccessUpdate, BotAccessView, BotCapabilityCatalog, BotCapabilityOption, BotCustomSelection, BotModelOption,
    BotProviderOption,
};
use aiden_bots::settings_changes::{
    BOT_SETTINGS_CHANGE_ENTRY_KIND, BotSettingsChangeContext, BotSettingsChangeDecision, BotSettingsChangeError,
    BotSettingsChangeService, BotSettingsChangeServiceOptions, BotSettingsChangeStatus, BotSettingsComputer,
    BotSettingsComputers, BotSettingsModelOption, BotSettingsModelRef, BotSettingsPatch, BotSettingsPortDeps,
    BotSettingsPorts, BotSettingsSchedules, CreatedBotComputer, UpdateBotToolCall, UpdateBotToolEntry,
    bot_settings_computer_line, create_bot_settings_change_service, create_bot_settings_ports, update_bot_read_outside,
};
use aiden_bots::types::{BotDefinition, BotUpdateInput, DEFAULT_BOT_AVATAR};
use aiden_shared::bot_computer_target::{BotComputerAssignTarget, BotComputerKind};
use serde_json::{Value, json};

const BOT: &str = "bot:one";
const SCHEDULES_ID: &str = "bc_other_opaqueSchedulesId123";

fn existing(id: &str) -> BotComputerAssignTarget {
    BotComputerAssignTarget::Existing { computer_id: id.into() }
}

fn new_computer(name: &str) -> BotComputerAssignTarget {
    BotComputerAssignTarget::New { name: Some(name.into()) }
}

fn model(id: &str) -> BotSettingsModelRef {
    BotSettingsModelRef { provider_id: "provider:a".into(), model_id: id.into() }
}

#[derive(Clone)]
struct Vm {
    id: String,
    name: String,
    kind: BotComputerKind,
    bots: Vec<String>,
}

fn vm(id: &str, name: &str, kind: BotComputerKind, bots: &[&str]) -> Vm {
    Vm { id: id.into(), name: name.into(), kind, bots: bots.iter().map(|bot| (*bot).to_owned()).collect() }
}

fn shared_vm() -> Vm {
    vm("shared", "Shared computer", BotComputerKind::Shared, &[])
}

/// The computer host, as settings from chat sees it.
#[derive(Default)]
struct Computers {
    assigned: Mutex<Option<BotComputerAssignTarget>>,
    vms: Mutex<Vec<Vm>>,
    operations: Mutex<Vec<String>>,
    read_error: Mutex<Option<String>>,
    assign_error: Mutex<Option<String>>,
    /// Another Bot joined the new computer before it could be deleted.
    joined_by_another: Mutex<bool>,
}

impl Computers {
    fn new(assigned: Option<BotComputerAssignTarget>, vms: Vec<Vm>) -> Arc<Self> {
        Arc::new(Self { assigned: Mutex::new(assigned), vms: Mutex::new(vms), ..Default::default() })
    }

    fn assigned(&self) -> Option<BotComputerAssignTarget> {
        self.assigned.lock().unwrap().clone()
    }

    fn ids(&self) -> Vec<String> {
        self.vms.lock().unwrap().iter().map(|vm| vm.id.clone()).collect()
    }

    fn operations(&self) -> Vec<String> {
        self.operations.lock().unwrap().clone()
    }

    fn did(&self, operation: impl Into<String>) {
        self.operations.lock().unwrap().push(operation.into());
    }
}

impl BotSettingsComputers for Computers {
    fn read(&self, _: &str) -> Result<Option<BotComputerAssignTarget>, String> {
        self.read_error.lock().unwrap().clone().map_or_else(|| Ok(self.assigned()), Err)
    }

    fn list(&self, bot_id: &str) -> Result<Vec<BotSettingsComputer>, String> {
        let vms = self.vms.lock().unwrap();
        let usable = vms.iter().filter(|vm| vm.kind == BotComputerKind::Shared || vm.bots.iter().any(|b| b == bot_id));
        Ok(usable.map(|vm| BotSettingsComputer { id: vm.id.clone(), name: vm.name.clone(), kind: vm.kind }).collect())
    }

    fn refusal(&self, bot_id: &str, target: &BotComputerAssignTarget) -> Result<Option<String>, String> {
        let BotComputerAssignTarget::Existing { computer_id } = target else { return Ok(None) };
        if !self.ids().contains(computer_id) {
            return Ok(Some(format!("No Bot computer with id \"{computer_id}\" exists.")));
        }
        let mine = self.list(bot_id)?.iter().any(|vm| vm.id == *computer_id);
        Ok((!mine).then(|| "You can't attach to another Bot's dedicated computer from chat.".to_owned()))
    }

    fn assign(&self, _: &str, target: &BotComputerAssignTarget) -> Result<Option<CreatedBotComputer>, String> {
        if let Some(error) = self.assign_error.lock().unwrap().clone() {
            return Err(error);
        }
        let (now, make) = match target {
            BotComputerAssignTarget::Shared => {
                self.did("assign shared");
                (target.clone(), (!self.ids().contains(&"shared".to_owned())).then(shared_vm))
            }
            BotComputerAssignTarget::Existing { computer_id } => {
                self.did(format!("assign {computer_id}"));
                (target.clone(), None)
            }
            BotComputerAssignTarget::New { name } => {
                self.did("assign new");
                let name = name.as_deref().unwrap_or("New");
                (existing("vm-new"), Some(vm("vm-new", name, BotComputerKind::Dedicated, &[BOT])))
            }
        };
        *self.assigned.lock().unwrap() = Some(now);
        Ok(make.map(|vm| {
            let created = CreatedBotComputer { computer_id: vm.id.clone(), creation_token: format!("token-{}", vm.id) };
            self.vms.lock().unwrap().push(vm);
            created
        }))
    }

    fn unassign(&self, _: &str) -> Result<(), String> {
        self.did("unassign");
        *self.assigned.lock().unwrap() = None;
        Ok(())
    }

    fn delete_created(&self, created: &CreatedBotComputer) -> Result<(), String> {
        self.did(format!("delete {} {}", created.computer_id, created.creation_token));
        if !*self.joined_by_another.lock().unwrap() {
            self.vms.lock().unwrap().retain(|vm| vm.id != created.computer_id);
        }
        Ok(())
    }
}

/// Scheduled tasks in Settings, and what this Bot was granted.
#[derive(Default)]
struct Schedules {
    on: Mutex<bool>,
    order: Mutex<Vec<String>>,
}

impl BotSettingsSchedules for Schedules {
    fn granted(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    fn on_for_all(&self) -> Result<bool, String> {
        Ok(*self.on.lock().unwrap())
    }
    fn turn_on_for_all(&self) -> Result<bool, String> {
        self.order.lock().unwrap().push("turn on".into());
        Ok(!std::mem::replace(&mut *self.on.lock().unwrap(), true))
    }
    fn turn_off_for_all(&self) -> Result<(), String> {
        self.order.lock().unwrap().push("turn off".into());
        *self.on.lock().unwrap() = false;
        Ok(())
    }
}

/// The Bot and access stores.
struct Stores {
    computers: Option<Arc<Computers>>,
    schedules: Option<Arc<Schedules>>,
    bot: Mutex<BotDefinition>,
    model: Mutex<BotSettingsModelRef>,
    /// Custom access with these other capabilities; full access without.
    capabilities: Mutex<Option<Vec<String>>>,
    refuse_identity: Mutex<bool>,
    refuse_access: Mutex<bool>,
    /// The person edits the Bot right after the change wrote it.
    edited_since: Mutex<bool>,
    broadcasts: Mutex<usize>,
}

struct Deps(Arc<Stores>);

impl BotSettingsPortDeps for Deps {
    fn get_bot(&self, _: &str) -> Result<Option<BotDefinition>, String> {
        Ok(Some(self.0.bot.lock().unwrap().clone()))
    }
    fn model_selection(&self, _: &str) -> Result<Option<BotSettingsModelRef>, String> {
        Ok(Some(self.0.model.lock().unwrap().clone()))
    }
    fn get_bot_access(&self, _: &str) -> Result<BotAccessView, String> {
        let capabilities = self.0.capabilities.lock().unwrap().clone();
        let model = self.0.model.lock().unwrap().clone();
        Ok(BotAccessView {
            bot_id: BOT.into(),
            revision: "access-1".into(),
            policy_epoch: "1".into(),
            summary: String::new(),
            access_mode: if capabilities.is_some() { "custom" } else { "full" }.into(),
            custom: capabilities.map(|other_capability_ids| BotCustomSelection {
                provider_id: model.provider_id,
                model_id: model.model_id,
                file_scope_ids: vec![],
                shell_enabled: false,
                connection_ids: vec![],
                skill_ids: vec![],
                other_capability_ids,
            }),
        })
    }
    fn capability_catalog(&self, _: &str) -> Result<BotCapabilityCatalog, String> {
        Ok(BotCapabilityCatalog {
            revision: "catalog-1".into(),
            providers: vec![BotProviderOption {
                id: "provider:a".into(),
                label: "A".into(),
                available: true,
                models: vec![BotModelOption {
                    id: "model:fast".into(),
                    label: "Fast".into(),
                    available: true,
                    supports_images: None,
                }],
            }],
            file_scopes: vec![],
            shell_available: false,
            connections: vec![],
            skills: vec![],
            skills_enabled: None,
            other_capabilities: vec![BotCapabilityOption {
                id: SCHEDULES_ID.into(),
                label: "Schedules".into(),
                available: true,
                description: None,
            }],
            notice: Value::Null,
        })
    }
    fn bot_web_search_enabled(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    fn update_bot_access_refusing_drifted_grants(
        &self,
        _: &str,
        _: &str,
        access: BotAccessUpdate,
    ) -> Result<(), BotSettingsChangeError> {
        if let Some(schedules) = &self.0.schedules {
            let on = *schedules.on.lock().unwrap();
            schedules.order.lock().unwrap().push(format!("write access, schedules on: {on}"));
        }
        if *self.0.refuse_access.lock().unwrap() {
            return Err(BotSettingsChangeError::Conflict);
        }
        if let BotAccessUpdate::Custom { custom, .. } = access {
            *self.0.capabilities.lock().unwrap() = Some(custom.other_capability_ids);
        }
        Ok(())
    }
    fn update_bot(&self, input: BotUpdateInput) -> Result<String, BotSettingsChangeError> {
        let mut bot = self.0.bot.lock().unwrap();
        if *self.0.refuse_identity.lock().unwrap() || input.expected_revision != bot.revision {
            return Err(BotSettingsChangeError::Conflict);
        }
        bot.name = input.name;
        bot.revision.push('+');
        let written = bot.revision.clone();
        if std::mem::take(&mut *self.0.edited_since.lock().unwrap()) {
            bot.revision.push('+');
        }
        Ok(written)
    }
    fn cancel_wake_ups(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn computers(&self) -> Option<&dyn BotSettingsComputers> {
        self.0.computers.as_deref().map(|computers| computers as &dyn BotSettingsComputers)
    }
    fn schedules(&self) -> Option<&dyn BotSettingsSchedules> {
        self.0.schedules.as_deref().map(|schedules| schedules as &dyn BotSettingsSchedules)
    }
    fn broadcast_changed(&self, _: &str) {
        *self.0.broadcasts.lock().unwrap() += 1;
    }
}

fn stores(computers: Option<Arc<Computers>>, schedules: Option<Arc<Schedules>>) -> Arc<Stores> {
    Arc::new(Stores {
        computers,
        schedules,
        bot: Mutex::new(BotDefinition {
            id: BOT.into(),
            revision: "bot-1".into(),
            name: "Chief".into(),
            description: None,
            instructions: "Help me plan.".into(),
            avatar: DEFAULT_BOT_AVATAR,
            created_at: 0,
            updated_at: 0,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        }),
        model: Mutex::new(model("model:slow")),
        capabilities: Mutex::new(None),
        refuse_identity: Mutex::new(false),
        refuse_access: Mutex::new(false),
        edited_since: Mutex::new(false),
        broadcasts: Mutex::new(0),
    })
}

fn ports_of(stores: &Arc<Stores>) -> BotSettingsPorts<Deps> {
    create_bot_settings_ports(Deps(Arc::clone(stores)))
}

/// Writes against the settings as they are now.
fn write(stores: &Arc<Stores>, patch: &BotSettingsPatch) -> Result<(), BotSettingsChangeError> {
    let ports = ports_of(stores);
    let revision = ports.read(BOT).unwrap().1;
    ports.write(BOT, patch, &revision)
}

fn renamed(name: &str, computer: BotComputerAssignTarget) -> BotSettingsPatch {
    BotSettingsPatch { name: Some(name.into()), computer: Some(Some(computer)), ..Default::default() }
}

/// ts: a failed computer assignment in a combined settings patch leaves identity and model untouched
#[test]
fn a_failed_computer_assignment_leaves_identity_and_model_untouched() {
    let computers = Computers::new(Some(BotComputerAssignTarget::Shared), vec![shared_vm()]);
    *computers.assign_error.lock().unwrap() = Some("lume clone failed: out of disk".into());
    let stores = stores(Some(Arc::clone(&computers)), None);
    let patch =
        BotSettingsPatch { model: Some(Some(model("model:fast"))), ..renamed("Renamed", new_computer("Big VM")) };
    assert_eq!(write(&stores, &patch).unwrap_err().to_string(), "lume clone failed: out of disk");
    assert_eq!(stores.bot.lock().unwrap().revision, "bot-1");
    assert_eq!(computers.assigned(), Some(BotComputerAssignTarget::Shared));
    assert_eq!(*stores.broadcasts.lock().unwrap(), 0);
}

/// ts: a combined computer + identity + model write rolls back the assignment and deletes a newly cloned VM when identity or model fails
/// ts: rollback restores prior assignment before non-forced deleteComputer and preserves VM when another Bot attached
#[test]
fn a_refused_change_puts_the_bot_back_and_deletes_only_the_computer_it_made() {
    for joined in [false, true] {
        let computers = Computers::new(Some(BotComputerAssignTarget::Shared), vec![shared_vm()]);
        *computers.joined_by_another.lock().unwrap() = joined;
        let stores = stores(Some(Arc::clone(&computers)), None);
        *stores.refuse_access.lock().unwrap() = true;
        let patch =
            BotSettingsPatch { model: Some(Some(model("model:fast"))), ..renamed("Planner", new_computer("Big Box")) };
        assert_eq!(write(&stores, &patch), Err(BotSettingsChangeError::Conflict));
        assert_eq!(computers.operations(), ["assign new", "assign shared", "delete vm-new token-vm-new"]);
        assert_eq!(computers.assigned(), Some(BotComputerAssignTarget::Shared));
        assert_eq!(computers.ids().contains(&"vm-new".to_owned()), joined);
        assert_eq!(stores.bot.lock().unwrap().name, "Chief");
        assert_eq!(*stores.broadcasts.lock().unwrap(), 0, "nothing is left to show");
    }
}

/// ts: rollbackComputer unassigns a previously computer-less Bot and deletes a freshly cloned shared VM on conflict
#[test]
fn a_refused_change_goes_back_to_no_computer_or_the_one_before() {
    let dedicated = || vm("vm-old", "Old Box", BotComputerKind::Dedicated, &[BOT]);
    let cases: [(Option<BotComputerAssignTarget>, Vec<Vm>, &[&str]); 3] = [
        (None, vec![shared_vm()], &["assign shared", "unassign"]),
        (None, vec![], &["assign shared", "unassign", "delete shared token-shared"]),
        (
            Some(existing("vm-old")),
            vec![dedicated()],
            &["assign shared", "assign vm-old", "delete shared token-shared"],
        ),
    ];
    for (before, vms, operations) in cases {
        let computers = Computers::new(before.clone(), vms);
        let ids = computers.ids();
        let stores = stores(Some(Arc::clone(&computers)), None);
        *stores.refuse_identity.lock().unwrap() = true;
        assert_eq!(
            write(&stores, &renamed("Renamed", BotComputerAssignTarget::Shared)),
            Err(BotSettingsChangeError::Conflict)
        );
        assert_eq!(computers.operations(), operations);
        assert_eq!(computers.assigned(), before);
        assert_eq!(computers.ids(), ids);
    }
}

/// ts: computer write fails before assignComputer when readComputer or listComputers fails
#[test]
fn the_bot_stays_put_when_where_it_was_cant_be_read() {
    let computers = Computers::new(None, vec![]);
    *computers.read_error.lock().unwrap() = Some("state store corrupt".into());
    let stores = stores(Some(Arc::clone(&computers)), None);
    let patch = BotSettingsPatch { computer: Some(Some(BotComputerAssignTarget::Shared)), ..Default::default() };
    assert_eq!(write(&stores, &patch).unwrap_err().to_string(), "state store corrupt");
    assert_eq!(computers.operations(), Vec::<String>::new());
}

/// Rust-only: the person's edit since keeps the new name, and the Bot still goes back to its computer.
#[test]
fn a_bot_is_put_back_even_when_its_name_cant_be() {
    let computers = Computers::new(Some(BotComputerAssignTarget::Shared), vec![shared_vm()]);
    let stores = stores(Some(Arc::clone(&computers)), None);
    *stores.refuse_access.lock().unwrap() = true;
    *stores.edited_since.lock().unwrap() = true;
    let patch =
        BotSettingsPatch { model: Some(Some(model("model:fast"))), ..renamed("Planner", new_computer("Big Box")) };
    assert_eq!(write(&stores, &patch), Err(BotSettingsChangeError::Conflict));
    assert_eq!(stores.bot.lock().unwrap().name, "Planner");
    assert_eq!(computers.assigned(), Some(BotComputerAssignTarget::Shared));
    assert_eq!(*stores.broadcasts.lock().unwrap(), 1, "the name that stayed is shown");
}

/// ts: enabling schedules enables global schedules before writing the real opaque capability id and rolls back on failure
#[test]
fn schedules_are_turned_on_for_all_before_the_grant_and_off_again_when_it_is_refused() {
    let schedules = Arc::new(Schedules::default());
    let stores = stores(None, Some(Arc::clone(&schedules)));
    *stores.capabilities.lock().unwrap() = Some(vec!["bc_other_web".into()]);
    let patch = BotSettingsPatch { schedules: Some(true), ..Default::default() };

    *stores.refuse_access.lock().unwrap() = true;
    assert_eq!(write(&stores, &patch), Err(BotSettingsChangeError::Conflict));
    assert!(!*schedules.on.lock().unwrap());
    assert_eq!(
        std::mem::take(&mut *schedules.order.lock().unwrap()),
        ["turn on", "write access, schedules on: true", "turn off"]
    );

    *stores.refuse_access.lock().unwrap() = false;
    write(&stores, &patch).unwrap();
    assert!(*schedules.on.lock().unwrap());
    assert_eq!(*stores.capabilities.lock().unwrap(), Some(vec!["bc_other_web".to_owned(), SCHEDULES_ID.to_owned()]));
    assert_eq!(*schedules.order.lock().unwrap(), ["turn on", "write access, schedules on: true"]);

    // Granted already: nothing to write. Never taken away from chat.
    write(&stores, &patch).unwrap();
    assert_eq!(schedules.order.lock().unwrap().last().unwrap(), "turn on");
    let off = BotSettingsPatch { schedules: Some(false), ..Default::default() };
    assert_eq!(write(&stores, &off).unwrap_err().to_string(), "update_bot can't turn Schedules off from chat.");
}

/// The service over the real ports, so Apply goes all the way to the fakes.
struct Chat {
    _dir: tempfile::TempDir,
    service: BotSettingsChangeService,
    entries: Arc<Mutex<Vec<Value>>>,
}

fn chat(stores: &Arc<Stores>) -> Chat {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (read, write) = (ports_of(stores), ports_of(stores));
    let entries = Arc::new(Mutex::new(Vec::new()));
    let appended = Arc::clone(&entries);
    let computers = stores.computers.clone().map(|computers| computers as Arc<dyn BotSettingsComputers>);
    let schedules = stores.schedules.clone().map(|schedules| schedules as Arc<dyn BotSettingsSchedules>);
    let fast = BotSettingsModelOption {
        provider_id: "provider:a".into(),
        model_id: "model:fast".into(),
        label: "Fast".into(),
    };
    let service = create_bot_settings_change_service(BotSettingsChangeServiceOptions {
        profile_dir: Box::new(move || root.clone()),
        read: Box::new(move |bot| read.read(bot)),
        models: Box::new(move |_| Ok(vec![fast.clone()])),
        write: Box::new(move |bot, patch, revision| write.write(bot, patch, revision)),
        computers,
        schedules,
        append_entry: Box::new(move |_, kind, data| {
            if kind == BOT_SETTINGS_CHANGE_ENTRY_KIND {
                appended.lock().unwrap().push(data);
            }
            Ok(())
        }),
        now: None,
        new_id: None,
    });
    Chat { _dir: dir, service, entries }
}

impl Chat {
    /// `update_bot` in a run the person started, in a chat that read nothing from outside.
    fn ask(&self, input: Value) -> Result<String, String> {
        let context = BotSettingsChangeContext { owner: true, read_outside: false, append: None };
        self.service.call(BOT, &input, &context).map_err(|error| error.to_string())
    }

    fn last(&self) -> Value {
        self.entries.lock().unwrap().last().unwrap().clone()
    }

    fn apply_last(&self) -> (Option<BotSettingsChangeStatus>, Option<String>) {
        let id = self.last()["changeId"].as_str().unwrap().to_owned();
        let answer = self.service.respond(BOT, &id, BotSettingsChangeDecision::Apply, None).unwrap();
        (answer.status, answer.message)
    }
}

/// ts: update_bot computer selection always waits for the person to apply, while computerMode stays person-only
#[test]
fn a_computer_change_always_waits_for_the_person() {
    let computers = Computers::new(Some(BotComputerAssignTarget::Shared), vec![shared_vm()]);
    let chat = chat(&stores(Some(Arc::clone(&computers)), None));

    let read: Value = serde_json::from_str(&chat.ask(json!({})).unwrap()).unwrap();
    assert_eq!(read["computers"], json!([{ "id": "shared", "name": "Shared computer", "kind": "shared" }]));
    assert_eq!(read["settings"]["computer"], json!({ "kind": "shared" }));

    assert!(chat.ask(json!({ "computerMode": "full" })).unwrap_err().contains("Only the person"));
    let missing = json!({ "computer": { "kind": "existing", "computerId": "vm-missing" } });
    assert_eq!(chat.ask(missing).unwrap_err(), "No Bot computer with id \"vm-missing\" exists.");
    let same = json!({ "computer": { "kind": "existing", "computerId": "shared" } });
    assert!(chat.ask(same).unwrap().starts_with("Nothing changed"));
    assert!(chat.entries.lock().unwrap().is_empty());

    let asked = chat.ask(json!({ "computer": { "kind": "new", "name": "Research Linux" } })).unwrap();
    assert_eq!(
        asked,
        "Change computer? Changing this Bot's computer is the person's call, so the change waits for them to apply it: Computer: New dedicated computer (Research Linux)."
    );
    assert!(computers.operations().is_empty(), "no computer is made or switched before Apply");
    let card = chat.last();
    assert_eq!((card["mode"].as_str(), card["heldReason"].as_str()), (Some("held"), Some("widens")));
    assert_eq!(card["fields"], json!(["computer"]));
    assert_eq!(card["lines"], json!(["Computer: New dedicated computer (Research Linux)"]));
    assert_eq!(card["computer"], json!({ "kind": "new", "name": "Research Linux" }));
    assert_eq!(chat.apply_last(), (Some(BotSettingsChangeStatus::Applied), None));
    assert_eq!(computers.assigned(), Some(existing("vm-new")));

    chat.ask(json!({ "computer": "shared" })).unwrap();
    assert_eq!(chat.last()["lines"], json!(["Computer: Shared computer"]));
    assert_eq!(chat.last()["mode"], "held");
    assert_eq!(chat.apply_last(), (Some(BotSettingsChangeStatus::Applied), None));
    assert_eq!(computers.assigned(), Some(BotComputerAssignTarget::Shared));
}

/// ts: update_bot scopes listed computers per calling Bot and refuses attaching to another Bot's dedicated VM
#[test]
fn another_bots_own_computer_is_neither_listed_nor_taken() {
    let other = vm("vm-other", "Other Bot's box", BotComputerKind::Dedicated, &["bot:two"]);
    let mine = vm("vm-mine", "Mine", BotComputerKind::Dedicated, &[BOT]);
    let computers = Computers::new(Some(BotComputerAssignTarget::Shared), vec![shared_vm(), other, mine]);
    let chat = chat(&stores(Some(Arc::clone(&computers)), None));

    let read: Value = serde_json::from_str(&chat.ask(json!({})).unwrap()).unwrap();
    let ids: Vec<&str> = read["computers"].as_array().unwrap().iter().filter_map(|vm| vm["id"].as_str()).collect();
    assert_eq!(ids, ["shared", "vm-mine"]);
    let take = json!({ "computer": { "kind": "existing", "computerId": "vm-other" } });
    assert!(chat.ask(take).unwrap_err().contains("another Bot's dedicated computer"));

    // The computer it is already on doesn't hold a rename.
    let renamed = chat.ask(json!({ "name": "Chief 2", "computer": "shared" })).unwrap();
    assert!(renamed.starts_with("Settings updated: Name: Chief → Chief 2."), "{renamed}");

    // Gone, or given to another Bot, by the time the person presses Apply.
    chat.ask(json!({ "computer": { "kind": "existing", "computerId": "vm-mine" } })).unwrap();
    computers.vms.lock().unwrap().retain(|vm| vm.id != "vm-mine");
    assert_eq!(chat.apply_last(), (None, Some("No Bot computer with id \"vm-mine\" exists.".to_owned())));
    assert!(computers.operations().is_empty());
}

/// Rust-only: where Bots can't have a computer, none is listed, and applying one says why.
#[test]
fn a_device_without_bot_computers_says_so() {
    let stores = stores(None, None);
    let chat = chat(&stores);
    let read: Value = serde_json::from_str(&chat.ask(json!({})).unwrap()).unwrap();
    assert!(read.get("computers").is_none() && read["settings"].get("computer").is_none());
    let patch = BotSettingsPatch { computer: Some(Some(BotComputerAssignTarget::Shared)), ..Default::default() };
    assert_eq!(write(&stores, &patch).unwrap_err().to_string(), "Bot computers aren't available on this device.");
}

/// ts: update_bot schedules: true always holds on a card and enables Schedules when the person applies
/// ts: update_bot schedules: true discloses when applying will also enable global Scheduled tasks
#[test]
fn schedules_wait_for_the_person_and_say_what_else_they_turn_on() {
    let schedules = Arc::new(Schedules::default());
    let stores = stores(None, Some(Arc::clone(&schedules)));
    *stores.capabilities.lock().unwrap() = Some(vec![]);
    let chat = chat(&stores);

    let asked = chat.ask(json!({ "schedules": true })).unwrap();
    assert!(asked.starts_with("Enable schedules? "), "{asked}");
    let card = chat.last();
    assert_eq!((card["mode"].as_str(), card["heldReason"].as_str()), (Some("held"), Some("widens")));
    assert_eq!(card["fields"], json!(["schedules"]));
    assert_eq!(card["lines"], json!(["Schedules: On (also enables Scheduled tasks in Aiden Settings)"]));
    assert!(!*schedules.on.lock().unwrap(), "nothing is turned on before Apply");

    assert_eq!(chat.apply_last(), (Some(BotSettingsChangeStatus::Applied), None));
    assert!(*schedules.on.lock().unwrap());
    assert_eq!(*stores.capabilities.lock().unwrap(), Some(vec![SCHEDULES_ID.to_owned()]));

    chat.ask(json!({ "schedules": true })).unwrap();
    assert_eq!(chat.last()["lines"], json!(["Schedules: On"]));
}

/// ts: updateBotReadOutside detects non-toolResult untrusted inputs and scopes to current turn
#[test]
fn only_what_the_current_turn_read_holds_a_change() {
    let user = |id: &str, kind: &str, text: &str| UpdateBotToolEntry {
        id: id.into(),
        kind: kind.into(),
        data: None,
        model: vec![json!({ "role": "user", "content": text })],
    };
    let fetched = || UpdateBotToolEntry {
        id: "e1".into(),
        kind: "pi.toolResult".into(),
        data: None,
        model: vec![json!({ "role": "toolResult", "toolName": "web_fetch", "content": [] })],
    };
    let peer = || user("e2", "aiden.peer-input", "Peer text");
    let person = || user("e4", "aiden.person-input", "Please set a daily briefing");
    // Oldest first.
    let outside = |entries: Vec<UpdateBotToolEntry>, inputs: &[&str]| {
        let inputs: Vec<String> = inputs.iter().map(|id| (*id).to_owned()).collect();
        update_bot_read_outside(&UpdateBotToolCall {
            entries: &|| Ok(entries.clone()),
            run_input_entries: &|| Ok(inputs.clone()),
            cancelled: &|| false,
            append_entry: &|_, _| Ok(()),
        })
    };
    assert!(outside(vec![peer()], &[]));
    assert!(outside(vec![user("e3", "aiden.bot-message-input", "Other bot text")], &[]));
    assert!(!outside(vec![fetched(), person()], &["e4"]), "an earlier request's page doesn't hold this one");
    assert!(!outside(vec![fetched(), person()], &[]));
    assert!(outside(vec![person(), fetched()], &["e4"]));
    assert!(outside(vec![fetched(), peer(), person()], &["e4", "e2"]), "a run that also serves a peer");

    let routine = |text: &str, origin: Value| UpdateBotToolEntry {
        data: Some(json!({ "routineOrigin": origin })),
        ..user("e5", "aiden.routine-input", text)
    };
    assert!(outside(vec![routine("Brief me", Value::Null)], &["e5"]), "a routine whose origin isn't known");
}

/// Rust-only: a card names the computer the person knows, or its id when it is gone.
#[test]
fn a_card_names_the_computer() {
    let names = |id: &str| (id == "vm-1").then(|| "Research".to_owned());
    let line = |target: Option<BotComputerAssignTarget>| bot_settings_computer_line(target.as_ref(), &names);
    assert_eq!(line(None), "Computer: None");
    assert_eq!(line(Some(BotComputerAssignTarget::Shared)), "Computer: Shared computer");
    assert_eq!(line(Some(BotComputerAssignTarget::New { name: None })), "Computer: New dedicated computer");
    assert_eq!(line(Some(existing("vm-1"))), "Computer: Research");
    assert_eq!(line(Some(existing("vm-2"))), "Computer: vm-2");
}
