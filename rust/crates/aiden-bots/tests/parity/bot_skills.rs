//! port-of: main/services/bot-skills/skills.test.ts

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::routine_proposals::ProposalSuggestionBudgetPort;
use aiden_bots::skill_inventory::{
    BotSkillApprovals, BotSkillInventoryDeps, DiscoveredSkillInput, bot_skill_content_fingerprint,
    resolve_bot_runtime_skill_bindings,
};
use aiden_bots::skills::{
    BOT_SKILL_PROPOSAL_ENTRY_KIND, BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND, BotSkillAddedChange, BotSkillAnswerOutcome,
    BotSkillDraft, BotSkillProposalDeps, BotSkillProposalService, BotSkillProposeOutcome, BotSkillValidationResult,
    bot_home_skill_file, bot_skill_proposal_of, execute_propose_skill_tool, parse_skill_md,
    propose_skill_tool_declaration, validate_bot_skill_proposal, writes_into_skill_directory,
};
use serde_json::{Value, json};
use tempfile::tempdir;

fn home_skill(instructions: &str) -> DiscoveredSkillInput {
    DiscoveredSkillInput {
        id: "workspace:00:/home/.aiden/skills/meal-plan/SKILL.md".into(),
        name: "meal-plan".into(),
        description: "Use when planning the week's meals.".into(),
        instructions: instructions.into(),
        source: "workspace".into(),
        path: "/home/.aiden/skills/meal-plan/SKILL.md".into(),
        model_invocable: None,
        user_invocable: None,
    }
}

/// ts: an unapproved home skill is not admitted; approving its content admits it; a changed file is out again
#[test]
fn an_unapproved_home_skill_is_not_admitted_approving_its_content_admits_it_a_changed_file_is_out_again() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let approvals = BotSkillApprovals::new(Arc::new(move || root.clone()));
    let unapproved: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let resolve = |instructions: &str, capture: bool| {
        let sk = home_skill(instructions);
        let app = approvals.clone();
        let ua = unapproved.clone();
        resolve_bot_runtime_skill_bindings(&BotSkillInventoryDeps {
            is_enabled: None,
            load_identity_key: Box::new(|| Ok(vec![7u8; 32])),
            list_configured: Box::new(|| Ok(vec![])),
            bot_id: Some("bot-a".into()),
            load_bot_home_path: Some(Box::new(|| Ok("/home".into()))),
            discover: Box::new(move |r| Ok(if r.is_some() { vec![sk.clone()] } else { vec![] })),
            is_home_skill_approved: Some(Box::new(move |_, fp| Ok(app.is_approved("bot-a", fp, fp)))),
            on_unapproved_home_skills: if capture {
                Some(Box::new(move |found| {
                    ua.lock().unwrap().extend(found.iter().map(|s| s.name.clone()));
                }))
            } else {
                None
            },
        })
        .unwrap()
        .into_iter()
        .map(|s| s.skill.label)
        .collect::<Vec<_>>()
    };

    assert!(resolve("List seven dinners.", true).is_empty());
    assert_eq!(*unapproved.lock().unwrap(), vec!["meal-plan"]);
    let sk = home_skill("List seven dinners.");
    let fp = bot_skill_content_fingerprint(&sk.name, &sk.description, &sk.instructions);
    approvals.approve("bot-a", &fp, &fp).unwrap();
    assert_eq!(resolve("List seven dinners.", false), vec!["meal-plan"]);
    assert!(resolve("List seven dinners and a dessert.", false).is_empty());
}

/// ts: a Bot's file tools cannot write into a skill folder
#[test]
fn a_bots_file_tools_cannot_write_into_a_skill_folder() {
    let dir = tempdir().unwrap();
    for target in [
        ".aiden/skills/x/SKILL.md",
        ".aiden/skill/x/SKILL.md",
        ".claude/skills/x/SKILL.md",
        ".agents/x/SKILL.md",
        ".claude/Skills/x/SKILL.md",
        ".Agents/x/SKILL.md",
        ".AIDEN/skills/x/SKILL.md",
    ] {
        assert!(writes_into_skill_directory(dir.path(), target), "{target}");
    }
    assert!(!writes_into_skill_directory(dir.path(), "notes/skills.md"));
}

/// ts: validator messages name the problem
#[test]
fn validator_messages_name_the_problem() {
    let sources = HashMap::from([("standup".into(), "global".into())]);
    let errs = |name: &str, desc: &str, inst: &str| match validate_bot_skill_proposal(
        &BotSkillDraft { name: name.into(), description: desc.into(), instructions: inst.into() },
        &sources,
        None,
    ) {
        BotSkillValidationResult::Ok { .. } => Vec::new(),
        BotSkillValidationResult::Err { errors } => errors,
    };
    assert!(errs("Bad Name", "Use when x.", "Do y.")[0].contains("lowercase letters, numbers and dashes"));
    assert!(
        errs("standup", "Use when x.", "Do y.")[0]
            .contains("A global skill is already named “standup”, so this one would be hidden")
    );
    assert!(errs("ok-name", "", "Do y.")[0].contains("say when to use this skill"));
    assert!(
        errs("ok-name", "Use when x.", &"x".repeat(17 * 1024))[0]
            .contains("Instructions are 17 KB; the limit is 16 KB")
    );
}

