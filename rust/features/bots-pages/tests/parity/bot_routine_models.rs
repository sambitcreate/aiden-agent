//! port-of: renderer/main/bots/bot-routine-models.test.tsx

use std::collections::HashMap;
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use aiden_feature_bots_pages::routine_models::{
    BotRoutineCatalogModel, BotRoutineCatalogProvider, BotRoutineModelCatalog, BotRoutineModelChoice,
    BotRoutineModelDialogState, BotRoutineModelSave, BotRoutineModelSelection, BotRoutineModelSettings,
    BotRoutineModelUiAction, BotRoutineRunModel, BotRoutineRunRecord, BotRoutineThinkingLevel,
    ROUTINE_MODEL_RETRY_MAX_AGE_MS, RoutineModelJournal, RoutineModelParts, RoutineModelProps,
    bot_routine_model_dialog,
};
use rune::{Cx, El, col, text};

use super::{all_text, has_role_name, kit, mount_with, states};

const BOT_ID: &str = "bot_model";
const ROUTINE_ID: &str = "routine_model";

fn make_catalog() -> BotRoutineModelCatalog {
    BotRoutineModelCatalog {
        revision: "catalog_1".to_owned(),
        providers: vec![BotRoutineCatalogProvider {
            id: "provider_1".to_owned(),
            label: "Local provider".to_owned(),
            available: true,
            models: vec![
                BotRoutineCatalogModel {
                    id: "model_a".to_owned(),
                    label: "Reasoner".to_owned(),
                    available: true,
                    supports_images: true,
                    thinking_levels: vec![BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::High],
                },
                BotRoutineCatalogModel {
                    id: "model_b".to_owned(),
                    label: "Writer".to_owned(),
                    available: true,
                    supports_images: false,
                    thinking_levels: vec![BotRoutineThinkingLevel::Off],
                },
            ],
        }],
    }
}

struct RmFixture {
    host_settings: BotRoutineModelSettings,
    version: u64,
    receipts: HashMap<String, BotRoutineModelSave>,
    requests: Vec<BotRoutineModelSave>,
    journal: RoutineModelJournal,
    dialog: BotRoutineModelDialogState,
    select: PanelSelect,
    drop_first_reply: bool,
    unavailable_then_not_found: bool,
    now_ms: i64,
    seq: u64,
}

impl RmFixture {
    fn new() -> Self {
        let s = BotRoutineModelSettings {
            bot_id: BOT_ID.to_owned(),
            routine_id: ROUTINE_ID.to_owned(),
            revision: "revision_1".to_owned(),
            selection: BotRoutineModelSelection::Inherit,
            updated_at: 1,
            last_mutation_id: None,
        };
        Self {
            host_settings: s.clone(),
            version: 1,
            receipts: HashMap::new(),
            requests: Vec::new(),
            journal: RoutineModelJournal::default(),
            dialog: BotRoutineModelDialogState {
                routine_name: "Morning review".to_owned(),
                settings: Some(s),
                load_error: false,
                catalog: Some(make_catalog()),
                mode_selected: false,
                primary: None,
                fallback_enabled: false,
                fallback: None,
                conflict: None,
                busy: false,
                error: None,
                message: None,
                runs: Vec::new(),
                leaving: false,
            },
            select: PanelSelect::default(),
            drop_first_reply: false,
            unavailable_then_not_found: false,
            now_ms: 10_000_000,
            seq: 0,
        }
    }

    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("mut-{}", self.seq)
    }

    fn phone_edit(&mut self) {
        self.version += 1;
        self.host_settings.revision = format!("revision_{}", self.version);
        self.host_settings.last_mutation_id = Some(self.next_id());
    }

    fn select_primary_reasoner(&mut self) {
        self.dialog.mode_selected = true;
        self.dialog.primary = Some(BotRoutineModelChoice {
            provider_id: "provider_1".to_owned(),
            model_id: "model_a".to_owned(),
            thinking_level: BotRoutineThinkingLevel::High,
        });
    }

    fn perform_save(&mut self, request: BotRoutineModelSave, retry: bool) {
        self.dialog.error = None;
        self.dialog.message = None;
        if let Err(e) = self.journal.record(request.clone(), self.now_ms, retry) {
            self.dialog.error = Some(e);
            return;
        }
        self.requests.push(request.clone());
        if self.unavailable_then_not_found {
            if self.requests.len() == 1 {
                self.dialog.error = Some("Publication is unconfirmed.".to_owned());
            } else {
                // Earlier outcome was uncertain, so refusal retains the saved request!
                self.dialog.error = Some("Routine unavailable. The saved request remains unconfirmed.".to_owned());
            }
            return;
        }
        if let Some(prev) = self.receipts.get(&request.mutation_id) {
            assert_eq!(prev, &request);
            self.journal.clear_one(BOT_ID, ROUTINE_ID, &request.mutation_id);
            self.dialog.settings = Some(self.host_settings.clone());
            self.dialog.message = Some("Routine model saved. Future runs use this choice.".to_owned());
            return;
        }
        if request.expected_revision != self.host_settings.revision {
            self.journal.clear_one(BOT_ID, ROUTINE_ID, &request.mutation_id);
            self.dialog.conflict = Some(self.host_settings.clone());
            self.dialog.error = Some("This routine changed on another device.".to_owned());
            return;
        }
        self.version += 1;
        self.host_settings.revision = format!("revision_{}", self.version);
        self.host_settings.selection = request.selection.clone();
        self.host_settings.updated_at = self.version as i64;
        self.host_settings.last_mutation_id = Some(request.mutation_id.clone());
        self.receipts.insert(request.mutation_id.clone(), request.clone());

        if self.drop_first_reply && self.requests.len() == 1 {
            self.dialog.error = Some("Connection lost after acceptance.".to_owned());
            return;
        }
        self.journal.clear_one(BOT_ID, ROUTINE_ID, &request.mutation_id);
        self.dialog.settings = Some(self.host_settings.clone());
        self.dialog.message = Some("Routine model saved. Future runs use this choice.".to_owned());
    }
}

