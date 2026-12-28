//! A skill found in a Bot's folder that nobody approved waits for the person: one card for each skill,
//! offered once for each content (`reviewHomeSkills` in `main/services/bot-skills/proposals-main.ts`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::skill_inventory::{DiscoveredSkillInput, bot_skill_content_fingerprint};
use aiden_bots::skills::{BotSkillDraft, BotSkillProposalService};

#[derive(Clone)]
pub struct HomeSkillReviews {
    proposals: Arc<BotSkillProposalService>,
    offered: Arc<Mutex<HashSet<String>>>,
}

/// Hears about the skills in a Bot's folder that nobody approved.
pub type FoundSkills = dyn Fn(&[DiscoveredSkillInput]) + Send + Sync;

impl HomeSkillReviews {
    pub fn new(proposals: &Arc<BotSkillProposalService>) -> Self {
        Self { proposals: Arc::clone(proposals), offered: Arc::default() }
    }

    fn first_offer(&self, bot_id: &str, skill: &DiscoveredSkillInput) -> bool {
        let content = bot_skill_content_fingerprint(&skill.name, &skill.description, &skill.instructions);
        let key = format!("{bot_id}\0{}\0{content}", skill.id);
        self.offered.lock().unwrap_or_else(PoisonError::into_inner).insert(key)
    }

    /// Asks about the skills of `bot_id` that were left out of its turn. The card is written to the Bot's
    /// conversation, so it is made beside the turn: it neither holds the turn up nor can it fail it.
    pub fn callback(&self, bot_id: &str) -> Box<FoundSkills> {
        let (reviews, bot_id) = (self.clone(), bot_id.to_owned());
        Box::new(move |found| {
            let new: Vec<BotSkillDraft> = found
                .iter()
                .filter(|skill| reviews.first_offer(&bot_id, skill))
                .map(|skill| BotSkillDraft {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    instructions: skill.instructions.clone(),
                })
                .collect();
            if new.is_empty() {
                return;
            }
            let (proposals, bot_id) = (Arc::clone(&reviews.proposals), bot_id.clone());
            let started = std::thread::Builder::new().name("aiden-bot-skill-review".to_owned()).spawn(move || {
                for skill in new {
                    if let Err(error) = proposals.review_existing(&bot_id, &skill) {
                        eprintln!("[bots] A skill in Bot {bot_id}'s folder could not be shown for review: {error}");
                    }
                }
            });
            if let Err(error) = started {
                eprintln!("[bots] The skills in a Bot's folder could not be shown for review: {error}");
            }
        })
    }
}
