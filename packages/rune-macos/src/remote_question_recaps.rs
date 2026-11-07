//! Read-only projection of authoritative saved timeline V3 question recaps.
use super::Message;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RecapOutcome {
    Answered,
    Dismissed,
    Expired,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RecapAnswerKind {
    Option,
    Multi,
    Custom,
    Skipped,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RecapItem {
    pub question: String,
    pub header: String,
    pub kind: RecapAnswerKind,
    pub answers: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Recap {
    version: u32,
    pub outcome: RecapOutcome,
    pub items: Vec<RecapItem>,
}

#[derive(Clone, Debug)]
pub struct SettledQuestionRecap {
    pub id: String,
    pub recap: Recap,
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= max
        && !value
            .chars()
            .any(|c| (c < '\u{20}' && c != '\n' && c != '\t') || c == '\u{7f}')
}

fn numbered(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|n| {
        !n.is_empty() && n.as_bytes()[0] != b'0' && n.bytes().all(|b| b.is_ascii_digit())
    })
}

impl Recap {
    fn validate(&self) -> bool {
        self.version == 1
            && (1..=4).contains(&self.items.len())
            && self.items.iter().all(|item| {
                text(&item.question, 1000)
                    && text(&item.header, 16)
                    && match item.kind {
                        RecapAnswerKind::Skipped => item.answers.is_empty(),
                        RecapAnswerKind::Option | RecapAnswerKind::Custom => {
                            self.outcome == RecapOutcome::Answered
                                && item.answers.len() == 1
                                && text(
                                    &item.answers[0],
                                    if item.kind == RecapAnswerKind::Option {
                                        60
                                    } else {
                                        1000
                                    },
                                )
                        }
                        RecapAnswerKind::Multi => {
                            self.outcome == RecapOutcome::Answered
                                && (1..=5).contains(&item.answers.len())
                                && item.answers.iter().collect::<HashSet<_>>().len()
                                    == item.answers.len()
                                && item.answers.iter().all(|answer| text(answer, 60))
                        }
                    }
            })
    }
}

pub fn settled_question_recaps(message: &Message) -> Result<Vec<SettledQuestionRecap>, String> {
    let Some(timeline) = message
        .timeline
        .as_ref()
        .filter(|_| message.role == "assistant")
    else {
        return Ok(vec![]);
    };
    // Earlier timeline versions cannot carry this extension.
    if timeline["version"].as_u64() != Some(3) {
        return Ok(vec![]);
    }
    let generation = timeline["generationId"]
        .as_str()
        .filter(|v| text(v, 1024))
        .ok_or("Invalid saved question generation.")?;
    let steps = timeline["steps"]
        .as_array()
        .ok_or("Invalid saved question steps.")?;
    let mut seen = HashSet::new();
    let mut rows = vec![];
    for (index, step) in steps.iter().enumerate() {
        let id = step["id"]
            .as_str()
            .filter(|v| text(v, 1024))
            .ok_or("Invalid saved step identity.")?;
        if !seen.insert(id) || step["order"].as_u64() != Some(index as u64) {
            return Err("Ambiguous saved question step ordering.".into());
        }
        let Some(value) = step.get("questionnaire") else {
            continue;
        };
        if step["kind"] != "tool"
            || step["toolName"] != "ask_user_question"
            || step["status"] != "completed"
            || !numbered(id, "tool-")
            || !step["toolCallId"]
                .as_str()
                .is_some_and(|v| numbered(v, "call-"))
        {
            return Err("A question recap must belong to its completed question tool.".into());
        }
        let recap: Recap =
            serde_json::from_value(value.clone()).map_err(|_| "Invalid saved question recap.")?;
        if !recap.validate() {
            return Err("Invalid saved question recap answers.".into());
        }
        rows.push(SettledQuestionRecap {
            id: format!("{}:{generation}:{id}", message.id),
            recap,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(recap: Value) -> Message {
        serde_json::from_value(
            json!({"id":"message-1","role":"assistant","text":"Saved reply",
            "timeline":{"version":3,"generationId":"generation-1","steps":[{
                "id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1",
                "toolName":"ask_user_question","status":"completed","questionnaire":recap
            }]}}),
        )
        .unwrap()
    }
    fn recap(outcome: &str, kind: &str, answers: Value) -> Value {
        json!({"version":1,"outcome":outcome,"items":[{
            "question":"Choose a route.","header":"Route","kind":kind,"answers":answers
        }]})
    }
    #[test]
    fn saved_recap_preserves_host_strings_and_namespaces_reused_step_ids() {
        let first = message(recap(
            "answered",
            "custom",
            json!(["Literal `雪`\nSecond line"]),
        ));
        let mut second = first.clone();
        second.id = "message-2".into();
        let a = settled_question_recaps(&first).unwrap();
        let b = settled_question_recaps(&second).unwrap();
        assert_eq!(a[0].recap.items[0].answers, ["Literal `雪`\nSecond line"]);
        assert_eq!(a[0].id, "message-1:generation-1:tool-1");
        assert_ne!(a[0].id, b[0].id);
        assert_eq!(a[0].recap.items[0].question, "Choose a route.");
    }
    #[test]
    fn all_authoritative_outcomes_and_answer_shapes_follow_v1_grammar() {
        for (outcome, kind, answers) in [
            ("answered", "option", json!(["Safe"])),
            ("answered", "multi", json!(["Costs", "Risks"])),
            ("answered", "custom", json!(["雪🙂"])),
            ("answered", "skipped", json!([])),
            ("dismissed", "skipped", json!([])),
            ("expired", "skipped", json!([])),
        ] {
            let parsed =
                settled_question_recaps(&message(recap(outcome, kind, answers.clone()))).unwrap();
            assert_eq!(parsed.len(), 1);
            assert_eq!(
                parsed[0].recap.items[0].answers,
                serde_json::from_value::<Vec<String>>(answers).unwrap()
            );
        }
        for value in [
            recap("expired", "option", json!(["Safe"])),
            recap("dismissed", "custom", json!(["x"])),
            recap("answered", "multi", json!(["Same", "Same"])),
            recap("answered", "skipped", json!(["x"])),
            recap("answered", "custom", json!(["x".repeat(1001)])),
            recap("answered", "option", json!([])),
        ] {
            assert!(settled_question_recaps(&message(value)).is_err());
        }
    }
    #[test]
    fn non_question_or_unsettled_steps_cannot_publish_recaps() {
        for (field, value) in [
            ("kind", json!("thinking")),
            ("toolName", json!("shell")),
            ("status", json!("running")),
            ("id", json!("tool-0")),
            ("toolCallId", json!("call-0")),
        ] {
            let mut m = message(recap("answered", "option", json!(["Safe"])));
            m.timeline.as_mut().unwrap()["steps"][0][field] = value;
            assert!(settled_question_recaps(&m).is_err());
        }
    }
    #[test]
    fn unsupported_versions_user_messages_and_duplicate_steps_fail_closed() {
        let mut m = message(recap("answered", "option", json!(["Safe"])));
        m.timeline.as_mut().unwrap()["version"] = json!(2);
        assert!(settled_question_recaps(&m).unwrap().is_empty());
        m.timeline.as_mut().unwrap()["version"] = json!(3);
        m.role = "user".into();
        assert!(settled_question_recaps(&m).unwrap().is_empty());
        m.role = "assistant".into();
        let mut duplicate = m.timeline.as_ref().unwrap()["steps"][0].clone();
        duplicate["order"] = json!(1);
        m.timeline.as_mut().unwrap()["steps"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(settled_question_recaps(&m).is_err());
    }
}