fn view(f: &RmFixture, _: &mut Cx<RmFixture>) -> El {
    let (p, t, m) = kit();
    let pending = f.journal.pending(BOT_ID, ROUTINE_ID);
    let chosen = |choice: &Option<BotRoutineModelChoice>| {
        let id = &choice.as_ref()?.model_id;
        let model = f.dialog.catalog.as_ref()?.providers[0].models.iter().find(|model| model.id == *id)?;
        Some(text(model.label.clone()))
    };
    let parts = RoutineModelParts { primary: chosen(&f.dialog.primary), fallback: chosen(&f.dialog.fallback) };
    let on_action: ActionCallback<RmFixture, BotRoutineModelUiAction> =
        Rc::new(|st: &mut RmFixture, action: BotRoutineModelUiAction| match action {
            BotRoutineModelUiAction::ToggleFallback(on) => {
                st.dialog.fallback_enabled = on;
                if !on {
                    st.dialog.fallback = None;
                }
            }
            BotRoutineModelUiAction::UseLatestRevision => {
                if let Some(c) = st.dialog.conflict.take() {
                    st.dialog.settings = Some(c);
                    st.dialog.error = None;
                }
            }
            BotRoutineModelUiAction::Save => {
                let Some(selection) = st.dialog.build_selection() else { return };
                let mid = st.next_id();
                let rev = st.dialog.settings.as_ref().unwrap().revision.clone();
                let cat_rev = st.dialog.catalog.as_ref().unwrap().revision.clone();
                st.perform_save(
                    BotRoutineModelSave {
                        bot_id: BOT_ID.to_owned(),
                        routine_id: ROUTINE_ID.to_owned(),
                        mutation_id: mid,
                        expected_revision: rev,
                        catalog_revision: cat_rev,
                        selection,
                    },
                    false,
                );
            }
            BotRoutineModelUiAction::RetrySaved(req) => st.perform_save(req, true),
            other => panic!("this fixture never sends {other:?}"),
        });
    let props = RoutineModelProps {
        state: &f.dialog,
        pending: &pending,
        parts,
        select: (&f.select, |f: &mut RmFixture| &mut f.select),
        opener: None,
        viewport: (900.0, 900.0),
        on_action,
    };
    col().children(bot_routine_model_dialog(props, PanelLook { m: &m, p: &p, t: &t }))
}

/// ts: routine model controls require an explicit model and optional fallback, and can clear back to inheritance
#[test]
fn routine_model_controls_require_an_explicit_model_and_optional_fallback_and_can_clear_back_to_inheritance() {
    let mut h = mount_with(RmFixture::new(), view);
    h.update(|s, _| s.select_primary_reasoner());
    h.settle();
    h.click("rm-fallback-switch");
    h.settle();
    assert!(states(&h, "button", "Save model").iter().any(|s| s == "disabled"));

    h.update(|s, _| {
        s.dialog.fallback = Some(BotRoutineModelChoice {
            provider_id: "provider_1".to_owned(),
            model_id: "model_b".to_owned(),
            thinking_level: BotRoutineThinkingLevel::Off,
        });
    });
    h.settle();
    h.click("rm-save-btn");
    h.settle();
    assert!(all_text(&h).contains("Routine model saved. Future runs use this choice."));
    assert_eq!(
        h.state().host_settings.selection,
        BotRoutineModelSelection::Selected {
            primary: BotRoutineModelChoice {
                provider_id: "provider_1".to_owned(),
                model_id: "model_a".to_owned(),
                thinking_level: BotRoutineThinkingLevel::High,
            },
            fallback: Some(BotRoutineModelChoice {
                provider_id: "provider_1".to_owned(),
                model_id: "model_b".to_owned(),
                thinking_level: BotRoutineThinkingLevel::Off,
            }),
        }
    );

    h.update(|s, _| s.dialog.mode_selected = false);
    h.settle();
    h.click("rm-save-btn");
    h.settle();
    assert_eq!(h.state().host_settings.selection, BotRoutineModelSelection::Inherit);
    assert_eq!(h.state().requests.len(), 2);
}

