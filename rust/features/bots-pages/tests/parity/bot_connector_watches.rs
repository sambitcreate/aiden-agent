//! port-of: renderer/main/bots/bot-connector-watches.test.tsx

use std::collections::HashSet;
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::connector_watches::{
    BotConnectorWatchCondition, BotConnectorWatchCreateInput, BotConnectorWatchIdentityInput,
    BotConnectorWatchTemplate, BotConnectorWatchView, BotConnectorWatchesState, ConnectorSourceChoice,
    ConnectorWatchAction, ConnectorWatchDraft, ConnectorWatchEdits, ConnectorWatchJournal, ConnectorWatchesHandlers,
    ConnectorWatchesProps, PendingConnectorWatchOp, bot_connector_watch_remove_dialog, bot_connector_watches_view,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use rune::{Cx, El, col};

use super::{all_text, has_role_name, kit, mount_with, states};

const BOT_ID: &str = "bot-a";

fn default_templates(calendar_available: bool) -> Vec<BotConnectorWatchTemplate> {
    vec![
        BotConnectorWatchTemplate {
            id: "mail_messages".to_owned(),
            kind: "email".to_owned(),
            label: "New emails".to_owned(),
            available: true,
            unavailable_reason: None,
        },
        BotConnectorWatchTemplate {
            id: "calendar_upcoming".to_owned(),
            kind: "calendar".to_owned(),
            label: "Upcoming calendar events".to_owned(),
            available: calendar_available,
            unavailable_reason: if calendar_available {
                None
            } else {
                Some("Calendar watches are not available yet.".to_owned())
            },
        },
    ]
}

struct CwFixture {
    state: BotConnectorWatchesState,
    edits: ConnectorWatchEdits,
    select: PanelSelect,
    journal: ConnectorWatchJournal,
    discoveries: usize,
    checks: usize,
    tested_watches: Vec<String>,
    model_opened: Vec<String>,
    refreshes: usize,
    runs: usize,
    create_ids: Vec<String>,
    run_ids: Vec<String>,
    run_receipts: HashSet<String>,
    drop_first_create: bool,
    run_lost_then_denied_then_ok: bool,
    seq: u64,
}

impl CwFixture {
    fn new(calendar_available: bool) -> Self {
        Self {
            state: BotConnectorWatchesState {
                supported: true,
                unavailable_reason: None,
                templates: default_templates(calendar_available),
                watches: Vec::new(),
                discovered: Vec::new(),
                draft: None,
                preview: Vec::new(),
                preview_meta: None,
                confirm_remove_id: None,
                error: None,
                notice: None,
                now_ms: None,
            },
            edits: ConnectorWatchEdits::default(),
            select: PanelSelect::default(),
            journal: ConnectorWatchJournal::default(),
            discoveries: 0,
            checks: 0,
            tested_watches: Vec::new(),
            model_opened: Vec::new(),
            refreshes: 0,
            runs: 0,
            create_ids: Vec::new(),
            run_ids: Vec::new(),
            run_receipts: HashSet::new(),
            drop_first_create: false,
            run_lost_then_denied_then_ok: false,
            seq: 0,
        }
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}", self.seq)
    }

    fn execute_create(&mut self, input: BotConnectorWatchCreateInput) {
        self.journal.save(BOT_ID, &PendingConnectorWatchOp::Create(input.clone()));
        self.create_ids.push(input.mutation_id.clone());
        if !self.state.watches.iter().any(|w| w.id == input.mutation_id) {
            let tpl = if matches!(input.condition, BotConnectorWatchCondition::Calendar { .. }) {
                "calendar_upcoming"
            } else {
                "mail_messages"
            };
            self.state.watches.push(BotConnectorWatchView {
                id: input.mutation_id.clone(),
                bot_id: input.bot_id.clone(),
                name: input.name.clone(),
                prompt: input.prompt.clone(),
                condition: input.condition.clone(),
                every_minutes: input.every_minutes,
                revision: "r1".to_owned(),
                template_id: tpl.to_owned(),
                enabled: true,
                state: "waiting".to_owned(),
                source: Default::default(),
                last_check_at: None,
                last_error: None,
            });
        }
        if self.drop_first_create && self.create_ids.len() == 1 {
            self.state.error = Some("Response lost.".to_owned());
            return;
        }
        self.journal.clear(BOT_ID);
        self.state.error = None;
        self.state.draft = None;
    }

    fn execute_run_now(&mut self, input: BotConnectorWatchIdentityInput) {
        self.journal.save(BOT_ID, &PendingConnectorWatchOp::RunNow(input.clone()));
        self.run_ids.push(input.mutation_id.clone());
        let first_commit = self.run_receipts.insert(input.mutation_id.clone());
        if first_commit {
            self.runs += 1;
        }
        if self.run_lost_then_denied_then_ok {
            if self.run_ids.len() == 1 {
                self.state.error = Some("Response lost.".to_owned());
                return;
            }
            if self.run_ids.len() == 2 {
                self.state.error =
                    Some("Schedules access removed. The earlier outcome is still unconfirmed.".to_owned());
                return;
            }
        }
        self.journal.clear(BOT_ID);
        self.state.error = None;
        self.state.notice = Some("Run request confirmed.".to_owned());
    }
}