/// ts: a valid proposal round-trips through the skill loader
#[test]
fn a_valid_proposal_round_trips_through_the_skill_loader() {
    let res = validate_bot_skill_proposal(
        &BotSkillDraft {
            name: "meal-plan".into(),
            description: "Use when planning   meals.".into(),
            instructions: "Step one.\nStep two.".into(),
        },
        &HashMap::new(),
        None,
    );
    let BotSkillValidationResult::Ok { file, .. } = res else { panic!("expected ok") };
    let parsed = parse_skill_md(&file).unwrap();
    assert_eq!(parsed.frontmatter.name.as_deref(), Some("meal-plan"));
    assert_eq!(parsed.frontmatter.description.as_deref(), Some("Use when planning meals."));
    assert_eq!(parsed.body, "Step one.\nStep two.");
}

struct ServiceHarness {
    _root: tempfile::TempDir,
    _home: tempfile::TempDir,
    home_path: std::path::PathBuf,
    proposals: BotSkillProposalService,
    approvals: BotSkillApprovals,
    entries: Arc<Mutex<Vec<(String, Value)>>>,
    added: Arc<Mutex<Vec<BotSkillAddedChange>>>,
    invalidated: Arc<AtomicUsize>,
}

impl ServiceHarness {
    fn new() -> Self {
        Self::with_budget(None)
    }

    fn with_budget(budget: Option<Arc<dyn ProposalSuggestionBudgetPort>>) -> Self {
        let root_dir = tempdir().unwrap();
        let home_dir = tempdir().unwrap();
        let root = root_dir.path().to_path_buf();
        let home = home_dir.path().to_path_buf();
        let r1 = root.clone();
        let approvals = BotSkillApprovals::new(Arc::new(move || r1.clone()));
        let entries: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let invalidated = Arc::new(AtomicUsize::new(0));
        let seq = Arc::new(AtomicUsize::new(0));

        let added = Arc::new(Mutex::new(Vec::new()));
        let added_c = added.clone();
        let en_c = entries.clone();
        let inv_c = invalidated.clone();
        let h_c = home.clone();
        let proposals = BotSkillProposalService::new(BotSkillProposalDeps {
            profile_dir: Arc::new(move || root.clone()),
            home_path: Arc::new(move |_| Ok(h_c.clone())),
            approvals: approvals.clone(),
            existing_sources: Arc::new(|_| Ok(HashMap::new())),
            append_entry: Arc::new(move |_, kind, data| {
                en_c.lock().unwrap().push((kind.to_owned(), data));
                Ok(())
            }),
            invalidate: Arc::new(move || {
                inv_c.fetch_add(1, Ordering::SeqCst);
            }),
            record_added: Some(Arc::new(move |_, change| {
                added_c.lock().unwrap().push(change.clone());
                Ok(())
            })),
            suggestion_budget: budget,
            now: Arc::new(|| 1_000),
            new_id: Arc::new(move || format!("00000000-0000-4000-8000-{:012}", seq.fetch_add(1, Ordering::SeqCst) + 1)),
        });
        Self { _root: root_dir, _home: home_dir, home_path: home, proposals, approvals, entries, added, invalidated }
    }
}

/// ts: Add writes the file, approves that content, and a second pending proposal is refused
#[test]
fn add_writes_the_file_approves_that_content_and_a_second_pending_proposal_is_refused() {
    let h = ServiceHarness::new();
    let BotSkillProposeOutcome::Ok { proposal_id } = h
        .proposals
        .propose(
            "bot-a",
            &BotSkillDraft {
                name: "meal-plan".into(),
                description: "Use when planning meals.".into(),
                instructions: "List seven dinners.".into(),
            },
            Some("You asked twice."),
        )
        .unwrap()
    else {
        panic!("expected ok");
    };
    assert_eq!(h.entries.lock().unwrap()[0].0, BOT_SKILL_PROPOSAL_ENTRY_KIND);
    let second = h
        .proposals
        .propose(
            "bot-a",
            &BotSkillDraft { name: "other".into(), description: "Use when x.".into(), instructions: "y".into() },
            None,
        )
        .unwrap();
    assert!(matches!(second, BotSkillProposeOutcome::Refused { code, .. } if code == "too_many_pending"));
    assert_eq!(h.proposals.respond("bot-a", &proposal_id, "add").unwrap(), "added");
    let file = bot_home_skill_file(&h.home_path, "meal-plan");
    let written = fs::read_to_string(&file).unwrap();
    assert_eq!(
        *h.added.lock().unwrap(),
        [BotSkillAddedChange { name: "meal-plan".into(), before: None, after: written.clone() }]
    );
    let mode =
        |path: &Path| std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    let parsed = parse_skill_md(&written).unwrap();
    let fp = bot_skill_content_fingerprint(
        parsed.frontmatter.name.as_deref().unwrap(),
        parsed.frontmatter.description.as_deref().unwrap(),
        &parsed.body,
    );
    assert!(h.approvals.is_approved("bot-a", &fp, &fp));
    assert_eq!(h.invalidated.load(Ordering::SeqCst), 1);
    assert_eq!(h.entries.lock().unwrap().last().unwrap().0, BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND);
}