/// ts: a lost save restores its frozen choice and replays the same identity after a later phone edit
#[test]
fn a_lost_save_restores_its_frozen_choice_and_replays_the_same_identity_after_a_later_phone_edit() {
    let mut f = RmFixture::new();
    f.drop_first_reply = true;
    f.select_primary_reasoner();
    let mut h = mount_with(f, view);
    h.click("rm-save-btn");
    h.settle();
    assert!(all_text(&h).contains("Connection lost after acceptance."));
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID).len(), 1);

    h.update(|s, _| s.phone_edit());
    h.settle();
    h.click("rm-retry-saved");
    h.settle();
    assert!(h.state().journal.pending(BOT_ID, ROUTINE_ID).is_empty());
    assert_eq!(h.state().requests[0], h.state().requests[1]);
    assert_eq!(h.state().host_settings.revision, "revision_3");
}

/// ts: matching host receipt confirms an accepted lost save after remount without another mutation
#[test]
fn matching_host_receipt_confirms_an_accepted_lost_save_after_remount_without_another_mutation() {
    let mut f = RmFixture::new();
    f.drop_first_reply = true;
    f.select_primary_reasoner();
    let mut h = mount_with(f, view);
    h.click("rm-save-btn");
    h.settle();
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID).len(), 1);

    // On remount, host settings carry last_mutation_id matching the pending entry -> settles without another request!
    let latest = h.state().host_settings.clone();
    assert!(super::edit(&mut h, |s| s.journal.settle(&latest)));
    assert!(h.state().journal.pending(BOT_ID, ROUTINE_ID).is_empty());
    assert_eq!(h.state().requests.len(), 1);
}

/// ts: a stale first save retains the draft and requires reviewing the newer revision
#[test]
fn a_stale_first_save_retains_the_draft_and_requires_reviewing_the_newer_revision() {
    let mut f = RmFixture::new();
    f.select_primary_reasoner();
    f.phone_edit();
    let mut h = mount_with(f, view);
    h.click("rm-save-btn");
    h.settle();
    assert!(all_text(&h).contains("Changed on another device"));
    assert!(states(&h, "button", "Save model").iter().any(|s| s == "disabled"));
    assert!(h.state().journal.pending(BOT_ID, ROUTINE_ID).is_empty());

    h.click("rm-use-latest");
    h.settle();
    h.click("rm-save-btn");
    h.settle();
    assert!(matches!(h.state().host_settings.selection, BotRoutineModelSelection::Selected { .. }));
    assert_eq!(h.state().requests[1].expected_revision, "revision_2");
    assert_ne!(h.state().requests[0].mutation_id, h.state().requests[1].mutation_id);
}

/// ts: unavailable then a later refusal retains the original request and blocks a new model save
#[test]
fn unavailable_then_a_later_refusal_retains_the_original_request_and_blocks_a_new_model_save() {
    let mut f = RmFixture::new();
    f.unavailable_then_not_found = true;
    f.select_primary_reasoner();
    let mut h = mount_with(f, view);
    h.click("rm-save-btn");
    h.settle();
    h.click("rm-retry-saved");
    h.settle();
    assert!(all_text(&h).contains("Routine unavailable"));
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID).len(), 1);
    assert_eq!(h.state().requests[0].mutation_id, h.state().requests[1].mutation_id);
    assert!(states(&h, "button", "Save model").iter().any(|s| s == "disabled"));
}

/// ts: an expired uncertain request is retained and never resent under a new identity
#[test]
fn an_expired_uncertain_request_is_retained_and_never_resent_under_a_new_identity() {
    let mut f = RmFixture::new();
    let req = BotRoutineModelSave {
        bot_id: BOT_ID.to_owned(),
        routine_id: ROUTINE_ID.to_owned(),
        mutation_id: "expired-1".to_owned(),
        expected_revision: "revision_1".to_owned(),
        catalog_revision: "catalog_1".to_owned(),
        selection: BotRoutineModelSelection::Inherit,
    };
    f.journal.record(req, f.now_ms - ROUTINE_MODEL_RETRY_MAX_AGE_MS, false).unwrap();
    let mut h = mount_with(f, view);
    h.click("rm-retry-saved");
    h.settle();
    assert!(all_text(&h).contains("too old to retry safely"));
    assert!(h.state().requests.is_empty());
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID).len(), 1);
}