fn view(f: &CwFixture, _: &mut Cx<CwFixture>) -> El {
    let (p, t, m) = kit();
    let look = PanelLook { m: &m, p: &p, t: &t };
    let pending = f.journal.load(BOT_ID);
    let on_action: ActionCallback<CwFixture, ConnectorWatchAction> =
        Rc::new(|st: &mut CwFixture, action: ConnectorWatchAction| match action {
            ConnectorWatchAction::OpenAdd => st.state.draft = Some(ConnectorWatchDraft::default()),
            ConnectorWatchAction::OpenEdit(id) => {
                if let Some(w) = st.state.watches.iter().find(|w| w.id == id) {
                    st.state.draft = Some(ConnectorWatchDraft::from_existing(w));
                }
            }
            ConnectorWatchAction::DiscoverSources => {
                st.discoveries += 1;
                st.state.discovered = vec![
                    ConnectorSourceChoice {
                        id: "opaque-inbox".to_owned(),
                        template_id: "mail_messages".to_owned(),
                        provider_label: "Mail".to_owned(),
                        account_label: "Work".to_owned(),
                        resource_label: "Inbox".to_owned(),
                        available: true,
                    },
                    ConnectorSourceChoice {
                        id: "opaque-team-calendar".to_owned(),
                        template_id: "calendar_upcoming".to_owned(),
                        provider_label: "Google Calendar".to_owned(),
                        account_label: "Work".to_owned(),
                        resource_label: "Team events".to_owned(),
                        available: true,
                    },
                ];
            }
            ConnectorWatchAction::TestCheck => {
                st.checks += 1;
                let is_cal = st.state.draft.as_ref().is_some_and(|d| d.template_id == "calendar_upcoming");
                st.state.preview = if is_cal {
                    vec!["Team planning · 10:00".to_owned()]
                } else {
                    vec!["Meeting notes".to_owned(), "New receipt".to_owned()]
                };
            }
            ConnectorWatchAction::TestWatch(id) => {
                st.checks += 1;
                st.tested_watches.push(id);
                st.state.preview = vec!["1 matching items · 0 changes · unchanged".to_owned()];
            }
            ConnectorWatchAction::OpenModel(id) => {
                st.model_opened.push(id);
            }
            ConnectorWatchAction::LoadSavedVersion => {
                if let Some(conflict) = st.state.draft.as_mut().and_then(|d| d.conflict_watch.take()) {
                    st.state.draft = Some(ConnectorWatchDraft::from_existing(&conflict));
                    st.state.error = None;
                    st.state.preview.clear();
                }
            }
            ConnectorWatchAction::Refresh => {
                st.refreshes += 1;
                st.state.error = None;
            }
            ConnectorWatchAction::Submit => {
                let Some(d) = st.state.draft.clone() else { return };
                if let Some(ref id) = d.editing_id {
                    let cond = d.build_condition();
                    if let Some(w) = st.state.watches.iter_mut().find(|w| w.id == *id) {
                        if d.expected_revision.as_deref() != Some(w.revision.as_str()) {
                            let latest = w.clone();
                            if let Some(cur) = st.state.draft.as_mut() {
                                cur.conflict_watch = Some(latest);
                            }
                            return;
                        }
                        w.name = d.name;
                        w.prompt = d.prompt;
                        w.condition = cond;
                        w.every_minutes = d.every_minutes;
                        w.revision = "r3".to_owned();
                    }
                    st.state.draft = None;
                } else {
                    let mid = st.next_id("cw");
                    let cond = d.build_condition();
                    st.execute_create(BotConnectorWatchCreateInput {
                        bot_id: BOT_ID.to_owned(),
                        mutation_id: mid,
                        name: d.name,
                        prompt: d.prompt,
                        source_choice_id: d.source_choice_id.unwrap_or_default(),
                        condition: cond,
                        every_minutes: d.every_minutes,
                    });
                }
            }
            ConnectorWatchAction::KeepEditsAgainstNewer => {
                if let Some(d) = st.state.draft.as_mut()
                    && let Some(c) = d.conflict_watch.take()
                {
                    d.expected_revision = Some(c.revision);
                }
            }
            ConnectorWatchAction::ToggleEnabled { id, enabled } => {
                if let Some(w) = st.state.watches.iter_mut().find(|w| w.id == id) {
                    w.enabled = enabled;
                    w.revision = "r2".to_owned();
                }
            }
            ConnectorWatchAction::RunNow(id) => {
                let rev = st.state.watches.iter().find(|w| w.id == id).map(|w| w.revision.clone()).unwrap_or_default();
                let mid = st.next_id("run");
                st.execute_run_now(BotConnectorWatchIdentityInput {
                    bot_id: BOT_ID.to_owned(),
                    id,
                    mutation_id: mid,
                    expected_revision: rev,
                });
            }
            ConnectorWatchAction::RequestRemove(id) => st.state.confirm_remove_id = Some(id),
            ConnectorWatchAction::CancelRemove => st.state.confirm_remove_id = None,
            ConnectorWatchAction::ConfirmRemove => {
                if let Some(id) = st.state.confirm_remove_id.take() {
                    st.state.watches.retain(|w| w.id != id);
                }
            }
            ConnectorWatchAction::RetryPending => {
                if let Some(op) = st.journal.load(BOT_ID) {
                    match op {
                        PendingConnectorWatchOp::Create(input) => st.execute_create(input),
                        PendingConnectorWatchOp::RunNow(input) => st.execute_run_now(input),
                        other => panic!("this fixture never saves {other:?}"),
                    }
                }
            }
        });
    let props = ConnectorWatchesProps {
        bot_name: "Scout",
        state: &f.state,
        pending: pending.as_ref(),
        busy: false,
        loading: false,
        platform: Some("darwin"),
        edits: (&f.edits, |f: &mut CwFixture| &mut f.edits),
        select: (&f.select, |f: &mut CwFixture| &mut f.select),
    };
    let handlers = ConnectorWatchesHandlers { on_action: on_action.clone(), on_edit: Rc::new(|_, _| {}) };
    col().child(bot_connector_watches_view(&props, &handlers, look)).children(bot_connector_watch_remove_dialog(
        &f.state,
        false,
        &on_action,
        (900.0, 900.0),
        look,
    ))
}

