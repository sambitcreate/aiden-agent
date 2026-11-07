//! Saved history and live run handoff. The observer keeps its original owner.
use super::*;

impl Controller {
    pub(super) fn history_matches(&self, s: &UiState, chat: &Chat) -> bool {
        s.selected_chat.as_deref() == Some(&chat.id)
            && s.selected_workspace
                .as_ref()
                .is_none_or(|id| id == &chat.workspace_id)
    }

    pub(super) fn retain_checkpoint(&mut self, kind: &str, payload: &Value) {
        if kind == "done" {
            self.terminal_message_id = payload["messageId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        } else if kind == "snapshot" {
            self.live_reasoning = payload["replyReasoning"].as_str().unwrap_or("").into();
            // Retained for handoff identity, never interpreted as permission or rendered activity.
            self.live_timeline = payload.get("timeline").filter(|v| v.is_object()).cloned();
        } else if kind == "timeline" {
            self.live_timeline = payload.get("timeline").filter(|v| v.is_object()).cloned();
        } else if kind == "reasoning_delta" {
            if let Some(text) = payload["text"].as_str() {
                if self.live_reasoning.len() + text.len() <= 2 * 1024 * 1024 {
                    self.live_reasoning.push_str(text);
                }
            }
        }
    }

    pub(super) fn refresh_history(&mut self, s: &UiState, target: Target, terminal: bool) {
        self.history_generation += 1;
        let generation = self.history_generation;
        if let (Some(client), Some(id)) = (self.client.clone(), s.selected_chat.clone()) {
            self.spawn(Some(self.navigation), move || {
                Update::HistoryRefresh(
                    generation,
                    target,
                    terminal,
                    client.chat(&id).map_err(|e| e.to_string()),
                )
            });
        }
    }

    pub(super) fn adopt_history(
        &mut self,
        s: &mut UiState,
        generation: u64,
        target: Target,
        terminal: bool,
        result: Result<Chat, String>,
    ) {
        if generation != self.history_generation
            || self.target.as_ref() != Some(&target)
            || terminal != self.run_ended
        {
            return;
        }
        if terminal {
            s.loading = false;
        }
        let chat = match result {
            Ok(chat) if self.history_matches(s, &chat) => chat,
            Ok(_) => {
                if terminal {
                    s.run_state_pending = true;
                }
                s.error = Some("The host returned a different conversation.".into());
                return;
            }
            Err(error) => {
                if terminal {
                    s.run_state_pending = true;
                }
                s.error = Some(format!(
                    "{error} Live output is retained. Refresh to read saved history."
                ));
                return;
            }
        };
        let live = s
            .messages
            .iter()
            .find(|m| m.id == "live-assistant")
            .cloned();
        let generation_id = self
            .live_timeline
            .as_ref()
            .and_then(|t| t["generationId"].as_str());
        let already_saved = generation_id.is_some_and(|id| {
            chat.messages.iter().any(|m| {
                m.role == "assistant"
                    && m.timeline.as_ref().and_then(|t| t["generationId"].as_str()) == Some(id)
            })
        });
        let current_saved = already_saved || self.terminal_message_id.as_ref().is_some_and(|id|
            chat.messages.iter().any(|m| m.role == "assistant" && &m.id == id));
        let mut visible = chat.clone();
        if !terminal {
            // A saved reply can race ahead of queued SSE tokens. Until terminal,
            // one live projection owns this generation; don't mount its saved twin.
            visible.messages.retain(|m| {
                m.role != "assistant"
                    || (self.history_baseline.contains(&m.id)
                        && !generation_id.is_some_and(|id| {
                            m.timeline.as_ref().and_then(|t| t["generationId"].as_str()) == Some(id)
                        }))
            });
        }
        if terminal && (current_saved || live.is_none()) {
            s.error = None;
        }
        apply_saved_history(s, &visible);
        if !terminal || !current_saved {
            if let Some(live) = live {
                s.messages.push(live);
                if terminal {
                    s.run_state_pending = true;
                    s.error = Some("The saved conversation does not yet contain this reply. Live output is retained. Refresh to check saved history, or start a new chat.".into());
                }
            }
        }
        if terminal && (current_saved || !s.messages.iter().any(|m| m.id == "live-assistant")) {
            s.run_state_pending = false;
        }
        if let Some(row) = s.chats.iter_mut().find(|row| row.id == chat.id) {
            row.title = chat.title;
        }
    }

    pub(super) fn observation_closed(&mut self, s: &mut UiState, result: Result<(), String>) {
        if self.run_ended {
            return;
        }
        match result {
            Ok(()) if self.target.is_none() => {
                s.run_state_pending = false;
                s.status = "Ready".into();
            }
            result => {
                s.run_state_pending = true;
                s.status = "Refresh to check active work".into();
                s.error = Some(result.err().unwrap_or_else(|| "Live updates ended before settlement. Refresh to reconnect; no message was resent.".into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ready() -> (Controller, UiState) {
        let mut c = Controller::new(Arc::new(|| {}));
        c.target = Some(Target::Run("run".into()));
        c.history_generation = 7;
        let mut s = UiState::default();
        s.connected = true;
        s.host_mode = Some(HostMode::Remote);
        s.selected_chat = Some("chat".into());
        s.selected_workspace = Some("workspace".into());
        s.selected_model = Some("model".into());
        s.draft.replace_text("Next question");
        (c, s)
    }

    fn chat(text: &str) -> Chat {
        serde_json::from_value(
            json!({"id":"chat","workspaceId":"workspace","title":"Saved title",
            "providerId":null,"modelId":null,"revision":"r2","messages":[
            {"id":"saved","role":"assistant","text":text}]}),
        )
        .unwrap()
    }

    #[test]
    fn checkpoint_replaces_prefix_then_new_text_appends_once() {
        let mut s = UiState::default();
        apply_wire(&mut s, "text_delta", &json!({"text":"obsolete"}));
        apply_wire(
            &mut s,
            "snapshot",
            &json!({"reason":"gap", "state":"working",
            "replyText":"Already generated 🙂", "replyReasoning":"Considering", "approvals":[]}),
        );
        apply_wire(&mut s, "text_delta", &json!({"text":" and continued"}));
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].text, "Already generated 🙂 and continued");
        assert!(s.messages[0].streaming);
        assert!(
            s.error.is_none(),
            "a complete checkpoint is not lost history"
        );
    }

    #[test]
    fn reset_discards_previous_generation_and_preserves_saved_messages() {
        let mut s = UiState::default();
        s.messages.push(MessageRow {
            id: "saved".into(),
            role: "user".into(),
            text: "Question".into(),
            streaming: false,
        });
        apply_wire(&mut s, "text_delta", &json!({"text":"old generation"}));
        apply_wire(&mut s, "snapshot", &json!({"reason":"reset"}));
        apply_wire(&mut s, "text_delta", &json!({"text":"new generation"}));
        assert_eq!(
            s.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["Question", "new generation"]
        );
    }

    #[test]
    fn history_read_keeps_tokens_received_after_the_read_started() {
        let (mut c, mut s) = ready();
        c.update(&mut s, Update::History(chat("Earlier reply")));
        apply_wire(&mut s, "text_delta", &json!({"text":"Prefix"}));
        apply_wire(&mut s, "text_delta", &json!({"text":" and newer tokens"}));
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            false,
            Ok(chat("Earlier reply")),
        );
        assert_eq!(
            s.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["Earlier reply", "Prefix and newer tokens"]
        );
        assert!(s.busy);
    }

    #[test]
    fn late_gap_read_cannot_replace_terminal_history_or_another_chat() {
        let (mut c, mut s) = ready();
        c.run_ended = true;
        c.history_generation = 8;
        c.adopt_history(
            &mut s,
            8,
            Target::Run("run".into()),
            true,
            Ok(chat("Final saved reply")),
        );
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            false,
            Ok(chat("Old reply")),
        );
        assert_eq!(s.messages[0].text, "Final saved reply");
        s.selected_chat = Some("another-chat".into());
        c.adopt_history(
            &mut s,
            8,
            Target::Run("run".into()),
            true,
            Ok(chat("Wrong chat")),
        );
        assert_eq!(s.messages[0].text, "Final saved reply");
        assert!(s.error.is_some());
    }

    #[test]
    fn terminal_failure_keeps_readable_reply_then_authoritative_save_replaces_it() {
        let (mut c, mut s) = ready();
        apply_wire(&mut s, "text_delta", &json!({"text":"Readable reply"}));
        apply_wire(&mut s, "done", &json!({"messageId":"saved"}));
        c.retain_checkpoint("done", &json!({"messageId":"saved"}));
        c.run_ended = true;
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            true,
            Err("Offline".into()),
        );
        assert_eq!(s.messages[0].text, "Readable reply");
        assert!(!s.can_send());
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            true,
            Ok(chat("Authoritative reply")),
        );
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].id, "saved");
        assert_eq!(s.messages[0].text, "Authoritative reply");
        assert!(s.can_send());
    }

    #[test]
    fn no_run_releases_send_but_unknown_or_interrupted_run_does_not() {
        let (mut c, mut s) = ready();
        c.target = None;
        s.run_state_pending = true;
        assert!(!s.can_send());
        c.observation_closed(&mut s, Err("Offline".into()));
        assert!(!s.can_send());
        c.observation_closed(&mut s, Ok(()));
        assert!(s.can_send());
        c.target = Some(Target::Run("run".into()));
        c.observation_closed(&mut s, Ok(()));
        assert!(!s.can_send());
        assert_eq!(c.target, Some(Target::Run("run".into())));
    }

    #[test]
    fn foreign_run_and_stale_navigation_cannot_mutate_live_reply() {
        let (mut c, mut s) = ready();
        c.update(
            &mut s,
            Update::Wire(
                Target::Run("foreign".into()),
                "text_delta".into(),
                json!({"text":"foreign"}),
            ),
        );
        assert!(s.messages.is_empty());
        assert!(!c.receive(
            &mut s,
            Envelope {
                epoch: c.epoch,
                navigation: Some(c.navigation + 1),
                update: Update::Wire(
                    Target::Run("run".into()),
                    "text_delta".into(),
                    json!({"text":"stale"})
                )
            }
        ));
        assert!(s.messages.is_empty());
        c.run_ended = true;
        c.update(
            &mut s,
            Update::Wire(
                Target::Run("run".into()),
                "text_delta".into(),
                json!({"text":"after end"}),
            ),
        );
        assert!(s.messages.is_empty());
    }

    #[test]
    fn successful_terminal_read_without_the_current_reply_keeps_unsaved_output() {
        let (mut c, mut s) = ready();
        c.update(&mut s, Update::History(chat("Earlier saved reply")));
        apply_wire(
            &mut s,
            "text_delta",
            &json!({"text":"Reply whose persistence failed"}),
        );
        c.run_ended = true;
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            true,
            Ok(chat("Earlier saved reply")),
        );
        assert_eq!(
            s.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["Earlier saved reply", "Reply whose persistence failed"]
        );
        assert!(s.error.as_deref().is_some_and(|e| e.contains("not yet")));
    }

    #[test]
    fn saved_current_reply_does_not_duplicate_queued_tokens_before_terminal() {
        for with_timeline in [false, true] {
            let (mut c, mut s) = ready();
            c.update(&mut s, Update::History(chat("Earlier saved reply")));
            if with_timeline {
                c.retain_checkpoint(
                    "snapshot",
                    &json!({"timeline":{"version":3,"generationId":"current","steps":[]}}),
                );
            }
            apply_wire(&mut s, "text_delta", &json!({"text":"Current prefix"}));
            let mut saved = chat("Earlier saved reply");
            saved.messages.push(remote::Message {
                id: "current-reply".into(),
                role: "assistant".into(),
                text: "Current prefix plus suffix".into(),
                timeline: with_timeline
                    .then(|| json!({"version":3,"generationId":"current","steps":[]})),
            });
            c.adopt_history(
                &mut s,
                7,
                Target::Run("run".into()),
                false,
                Ok(saved.clone()),
            );
            apply_wire(&mut s, "text_delta", &json!({"text":" plus suffix"}));
            assert_eq!(
                s.messages
                    .iter()
                    .map(|m| m.text.as_str())
                    .collect::<Vec<_>>(),
                ["Earlier saved reply", "Current prefix plus suffix"]
            );
            c.run_ended = true;
            c.retain_checkpoint("done", &json!({"messageId":"current-reply"}));
            c.adopt_history(&mut s, 7, Target::Run("run".into()), true, Ok(saved));
            assert_eq!(s.messages.len(), 2);
            assert_eq!(s.messages[1].id, "current-reply");
        }
    }

    #[test]
    fn legitimate_no_output_terminal_accepts_history_without_an_invented_reply() {
        let (mut c, mut s) = ready();
        c.update(&mut s, Update::History(chat("Earlier saved reply")));
        c.run_ended = true;
        s.run_state_pending = true;
        c.adopt_history(
            &mut s,
            7,
            Target::Run("run".into()),
            true,
            Ok(chat("Earlier saved reply")),
        );
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].id, "saved");
        assert!(!s.run_state_pending);
        assert!(s.error.is_none());
    }

    #[test]
    fn refresh_of_an_unsaved_terminal_does_not_clear_readable_output_or_owner() {
        let (mut c, mut s) = ready();
        apply_wire(&mut s, "text_delta", &json!({"text":"Unsaved reply"}));
        apply_wire(&mut s, "error", &json!({"message":"Persistence failed"}));
        c.run_ended = true;
        s.run_state_pending = true;
        let navigation = c.navigation;
        c.action(&mut s, UiAction::Refresh);
        assert_eq!(c.navigation, navigation);
        assert_eq!(s.messages[0].text, "Unsaved reply");
        assert!(s.loading);
        assert_eq!(c.target, Some(Target::Run("run".into())));
    }

    #[test]
    fn retained_completed_run_matches_done_message_already_in_initial_history() {
        let (mut c, mut s) = ready();
        c.update(&mut s, Update::History(chat("Saved plain reply")));
        c.update(&mut s, Update::Wire(Target::Run("run".into()), "text_delta".into(), json!({"text":"Saved plain reply"})));
        c.update(&mut s, Update::Wire(Target::Run("run".into()), "done".into(), json!({"messageId":"saved"})));
        let generation = c.history_generation;
        c.adopt_history(&mut s, generation, Target::Run("run".into()), true, Ok(chat("Saved plain reply")));
        assert_eq!(s.messages.len(),1);
        assert_eq!(s.messages[0].id,"saved");
        assert!(!s.run_state_pending);
        assert!(s.can_send());
    }

    #[test]
    fn a_later_generations_saved_reply_cannot_settle_an_earlier_unsaved_reply() {
        let (mut c, mut s) = ready();
        c.update(&mut s, Update::History(chat("Earlier saved reply")));
        c.retain_checkpoint("timeline", &json!({"timeline":{"version":3,"generationId":"A","steps":[]}}));
        apply_wire(&mut s,"text_delta",&json!({"text":"Unsaved A"}));
        apply_wire(&mut s,"error",&json!({"message":"Persistence failed"}));
        c.run_ended = true;
        let mut saved=chat("Earlier saved reply");
        saved.messages.push(remote::Message {id:"later-B".into(),role:"assistant".into(),text:"Saved B".into(),timeline:Some(json!({"version":3,"generationId":"B","steps":[]}))});
        c.adopt_history(&mut s,7,Target::Run("run".into()),true,Ok(saved));
        assert_eq!(s.messages.iter().map(|m|m.text.as_str()).collect::<Vec<_>>(),["Earlier saved reply","Saved B","Unsaved A"]);
        assert!(!s.can_send());
    }
}
