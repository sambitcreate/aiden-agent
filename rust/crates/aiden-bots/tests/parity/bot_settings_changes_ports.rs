//! port-of: main/services/bot-settings-changes/ports.test.ts

use std::sync::{Arc, Mutex};

use aiden_bots::capability::shared::{
    BotAccessUpdate, BotAccessView, BotCapabilityCatalog, BotCustomSelection, BotModelOption, BotProviderOption,
};
use aiden_bots::settings_changes::{
    BotSettingsChangeError, BotSettingsModelOption, BotSettingsModelRef, BotSettingsPatch, BotSettingsPortDeps,
    BotSettingsPorts, create_bot_settings_ports,
};
use aiden_bots::types::{BotDefinition, BotUpdateInput, DEFAULT_BOT_AVATAR};

const BOT: &str = "bot:one";

fn fast() -> BotSettingsModelRef {
    BotSettingsModelRef { provider_id: "provider:a".into(), model_id: "model:fast".into() }
}

fn slow() -> BotSettingsModelRef {
    BotSettingsModelRef { provider_id: "provider:a".into(), model_id: "model:slow".into() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BotSettingsAccessMode {
    Full,
    Custom,
}

fn custom(model: &BotSettingsModelRef) -> BotCustomSelection {
    BotCustomSelection {
        provider_id: model.provider_id.clone(),
        model_id: model.model_id.clone(),
        file_scope_ids: vec!["scope:docs".into()],
        shell_enabled: false,
        connection_ids: vec!["connection:mail".into()],
        skill_ids: vec![],
        other_capability_ids: vec![],
    }
}

struct FakeStoresState {
    accesses: Vec<BotAccessUpdate>,
    updates: Vec<BotUpdateInput>,
    events: Vec<String>,
    bot: BotDefinition,
    model: BotSettingsModelRef,
    access_mode: BotSettingsAccessMode,
    access_revision: u32,
    access_readable: bool,
    bot_revision: u32,
    during_access_write: Option<Box<dyn FnOnce(&mut FakeStoresState) + Send>>,
    during_identity_write: Option<Box<dyn FnOnce(&mut FakeStoresState) + Send>>,
    after_identity_write: Option<Box<dyn FnOnce(&mut FakeStoresState) + Send>>,
}

struct FakeStoresDeps(Arc<Mutex<FakeStoresState>>);

impl BotSettingsPortDeps for FakeStoresDeps {
    fn get_bot(&self, _: &str) -> Result<Option<BotDefinition>, String> {
        Ok(Some(self.0.lock().unwrap().bot.clone()))
    }
    fn model_selection(&self, _: &str) -> Result<Option<BotSettingsModelRef>, String> {
        Ok(Some(self.0.lock().unwrap().model.clone()))
    }
    fn get_bot_access(&self, _: &str) -> Result<BotAccessView, String> {
        let st = self.0.lock().unwrap();
        if !st.access_readable {
            return Err("access store unavailable".into());
        }
        Ok(BotAccessView {
            bot_id: BOT.into(),
            revision: format!("access-{}", st.access_revision),
            policy_epoch: "epoch:1".into(),
            summary: String::new(),
            access_mode: if st.access_mode == BotSettingsAccessMode::Full { "full" } else { "custom" }.into(),
            custom: (st.access_mode == BotSettingsAccessMode::Custom).then(|| custom(&st.model)),
        })
    }
    fn capability_catalog(&self, _: &str) -> Result<BotCapabilityCatalog, String> {
        let model = |id: &str, label: &str, available| BotModelOption {
            id: id.into(),
            label: label.into(),
            available,
            supports_images: None,
        };
        let provider = |id: &str, label: &str, available| BotProviderOption {
            id: id.into(),
            label: label.into(),
            available,
            models: vec![model("model:fast", "Fast", true), model("model:gone", "Gone", false)],
        };
        Ok(BotCapabilityCatalog {
            revision: "catalog-1".into(),
            providers: vec![provider("provider:a", "A", true), provider("provider:off", "Off", false)],
            file_scopes: vec![],
            shell_available: false,
            connections: vec![],
            skills: vec![],
            skills_enabled: None,
            other_capabilities: vec![],
            notice: serde_json::Value::Null,
        })
    }
    fn bot_web_search_enabled(&self, _: &str) -> Result<bool, String> {
        Ok(true)
    }
    fn update_bot_access_refusing_drifted_grants(
        &self,
        _: &str,
        expected_revision: &str,
        access: BotAccessUpdate,
    ) -> Result<(), BotSettingsChangeError> {
        let mut st = self.0.lock().unwrap();
        if let Some(hook) = st.during_access_write.take() {
            hook(&mut st);
        }
        if expected_revision != format!("access-{}", st.access_revision) {
            return Err(BotSettingsChangeError::Conflict);
        }
        st.model = match &access {
            BotAccessUpdate::Full { provider_id, model_id, .. } => {
                BotSettingsModelRef { provider_id: provider_id.clone().unwrap(), model_id: model_id.clone().unwrap() }
            }
            BotAccessUpdate::Custom { custom, .. } => {
                BotSettingsModelRef { provider_id: custom.provider_id.clone(), model_id: custom.model_id.clone() }
            }
        };
        st.accesses.push(access);
        st.access_revision += 1;
        Ok(())
    }
    fn update_bot(&self, input: BotUpdateInput) -> Result<String, BotSettingsChangeError> {
        let mut st = self.0.lock().unwrap();
        if let Some(hook) = st.during_identity_write.take() {
            hook(&mut st);
        }
        if input.expected_revision != st.bot.revision {
            return Err(BotSettingsChangeError::Conflict);
        }
        st.updates.push(input.clone());
        st.bot_revision += 1;
        st.bot.name = input.name;
        st.bot.description = input.description;
        st.bot.instructions = input.instructions;
        st.bot.avatar = input.avatar;
        st.bot.self_wake_ups = input.self_wake_ups.or(st.bot.self_wake_ups);
        st.bot.interruptions = input.interruptions.or(st.bot.interruptions.take());
        st.bot.revision = format!("bot-{}", st.bot_revision);
        let written = st.bot.revision.clone();
        if let Some(after) = st.after_identity_write.take() {
            after(&mut st);
        }
        Ok(written)
    }
    fn cancel_wake_ups(&self, bot_id: &str) -> Result<(), String> {
        self.0.lock().unwrap().events.push(format!("cancel {bot_id}"));
        Ok(())
    }
    fn broadcast_changed(&self, bot_id: &str) {
        self.0.lock().unwrap().events.push(format!("changed {bot_id}"));
    }
}

fn make_stores(mode: BotSettingsAccessMode) -> (BotSettingsPorts<FakeStoresDeps>, Arc<Mutex<FakeStoresState>>) {
    let state = Arc::new(Mutex::new(FakeStoresState {
        accesses: vec![],
        updates: vec![],
        events: vec![],
        bot: BotDefinition {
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
        },
        model: slow(),
        access_mode: mode,
        access_revision: 1,
        access_readable: true,
        bot_revision: 1,
        during_access_write: None,
        during_identity_write: None,
        after_identity_write: None,
    }));
    (create_bot_settings_ports(FakeStoresDeps(state.clone())), state)
}

/// ts: a model change decided before a desktop access edit is refused and writes nothing
#[test]
fn a_model_change_decided_before_a_desktop_access_edit_is_refused_and_writes_nothing() {
    let (ports, st) = make_stores(BotSettingsAccessMode::Full);
    let revision = ports.read(BOT).unwrap().1;
    st.lock().unwrap().access_revision += 1;
    let err = ports
        .write(
            BOT,
            &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
            &revision,
        )
        .unwrap_err();
    assert_eq!(err, BotSettingsChangeError::Conflict);
    let after = ports.read(BOT).unwrap().0;
    assert_eq!(after.name, "Chief");
    assert_eq!(after.model, Some(slow()));
}

/// ts: a name or description change does not care that the access moved since the read
#[test]
fn a_name_or_description_change_does_not_care_that_the_access_moved_since_the_read() {
    let (ports, st) = make_stores(BotSettingsAccessMode::Full);
    let revision = ports.read(BOT).unwrap().1;
    st.lock().unwrap().access_revision += 1;
    ports
        .write(
            BOT,
            &BotSettingsPatch {
                name: Some("Planner".into()),
                description: Some("Keeps my week".into()),
                ..Default::default()
            },
            &revision,
        )
        .unwrap();
    let after = ports.read(BOT).unwrap().0;
    assert_eq!(after.name, "Planner");
    assert_eq!(after.description, "Keeps my week");
}

/// ts: when the Bot's access can't be read, a model change is refused and nothing is written
#[test]
fn when_the_bots_access_cant_be_read_a_model_change_is_refused_and_nothing_is_written() {
    let (ports, st) = make_stores(BotSettingsAccessMode::Full);
    st.lock().unwrap().access_readable = false;
    let revision = ports.read(BOT).unwrap().1;
    assert!(
        ports
            .write(
                BOT,
                &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                &revision
            )
            .is_err()
    );
    st.lock().unwrap().access_readable = true;
    assert_eq!(
        ports
            .write(
                BOT,
                &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                &revision
            )
            .unwrap_err(),
        BotSettingsChangeError::Conflict
    );
    let after = ports.read(BOT).unwrap().0;
    assert_eq!(after.name, "Chief");
    assert_eq!(after.model, Some(slow()));
}

/// ts: a name and model change whose model write loses a race leaves the name as it was
#[test]
fn a_name_and_model_change_whose_model_write_loses_a_race_leaves_the_name_as_it_was() {
    for mode in [BotSettingsAccessMode::Full, BotSettingsAccessMode::Custom] {
        let (ports, st) = make_stores(mode);
        let revision = ports.read(BOT).unwrap().1;
        st.lock().unwrap().during_access_write = Some(Box::new(|s| s.access_revision += 1));
        assert_eq!(
            ports
                .write(
                    BOT,
                    &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                    &revision
                )
                .unwrap_err(),
            BotSettingsChangeError::Conflict
        );
        let after = ports.read(BOT).unwrap().0;
        assert_eq!(after.name, "Chief");
        assert_eq!(after.model, Some(slow()));
    }
}

/// ts: an uncontested name and model change lands both
#[test]
fn an_uncontested_name_and_model_change_lands_both() {
    for mode in [BotSettingsAccessMode::Full, BotSettingsAccessMode::Custom] {
        let (ports, _) = make_stores(mode);
        let revision = ports.read(BOT).unwrap().1;
        ports
            .write(
                BOT,
                &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                &revision,
            )
            .unwrap();
        let after = ports.read(BOT).unwrap().0;
        assert_eq!(after.name, "Planner");
        assert_eq!(after.model, Some(fast()));
    }
}

/// ts: a name and model change whose name write loses a race to a desktop edit changes neither
#[test]
fn a_name_and_model_change_whose_name_write_loses_a_race_to_a_desktop_edit_changes_neither() {
    for mode in [BotSettingsAccessMode::Full, BotSettingsAccessMode::Custom] {
        let (ports, st) = make_stores(mode);
        let revision = ports.read(BOT).unwrap().1;
        st.lock().unwrap().during_identity_write = Some(Box::new(|s| {
            s.bot_revision += 1;
            s.bot.name = "Desk name".into();
            s.bot.revision = format!("bot-{}", s.bot_revision);
        }));
        assert_eq!(
            ports
                .write(
                    BOT,
                    &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                    &revision
                )
                .unwrap_err(),
            BotSettingsChangeError::Conflict
        );
        let after = ports.read(BOT).unwrap().0;
        assert_eq!(after.name, "Desk name");
        assert_eq!(after.model, Some(slow()));
    }
}

/// ts: a desktop rename landing between the name write and a refused model write stands
#[test]
fn a_desktop_rename_landing_between_the_name_write_and_a_refused_model_write_stands() {
    for mode in [BotSettingsAccessMode::Full, BotSettingsAccessMode::Custom] {
        let (ports, st) = make_stores(mode);
        let revision = ports.read(BOT).unwrap().1;
        {
            let mut s = st.lock().unwrap();
            s.after_identity_write = Some(Box::new(|s| {
                s.bot_revision += 1;
                s.bot.name = "Desk name".into();
                s.bot.revision = format!("bot-{}", s.bot_revision);
            }));
            s.during_access_write = Some(Box::new(|s| s.access_revision += 1));
        }
        assert_eq!(
            ports
                .write(
                    BOT,
                    &BotSettingsPatch { name: Some("Planner".into()), model: Some(Some(fast())), ..Default::default() },
                    &revision
                )
                .unwrap_err(),
            BotSettingsChangeError::Conflict
        );
        let after = ports.read(BOT).unwrap().0;
        assert_eq!(after.name, "Desk name");
        assert_eq!(after.model, Some(slow()));
    }
}

/// Rust-only: only what the patch names is written, whatever landed is announced, and turning daily
/// check-ins off cancels the Bot's wake-ups.
#[test]
fn a_write_names_only_what_changed_and_announces_what_landed() {
    let (ports, st) = make_stores(BotSettingsAccessMode::Custom);
    let write = |patch: BotSettingsPatch| ports.write(BOT, &patch, &ports.read(BOT).unwrap().1);
    write(BotSettingsPatch { name: Some("Planner".into()), ..Default::default() }).unwrap();
    {
        let st = st.lock().unwrap();
        assert_eq!((st.updates[0].interruptions.clone(), st.updates[0].self_wake_ups), (None, None));
        assert_eq!(st.events, ["changed bot:one"]);
    }
    write(BotSettingsPatch { daily_check_ins: Some(false), ..Default::default() }).unwrap();
    assert_eq!(st.lock().unwrap().events[1..], ["cancel bot:one", "changed bot:one"]);

    // The rest of a Custom selection is kept, and a Full one keeps the web choice.
    write(BotSettingsPatch { model: Some(Some(fast())), ..Default::default() }).unwrap();
    assert_eq!(
        st.lock().unwrap().accesses[0],
        BotAccessUpdate::Custom { catalog_revision: "catalog-1".into(), custom: custom(&fast()), vision_model: None }
    );
    let (full, full_st) = make_stores(BotSettingsAccessMode::Full);
    let revision = full.read(BOT).unwrap().1;
    full.write(BOT, &BotSettingsPatch { model: Some(Some(fast())), ..Default::default() }, &revision).unwrap();
    assert!(matches!(
        full_st.lock().unwrap().accesses[0],
        BotAccessUpdate::Full { web_search_enabled: Some(true), .. }
    ));

    // A refused model half that was rolled back announces nothing; one that stayed half-written does.
    let before = full_st.lock().unwrap().events.len();
    full_st.lock().unwrap().during_access_write = Some(Box::new(|s| s.access_revision += 1));
    let patch = BotSettingsPatch { name: Some("Cook".into()), model: Some(Some(slow())), ..Default::default() };
    full.write(BOT, &patch, &full.read(BOT).unwrap().1).unwrap_err();
    assert_eq!(full_st.lock().unwrap().events.len(), before);
    assert!(full.write(BOT, &BotSettingsPatch { model: Some(None), ..Default::default() }, "x").is_err());
}

/// Rust-only: only connected providers' available models are offered, labelled with their provider.
#[test]
fn only_connected_models_are_offered() {
    let (ports, _) = make_stores(BotSettingsAccessMode::Full);
    assert_eq!(
        ports.models(BOT).unwrap(),
        [BotSettingsModelOption {
            provider_id: "provider:a".into(),
            model_id: "model:fast".into(),
            label: "Fast (A)".into()
        }]
    );
}