/// ts: profile reads stay offline until explicit discovery; preview does not save or start the Bot
#[test]
fn profile_reads_stay_offline_until_explicit_discovery_preview_does_not_save_or_start_the_bot() {
    let mut h = mount_with(CwFixture::new(false), view);
    assert!(all_text(&h).contains("No connected-app watches"));
    assert_eq!(h.state().discoveries, 0);

    h.click("cw-open-add");
    h.settle();
    h.click("cw-discover");
    h.settle();
    assert_eq!(h.state().discoveries, 1);
    let txt = all_text(&h);
    assert!(txt.contains("Calendar watches are not available yet"));
    assert!(txt.contains("The first successful Mail check records a baseline without waking the Bot"));
    assert!(!txt.contains("The first Calendar check can report events"));

    h.update(|s, _| {
        let d = s.state.draft.as_mut().unwrap();
        d.name = "Work receipts".to_owned();
        d.prompt = "File the new receipts.".to_owned();
        d.source_choice_id = Some("opaque-inbox".to_owned());
    });
    h.click("cw-test");
    h.settle();
    assert!(all_text(&h).contains("Meeting notes"));
    assert_eq!(h.state().checks, 1);
    assert!(h.state().state.watches.is_empty());
    assert_eq!(h.state().runs, 0);

    h.update(|s, _| s.state.draft.as_mut().unwrap().sender = "billing@example.com".to_owned());
    h.settle();
    h.click("cw-submit");
    h.settle();
    assert_eq!(h.state().state.watches.len(), 1);
    assert_eq!(
        h.state().state.watches[0].condition,
        BotConnectorWatchCondition::Email {
            unread_only: false,
            sender: Some("billing@example.com".to_owned()),
            subject: None
        }
    );
}