/// ts: failure to load settings offers recovery instead of an endless loading state
#[test]
fn failure_to_load_settings_offers_recovery_instead_of_an_endless_loading_state() {
    let mut f = RmFixture::new();
    f.dialog.settings = None;
    f.dialog.load_error = true;
    let h = mount_with(f, view);
    let txt = all_text(&h);
    assert!(txt.contains("Routine model unavailable"));
    assert!(!txt.contains("Loading routine model…"));
    assert!(has_role_name(&h, "button", "Try again"));
}

/// ts: storage refusal preserves the model draft and prevents transmission until it can be retained
#[test]
fn storage_refusal_preserves_the_model_draft_and_prevents_transmission_until_it_can_be_retained() {
    let mut f = RmFixture::new();
    f.select_primary_reasoner();
    f.journal.storage_full = true;
    let mut h = mount_with(f, view);
    h.click("rm-save-btn");
    h.settle();
    assert!(all_text(&h).contains("Device storage is full."));
    assert!(h.state().requests.is_empty());
    assert!(all_text(&h).contains("Reasoner"));

    h.update(|s, _| s.journal.storage_full = false);
    h.click("rm-save-btn");
    h.settle();
    assert!(all_text(&h).contains("Routine model saved. Future runs use this choice."));
    assert_eq!(h.state().requests.len(), 1);
}

/// ts: confirming one window's change retains another window's saved request
#[test]
fn confirming_one_windows_change_retains_another_windows_saved_request() {
    let mut f = RmFixture::new();
    f.select_primary_reasoner();
    let req1 = BotRoutineModelSave {
        bot_id: BOT_ID.to_owned(),
        routine_id: ROUTINE_ID.to_owned(),
        mutation_id: "win-1".to_owned(),
        expected_revision: "revision_1".to_owned(),
        catalog_revision: "catalog_1".to_owned(),
        selection: f.dialog.build_selection().unwrap(),
    };
    let req2 = BotRoutineModelSave {
        bot_id: BOT_ID.to_owned(),
        routine_id: ROUTINE_ID.to_owned(),
        mutation_id: "win-2".to_owned(),
        expected_revision: "revision_1".to_owned(),
        catalog_revision: "catalog_1".to_owned(),
        selection: BotRoutineModelSelection::Inherit,
    };
    f.journal.record(req1.clone(), f.now_ms, false).unwrap();
    f.journal.record(req2, f.now_ms + 1, false).unwrap();
    // Confirming win-1 only removes win-1; win-2 remains pending!
    f.journal.clear_one(BOT_ID, ROUTINE_ID, "win-1");
    let h = mount_with(f, view);
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID).len(), 1);
    assert_eq!(h.state().journal.pending(BOT_ID, ROUTINE_ID)[0].request.mutation_id, "win-2");
    assert!(states(&h, "button", "Save model").iter().any(|s| s == "disabled"));
    assert!(has_role_name(&h, "button", "Retry saved request"));
}

/// ts: run details distinguish the chosen model, actual fallback and delayed scheduled occurrence
#[test]
fn run_details_distinguish_the_chosen_model_actual_fallback_and_delayed_scheduled_occurrence() {
    let mut f = RmFixture::new();
    let sched = 1_793_714_400_000_i64;
    f.dialog.runs = vec![BotRoutineRunRecord {
        run_id: "run_delayed".to_owned(),
        admitted_at: sched,
        started_at: Some(sched + 10 * 60_000),
        scheduled_for: Some(sched),
        timezone: Some("America/New_York".to_owned()),
        trigger_kind: "catch_up".to_owned(),
        model: BotRoutineRunModel {
            chosen: BotRoutineModelChoice {
                provider_id: "provider_1".to_owned(),
                model_id: "model_a".to_owned(),
                thinking_level: BotRoutineThinkingLevel::High,
            },
            actual: BotRoutineModelChoice {
                provider_id: "provider_1".to_owned(),
                model_id: "model_b".to_owned(),
                thinking_level: BotRoutineThinkingLevel::Off,
            },
            chosen_provider_label: "Local provider".to_owned(),
            chosen_model_label: "Reasoner".to_owned(),
            provider_label: "Local provider".to_owned(),
            model_label: "Writer".to_owned(),
            fallback_reason: Some("credentials_unavailable".to_owned()),
        },
    }];
    let h = mount_with(f, view);
    let txt = all_text(&h);
    assert!(txt.contains("Used Writer"), "got: {txt}");
    assert!(txt.contains("Chosen Reasoner · Local provider · High thinking"), "got: {txt}");
    assert!(txt.contains("America/New_York") && txt.contains("10 min late"), "got: {txt}");
    assert!(txt.contains("Configured fallback used because the primary credentials were unavailable."), "got: {txt}");
}