/// ts: answering a suggestion that is gone is a not_found result, not a throw; an answered one keeps its answer
#[test]
fn answering_a_suggestion_that_is_gone_is_a_not_found_result_not_a_throw_an_answered_one_keeps_its_answer() {
    let h = ServiceHarness::new();
    assert_eq!(h.proposals.answer("bot-a", "no-such-suggestion", "add").unwrap(), BotSkillAnswerOutcome::NotFound);
    assert!(h.proposals.respond("bot-a", "no-such-suggestion", "add").unwrap_err().contains("no longer available"));
    let BotSkillProposeOutcome::Ok { proposal_id } = h
        .proposals
        .propose(
            "bot-a",
            &BotSkillDraft {
                name: "meal-plan".into(),
                description: "Use when planning meals.".into(),
                instructions: "List seven dinners.".into(),
            },
            None,
        )
        .unwrap()
    else {
        panic!("expected ok");
    };
    let first = h.proposals.answer("bot-a", &proposal_id, "dismiss").unwrap();
    let second = h.proposals.answer("bot-a", &proposal_id, "add").unwrap();
    assert_eq!(first, BotSkillAnswerOutcome::Ok { status: "dismissed".into() });
    assert_eq!(second, BotSkillAnswerOutcome::Ok { status: "dismissed".into() });
    assert_eq!(h.invalidated.load(Ordering::SeqCst), 0);
}

/// ts: an update to a huge current skill shows every proposed line on its card
#[test]
fn an_update_to_a_huge_current_skill_shows_every_proposed_line_on_its_card() {
    let h = ServiceHarness::new();
    let file = bot_home_skill_file(&h.home_path, "meal-plan");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        format!("---\nname: meal-plan\ndescription: \"Use when planning meals.\"\n---\n\n{}\n", "x".repeat(70_000)),
    )
    .unwrap();
    let res = h
        .proposals
        .propose(
            "bot-a",
            &BotSkillDraft {
                name: "meal-plan".into(),
                description: "Use when planning meals.".into(),
                instructions: "Only suggest vegetarian dinners.".into(),
            },
            None,
        )
        .unwrap();
    assert!(matches!(res, BotSkillProposeOutcome::Ok { .. }));
    let card = bot_skill_proposal_of(&h.entries.lock().unwrap()[0].1).unwrap();
    assert!(card.update);
    assert!(card.preview.contains("Only suggest vegetarian dinners."));
}

/// ts: a skill found in the folder becomes a review card; Use skill approves it without rewriting the file
#[test]
fn a_skill_found_in_the_folder_becomes_a_review_card_use_skill_approves_it_without_rewriting_the_file() {
    let h = ServiceHarness::new();
    let file = bot_home_skill_file(&h.home_path, "meal-plan");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "hand written").unwrap();
    let sk = home_skill("List seven dinners.");
    let draft = BotSkillDraft {
        name: sk.name.clone(),
        description: sk.description.clone(),
        instructions: sk.instructions.clone(),
    };
    h.proposals.review_existing("bot-a", &draft).unwrap();
    h.proposals.review_existing("bot-a", &draft).unwrap();
    assert_eq!(h.entries.lock().unwrap().len(), 1);
    let pid = h.entries.lock().unwrap()[0].1["proposalId"].as_str().unwrap().to_owned();
    h.proposals.respond("bot-a", &pid, "add").unwrap();
    assert_eq!(fs::read_to_string(Path::new(&file)).unwrap(), "hand written");
    let fp = bot_skill_content_fingerprint(&sk.name, &sk.description, &sk.instructions);
    assert!(h.approvals.is_approved("bot-a", &fp, &fp));
}

/// Rust-only: the model-facing tool reads exactly as the TS one, and a spent budget shows no card.
#[test]
fn propose_skill_is_the_ts_tool_and_counts_as_a_suggestion() {
    let golden: Value = serde_json::from_str(include_str!("../fixtures/bot-learning-requests.json")).unwrap();
    assert_eq!(serde_json::to_value(propose_skill_tool_declaration()).unwrap(), golden["proposeSkill"]);

    struct Spent;
    impl ProposalSuggestionBudgetPort for Spent {
        fn offer(
            &self,
            _: &str,
            kind: &str,
            always: bool,
            _: &mut dyn FnMut() -> Result<bool, String>,
        ) -> Result<bool, String> {
            assert_eq!((kind, always), ("skill", false));
            Ok(false)
        }
    }
    let h = ServiceHarness::with_budget(Some(Arc::new(Spent)));
    let params = json!({ "name": "meal-plan", "description": "Use when planning meals.", "instructions": "Seven." });
    let (body, is_error) = execute_propose_skill_tool(&h.proposals, "bot-a", &params, &|_, _| Ok(())).unwrap();
    assert!(is_error);
    assert_eq!(body["code"], "suggestion_limit");
    assert!(h.entries.lock().unwrap().is_empty());
}