/// ts: an eligible Calendar source supports preview, durable replay and saved-watch management
#[test]
fn an_eligible_calendar_source_supports_preview_durable_replay_and_saved_watch_management() {
    let mut f = CwFixture::new(true);
    f.drop_first_create = true;
    let mut h = mount_with(f, view);
    assert_eq!(h.state().discoveries, 0);

    h.click("cw-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.state.draft.as_mut().unwrap();
        d.template_id = "calendar_upcoming".to_owned();
        d.name = "Team agenda".to_owned();
        d.prompt = "Prepare the agenda for upcoming team events.".to_owned();
        d.look_ahead_minutes = 120;
        d.timezone = "America/New_York".to_owned();
        d.every_minutes = 15;
    });
    h.settle();
    assert!(all_text(&h).contains("The first Calendar check can report events already in the upcoming window"));
    assert!(states(&h, "button", "Add watch").iter().any(|s| s == "disabled"));

    h.click("cw-discover");
    h.update(|s, _| s.state.draft.as_mut().unwrap().source_choice_id = Some("opaque-team-calendar".to_owned()));
    h.settle();
    h.click("cw-test");
    h.settle();
    assert!(all_text(&h).contains("Team planning · 10:00"));

    h.click("cw-submit");
    h.settle();
    assert!(all_text(&h).contains("Response lost."));
    assert_eq!(h.state().state.watches.len(), 1);
    assert!(states(&h, "button", "Add watch").iter().any(|s| s == "disabled"));

    // Remount from journal preserves lookAhead & timezone without rediscovering sources.
    let pending = h.state().journal.load(BOT_ID).unwrap();
    if let PendingConnectorWatchOp::Create(ref c) = pending {
        let restored = ConnectorWatchDraft::from_pending_create(c);
        assert_eq!(restored.look_ahead_minutes, 120);
        assert_eq!(restored.timezone, "America/New_York");
    }
    h.click("cw-retry-pending");
    h.settle();
    assert_eq!(h.state().create_ids.len(), 2);
    assert_eq!(h.state().create_ids[0], h.state().create_ids[1]);
    assert_eq!(h.state().discoveries, 1);

    // Edit, toggle, run now, and remove.
    let watch_id = h.state().state.watches[0].id.clone();
    h.click(&format!("cw-edit-{watch_id}"));
    h.settle();
    h.update(|s, _| {
        let d = s.state.draft.as_mut().unwrap();
        d.look_ahead_minutes = 180;
        d.timezone = "Europe/London".to_owned();
    });
    h.click("cw-submit");
    h.settle();
    assert_eq!(
        h.state().state.watches[0].condition,
        BotConnectorWatchCondition::Calendar { look_ahead_minutes: 180, timezone: "Europe/London".to_owned() }
    );
    h.click(&format!("cw-switch-{watch_id}"));
    h.settle();
    assert!(!h.state().state.watches[0].enabled);
    h.click(&format!("cw-run-{watch_id}"));
    h.settle();
    assert_eq!(h.state().runs, 1);
    h.click(&format!("cw-remove-{watch_id}"));
    h.settle();
    h.click("cw-rm-confirm");
    h.settle();
    assert!(h.state().state.watches.is_empty());
    assert!(h.state().journal.is_empty());
}

