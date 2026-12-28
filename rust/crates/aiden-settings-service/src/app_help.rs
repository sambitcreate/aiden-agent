//! `main/services/aiden-app-knowledge.ts`: the product help installed with the app, found by topic
//! or by everyday words. It reads its own manifest and nothing else.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_json::{Object, Value, json};

/// main's v0.74 `resources/aiden-help/manifest.json`, changed only where this app differs: it has no
/// window zoom, and Bot messaging sits under Messaging.
const MANIFEST: &str = include_str!("../resources/aiden-help.json");

/// Words that say nothing about which topic is meant ("how do I change my ...").
const STOP_WORDS: &str = "a about am an and are aiden be can could current currently do does get has have now using for from how i in is it me my of on or please set should so that the this to turn use want what when where which why will with you your";

struct Topic {
    id: String,
    text: String,
    keywords: BTreeSet<String>,
    body: BTreeSet<String>,
}

struct Manifest {
    version: Value,
    topics: Vec<Topic>,
    skill: HelpSkill,
}

/// `AIDEN_APP_SKILL`: the built-in skill that points an agent at the app's own tools.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpSkill {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// The built-in `aiden-app` skill, from the same manifest as the help.
#[must_use]
pub fn aiden_app_skill() -> &'static HelpSkill {
    &HELP.skill
}

static HELP: LazyLock<Manifest> = LazyLock::new(|| {
    let manifest = aiden_json::parse(MANIFEST).unwrap_or(Value::Null);
    let empty = Object::new();
    let topics = manifest.get("topics").and_then(Value::as_object).unwrap_or(&empty);
    let keywords = manifest.get("keywords");
    let skill = |key: &str| {
        manifest.get("skill").and_then(|skill| skill.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned()
    };
    Manifest {
        skill: HelpSkill {
            name: skill("name"),
            description: skill("description"),
            instructions: skill("instructions"),
        },
        version: manifest.get("version").cloned().unwrap_or(Value::Null),
        topics: topics
            .iter()
            .map(|(id, text)| {
                let text = text.as_str().unwrap_or_default();
                let listed = keywords.and_then(|all| all.get(id)).and_then(Value::as_array);
                let named = listed.into_iter().flatten().filter_map(Value::as_str).flat_map(tokens);
                Topic {
                    id: id.clone(),
                    text: text.to_owned(),
                    keywords: tokens(id).chain(named).collect(),
                    body: tokens(text).collect(),
                }
            })
            .collect(),
    }
});

/// Lowercase words, without a plural `s`.
fn tokens(text: &str) -> impl Iterator<Item = String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .map(|word| match word.strip_suffix('s') {
            Some(single) if word.encode_utf16().count() > 3 => single.to_owned(),
            _ => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .into_iter()
}

/// One topic of an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpTopic {
    pub id: &'static str,
    pub text: &'static str,
}

/// What [`read_aiden_help`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AidenHelp {
    /// At most three, best first.
    pub topics: Vec<HelpTopic>,
    /// Every topic id, so a miss can be retried with a real topic.
    pub available: Vec<&'static str>,
}

impl AidenHelp {
    /// The tool result.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let topics: Vec<Value> =
            self.topics.iter().map(|topic| json!({ "id": topic.id, "text": topic.text })).collect();
        let available: Vec<Value> = self.available.iter().map(|id| Value::from(*id)).collect();
        json!({ "version": HELP.version.clone(), "topics": topics, "available": available })
    }
}

/// `readAidenHelp`: one topic by id, or the topics that share at least half of the query's
/// meaningful words.
///
/// # Errors
/// The query is too long, or looks like a path.
pub fn read_aiden_help(query: &str) -> Result<AidenHelp, String> {
    if query.encode_utf16().count() > 256 || query.contains(['\\', '/']) {
        return Err("Use a product topic or a short search query.".to_owned());
    }
    let available = HELP.topics.iter().map(|topic| topic.id.as_str()).collect();
    let found = |topic: &'static Topic| HelpTopic { id: &topic.id, text: &topic.text };
    let name = query.trim().to_lowercase();
    if let Some(topic) = HELP.topics.iter().find(|topic| topic.id == name) {
        return Ok(AidenHelp { topics: vec![found(topic)], available });
    }
    let words: BTreeSet<String> =
        tokens(query).filter(|word| !STOP_WORDS.split(' ').any(|stop| stop == word)).collect();
    let needed = words.len().div_ceil(2).max(1);
    // A keyword says more than a passing mention in the text.
    let mut matches: Vec<(usize, &Topic)> = HELP
        .topics
        .iter()
        .filter_map(|topic| {
            let named = words.iter().filter(|word| topic.keywords.contains(*word)).count();
            let mentioned =
                words.iter().filter(|word| !topic.keywords.contains(*word) && topic.body.contains(*word)).count();
            (named + mentioned >= needed).then_some((2 * named + mentioned, topic))
        })
        .collect();
    matches.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    Ok(AidenHelp { topics: matches.into_iter().take(3).map(|(_, topic)| found(topic)).collect(), available })
}
