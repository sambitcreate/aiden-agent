//! port-of: renderer/components/bots/skill-proposal-card.test.tsx

use aiden_feature_bots::skill_proposal_card::{
    BotSkillProposalEntryData, BotSkillProposalOrigin, BotSkillProposalStatus, SkillProposalAnswer,
    SkillProposalCardState, SkillProposalDecision, SkillProposalHost, skill_proposal_card,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

struct SkillHost {
    card: SkillProposalCardState,
    answers: Vec<SkillProposalDecision>,
    return_answer: Option<SkillProposalAnswer>,
}

impl SkillProposalHost for SkillHost {
    fn skill_card(&self) -> &SkillProposalCardState {
        &self.card
    }
    fn skill_card_mut(&mut self) -> &mut SkillProposalCardState {
        &mut self.card
    }
    fn skill_proposal_respond(
        &mut self,
        decision: SkillProposalDecision,
    ) -> Result<Option<SkillProposalAnswer>, String> {
        self.answers.push(decision);
        Ok(self.return_answer)
    }
}

fn view(host: &SkillHost, cx: &mut Cx<SkillHost>) -> El {
    skill_proposal_card(host, cx)
}

fn button_names(h: &Harness<SkillHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn has_text(h: &Harness<SkillHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t == needle))
}

fn click_key(h: &mut Harness<SkillHost>, key: &str) {
    assert!(h.click(key), "clickable element {key} not found");
    h.settle();
}

/// ts: shows the skill, the reason and what would load; Add responds add and settles to a receipt
#[test]
fn shows_the_skill_the_reason_and_what_would_load_add_responds_add_and_settles_to_a_receipt() {
    let proposal = BotSkillProposalEntryData {
        proposal_id: "p1".to_owned(),
        name: "meal-plan".to_owned(),
        description: "Use when planning meals.".to_owned(),
        reason: Some("You asked twice.".to_owned()),
        origin: BotSkillProposalOrigin::Bot,
        preview: "---\nname: meal-plan\n---\nList seven dinners.".to_owned(),
        update: false,
    };
    let host = SkillHost {
        card: SkillProposalCardState::new(proposal, BotSkillProposalStatus::Pending),
        answers: Vec::new(),
        return_answer: Some(SkillProposalAnswer::Added),
    };
    let mut h = Harness::mount(host, view, (720.0, 560.0), false);
    assert!(has_text(&h, "Add a skill?"));
    assert!(has_text(&h, "You asked twice."));
    let preview = h.by_label("What would load").expect("What would load");
    let prefix = format!("{}/", preview.info.path);
    let preview_text: String = h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(preview_text.contains("List seven dinners."), "{preview_text:?}");
    assert_eq!(button_names(&h), vec!["Not now", "Add"]);
    click_key(&mut h, "skill-proposal-card-add");
    assert!(has_text(&h, "Added skill: meal-plan"));
    assert_eq!(h.state().answers, vec![SkillProposalDecision::Add]);
}

/// ts: a folder skill asks Use this skill? and a decided card shows no buttons
#[test]
fn a_folder_skill_asks_use_this_skill_and_a_decided_card_shows_no_buttons() {
    let proposal = BotSkillProposalEntryData {
        proposal_id: "p2".to_owned(),
        name: "notes".to_owned(),
        description: "Use when x.".to_owned(),
        reason: None,
        origin: BotSkillProposalOrigin::Folder,
        preview: "y".to_owned(),
        update: false,
    };
    let host = SkillHost {
        card: SkillProposalCardState::new(proposal, BotSkillProposalStatus::Dismissed),
        answers: Vec::new(),
        return_answer: None,
    };
    let h = Harness::mount(host, view, (720.0, 560.0), false);
    assert!(has_text(&h, "Not added: notes"));
    assert!(h.all_by_role("button").is_empty());
}