/// ts: a lost create response freezes the request across remount and replay leaves one watch
#[test]
fn a_lost_create_response_freezes_the_request_across_remount_and_replay_leaves_one_watch() {
    let mut f = CwFixture::new(false);
    f.drop_first_create = true;
    let mut h = mount_with(f, view);
    h.click("cw-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.state.draft.as_mut().unwrap();
        d.name = "Work receipts".to_owned();
        d.prompt = "File the new receipts.".to_owned();
        d.source_choice_id = Some("opaque-inbox".to_owned());
    });
    h.settle();
    h.click("cw-submit");
    h.settle();
    assert_eq!(h.state().state.watches.len(), 1);
    assert!(states(&h, "textbox", "Watch name").iter().any(|s| s == "disabled"));

    h.click("cw-retry-pending");
    h.settle();
    assert_eq!(h.state().create_ids.len(), 2);
    assert_eq!(h.state().create_ids[0], h.state().create_ids[1]);
    assert_eq!(h.state().state.watches.len(), 1);
    assert!(h.state().journal.is_empty());
}

/// ts: a revision conflict preserves edits and requires review before replacing the newer version
#[test]
fn a_revision_conflict_preserves_edits_and_requires_review_before_replacing_the_newer_version() {
    let mut f = CwFixture::new(false);
    f.state.watches.push(BotConnectorWatchView {
        id: "w-1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        name: "Receipts".to_owned(),
        prompt: "File receipts".to_owned(),
        condition: BotConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
        every_minutes: 30,
        revision: "r1".to_owned(),
        template_id: "mail_messages".to_owned(),
        enabled: true,
        state: "waiting".to_owned(),
        source: Default::default(),
        last_check_at: None,
        last_error: None,
    });
    let mut h = mount_with(f, view);
    h.click("cw-edit-w-1");
    h.settle();
    h.update(|s, _| s.state.draft.as_mut().unwrap().prompt = "Only file paid receipts".to_owned());
    h.update(|s, _| s.state.watches[0].revision = "r2".to_owned());
    h.update(|s, _| s.state.watches[0].prompt = "Newer setting from phone".to_owned());
    h.click("cw-submit");
    h.settle();
    assert!(all_text(&h).contains("Watch changed elsewhere"));
    assert_eq!(h.state().state.draft.as_ref().unwrap().prompt, "Only file paid receipts");
    assert!(states(&h, "button", "Save watch").iter().any(|s| s == "disabled"));

    h.click("cw-keep-edits");
    h.settle();
    h.click("cw-submit");
    h.settle();
    assert_eq!(h.state().state.watches[0].prompt, "Only file paid receipts");
}

/// ts: pause, run and confirmed deletion act on the current watch and refresh its row
#[test]
fn pause_run_and_confirmed_deletion_act_on_the_current_watch_and_refresh_its_row() {
    let mut f = CwFixture::new(false);
    f.state.watches.push(BotConnectorWatchView {
        id: "w-1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        name: "Receipts".to_owned(),
        prompt: "File receipts".to_owned(),
        condition: BotConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
        every_minutes: 30,
        revision: "r1".to_owned(),
        template_id: "mail_messages".to_owned(),
        enabled: true,
        state: "waiting".to_owned(),
        source: Default::default(),
        last_check_at: None,
        last_error: None,
    });
    let mut h = mount_with(f, view);
    h.click("cw-switch-w-1");
    h.settle();
    assert!(!states(&h, "switch", "Receipts on").iter().any(|s| s == "checked"));
    h.click("cw-run-w-1");
    h.settle();
    assert!(all_text(&h).contains("Run request confirmed"));
    assert_eq!(h.state().runs, 1);

    h.click("cw-remove-w-1");
    h.settle();
    assert_eq!(h.state().state.watches.len(), 1);
    h.click("cw-rm-confirm");
    h.settle();
    assert!(all_text(&h).contains("No connected-app watches"));
    assert!(h.state().state.watches.is_empty());
}

/// ts: older or unsupported hosts provide guidance without exposing creation controls
#[test]
fn older_or_unsupported_hosts_provide_guidance_without_exposing_creation_controls() {
    let mut f = CwFixture::new(false);
    f.state.supported = false;
    f.state.unavailable_reason = Some("Update the owning computer.".to_owned());
    let h = mount_with(f, view);
    assert!(all_text(&h).contains("Update the owning computer."));
    assert!(!has_role_name(&h, "button", "Add watch"));
    assert_eq!(h.state().discoveries, 0);
}

/// ts: a rejected retry cannot discard an earlier unknown Run or allow a fresh identity
#[test]
fn a_rejected_retry_cannot_discard_an_earlier_unknown_run_or_allow_a_fresh_identity() {
    let mut f = CwFixture::new(false);
    f.run_lost_then_denied_then_ok = true;
    f.state.watches.push(BotConnectorWatchView {
        id: "w-1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        name: "Receipts".to_owned(),
        prompt: "File receipts".to_owned(),
        condition: BotConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
        every_minutes: 30,
        revision: "r1".to_owned(),
        template_id: "mail_messages".to_owned(),
        enabled: true,
        state: "waiting".to_owned(),
        source: Default::default(),
        last_check_at: None,
        last_error: None,
    });
    let mut h = mount_with(f, view);
    h.click("cw-run-w-1");
    h.settle();
    assert!(all_text(&h).contains("Response lost."));

    h.click("cw-retry-pending");
    h.settle();
    assert!(all_text(&h).contains("The earlier outcome is still unconfirmed"));
    assert!(states(&h, "button", "Run Receipts now").iter().any(|s| s == "disabled"));
    assert_eq!(h.state().runs, 1);

    h.click("cw-retry-pending");
    h.settle();
    assert!(all_text(&h).contains("Run request confirmed"));
    assert!(!all_text(&h).contains("Change waiting for confirmation"));
    assert_eq!(h.state().runs, 1);
    let uniq: HashSet<&String> = h.state().run_ids.iter().collect();
    assert_eq!(uniq.len(), 1);
}

/// ts: a valid escaped prompt retains its uncertain create across remount and performs a same-key replay
#[test]
fn a_valid_escaped_prompt_retains_its_uncertain_create_across_remount_and_performs_a_same_key_replay() {
    let mut f = CwFixture::new(false);
    f.drop_first_create = true;
    let prompt = format!("A{}B", "\n".repeat(26_000));
    let mut h = mount_with(f, view);
    h.click("cw-open-add");
    h.settle();
    h.update(|s, _| {
        let d = s.state.draft.as_mut().unwrap();
        d.name = "Work receipts".to_owned();
        d.prompt = prompt.clone();
        d.source_choice_id = Some("opaque-inbox".to_owned());
    });
    h.settle();
    h.click("cw-submit");
    h.settle();
    assert!(h.state().journal.raw_len(BOT_ID) > 50_000);
    let loaded = h.state().journal.load(BOT_ID).unwrap();
    if let PendingConnectorWatchOp::Create(ref c) = loaded {
        assert_eq!(c.prompt, prompt);
    } else {
        panic!("expected Create");
    }

    h.click("cw-retry-pending");
    h.settle();
    assert_eq!(h.state().create_ids.len(), 2);
    assert_eq!(h.state().create_ids[0], h.state().create_ids[1]);
    assert_eq!(h.state().state.watches.len(), 1);
    assert!(h.state().journal.is_empty());
}

#[test]
fn saved_watch_rows_show_source_line_test_model_buttons_and_conflict_load_saved_version() {
    use aiden_feature_bots_pages::connector_watches::BotConnectorWatchSourceLabels;
    let mut f = CwFixture::new(false);
    f.state.watches.push(BotConnectorWatchView {
        id: "w-1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        name: "Receipts".to_owned(),
        prompt: "File receipts".to_owned(),
        condition: BotConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None },
        every_minutes: 30,
        revision: "r1".to_owned(),
        template_id: "mail_messages".to_owned(),
        enabled: true,
        state: "waiting".to_owned(),
        source: BotConnectorWatchSourceLabels {
            provider_label: "Gmail".to_owned(),
            account_label: "work@example.com".to_owned(),
            resource_label: "Inbox".to_owned(),
        },
        last_check_at: None,
        last_error: None,
    });
    let mut h = mount_with(f, view);
    let txt = all_text(&h);
    assert!(txt.contains("Gmail · work@example.com · Inbox"), "source line missing: {txt}");
    assert!(
        txt.contains("Every 30 minutes · First check pending · Watching for changes"),
        "status line missing: {txt}"
    );
    assert!(has_role_name(&h, "button", "Test Receipts"), "row Test button missing");
    assert!(has_role_name(&h, "button", "Model for Receipts"), "row Model button missing");

    h.click("cw-test-w-1");
    h.settle();
    assert_eq!(h.state().tested_watches, vec!["w-1".to_owned()]);
    assert!(all_text(&h).contains("Test check result"));

    h.click("cw-model-w-1");
    h.settle();
    assert_eq!(h.state().model_opened, vec!["w-1".to_owned()]);

    // Trigger conflict and click "Load saved version" to reset draft to server's latest version.
    h.click("cw-edit-w-1");
    h.settle();
    h.update(|s, _| s.state.draft.as_mut().unwrap().prompt = "My local edit".to_owned());
    h.update(|s, _| {
        s.state.watches[0].revision = "r2".to_owned();
        s.state.watches[0].prompt = "Saved on phone".to_owned();
    });
    h.click("cw-submit");
    h.settle();
    let txt = all_text(&h);
    assert!(
        txt.contains("Latest saved version: Receipts · work@example.com · Inbox"),
        "conflict summary missing: {txt}"
    );
    assert!(has_role_name(&h, "button", "Load saved version"));
    h.click("cw-load-saved");
    h.settle();
    let draft = h.state().state.draft.as_ref().unwrap();
    assert_eq!(draft.prompt, "Saved on phone");
    assert_eq!(draft.expected_revision.as_deref(), Some("r2"));
    assert!(draft.conflict_watch.is_none());

    // When preview_meta is populated, test check renders TS item/change/result summary.
    h.update(|s, _| {
        s.state.preview_meta = Some(aiden_feature_bots_pages::connector_watches::BotConnectorWatchPreviewMeta {
            item_count: 3,
            change_count: 1,
            result: "changed".to_owned(),
        });
    });
    h.settle();
    let txt = all_text(&h);
    assert!(
        txt.contains("3 matching items · 1 change · changed. No baseline saved and no Bot run started."),
        "preview metadata copy missing: {txt}"
    );

    // When last_check_at and now_ms are set, status line formats relative check time.
    h.update(|s, _| {
        s.state.now_ms = Some(10_000_000);
        s.state.watches[0].last_check_at = Some(10_000_000 - 5 * 60_000);
    });
    h.settle();
    let txt = all_text(&h);
    assert!(
        txt.contains("Every 30 minutes · Checked 5 minutes ago · Watching for changes"),
        "relative check time missing: {txt}"
    );

    // Error callout includes Refresh watches button.
    h.update(|s, _| s.state.error = Some("Load failed".to_owned()));
    h.settle();
    assert!(has_role_name(&h, "button", "Refresh watches"));
    h.click("cw-refresh");
    h.settle();
    assert_eq!(h.state().refreshes, 1);
    assert!(h.state().state.error.is_none());
}
