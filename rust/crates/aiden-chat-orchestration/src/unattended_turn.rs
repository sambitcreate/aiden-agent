//! What an unattended turn's generation options change (`llm-client.ts` `options.unattended` and
//! `options.allowMcpTools`, as `UNATTENDED_FOLLOW_UP_GENERATION` in
//! `main/services/follow-through/notice-delivery.ts` passes them).
//!
//! An unattended follow-up has nobody to approve or watch:
//! - its approvals and questions settle at once as unavailable (`approvals.detachStream(streamId)`,
//!   `questionnaires.detachStream(streamId)`), so no card waits and none is recorded for the Inbox
//!   (`promptsUnattended`);
//! - it declares the chat's tools (the cached prefix holds) and refuses, before any access check,
//!   approval or execution, what needs a person or the chat's window (`chatTurnToolRefusal` with
//!   an unattended, windowless audience, then `chatTurnArgsToolRefusal`): Computer Use, form fill,
//!   hooks, questions, the to-do list, the advisor, window-only tools, subagent launches and new
//!   check-backs;
//! - with `allowMcpTools: false` it connects none of the chat's MCP servers
//!   (`assembleAgentTools`: `ctx.allowMcpTools !== false` gates `configuredMcpTools`), shows the
//!   `mcp_servers` section the chat's last connected generation journaled, and a note after its
//!   prompt says those servers cannot be reached (`connectorsWithheld`).

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use aiden_extensions::chat_turn_tool_policy::{
    ChatToolSurface, ChatTurnAudience, ChatTurnAudienceOptions, ChatTurnAudienceParams, ChatTurnOwnerScope,
    TurnToolRefusal, chat_turn_args_tool_refusal, chat_turn_audience_for, chat_turn_tool_refusal,
    first_turn_tool_refusal, refused_for_want_of_window, windowless_chat_turn,
};
use aiden_json::{Object, Value};

/// The unattended facts one turn's start options carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnattendedTurn {
    /// `options.unattended === true`.
    pub unattended: bool,
    /// `options.allowMcpTools === false`: the turn connects no MCP server.
    pub mcp_withheld: bool,
    /// `options.usageSource` (`undefined` means `"chat"`).
    pub usage_source: Option<String>,
    /// `options.interactionSurface`.
    pub interaction_surface: Option<String>,
    /// A Bot's turn (`botId`).
    pub bot: bool,
    /// The attended Assistant (`mode: "assistant"`).
    pub assistant: bool,
    /// `options.goalRound`: a round of a goal the person started.
    pub goal_round: bool,
    /// `options.leadChatTurn`: a lead chat sent this turn into a chat it started.
    pub lead_chat_turn: bool,
    /// `options.scheduledRun`: a scheduled task's run.
    pub scheduled_run: bool,
    /// `options.workflowResumeGrant`: the one workflow this resume turn may resume.
    pub workflow_resume_grant: Option<String>,
    /// The person asked in Quick Chat, an auxiliary window (`isAuxiliaryWindow`).
    pub quick_chat: bool,
    /// The turn an earlier run owed the chat (`startOwedTurn`): no window or device owns it.
    pub owed: bool,
    /// `screenedPromptAnswersPerson(...)`: an owed turn for a message the person wrote.
    pub answers_person: bool,
    /// A goal round that started without its chat's window (`attendedTurnOwner`): attended, its
    /// cards wait for the person, but no window on this computer owns it.
    pub off_screen: bool,
    /// `options.excludeToolNames`: tools this turn never declares.
    pub excluded_tool_names: BTreeSet<String>,
}

impl UnattendedTurn {
    /// Reads the turn's start options (`StartTurnParams.extra`).
    pub fn of(extra: &Object) -> Self {
        Self {
            unattended: extra.get("unattended").and_then(Value::as_bool) == Some(true),
            mcp_withheld: extra.get("allowMcpTools").and_then(Value::as_bool) == Some(false),
            usage_source: extra.get("usageSource").and_then(Value::as_str).map(str::to_owned),
            interaction_surface: extra.get("interactionSurface").and_then(Value::as_str).map(str::to_owned),
            bot: extra.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty()),
            assistant: extra.get("mode").and_then(Value::as_str) == Some("assistant"),
            goal_round: extra.get("goalRound").and_then(Value::as_bool) == Some(true),
            lead_chat_turn: extra.get("leadChatTurn").and_then(Value::as_bool) == Some(true),
            scheduled_run: extra.get("scheduledRun").and_then(Value::as_bool) == Some(true),
            workflow_resume_grant: extra
                .get("workflowResumeGrant")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            quick_chat: extra.get("quickChat").and_then(Value::as_bool) == Some(true),
            owed: extra.get("owedTurn").and_then(Value::as_bool) == Some(true),
            answers_person: extra.get("answersPerson").and_then(Value::as_bool) == Some(true),
            off_screen: extra.get("offScreen").and_then(Value::as_bool) == Some(true),
            excluded_tool_names: extra
                .get("excludeToolNames")
                .and_then(Value::as_array)
                .map(|names| names.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        }
    }

    /// `aidenStartedTurn(chatTurnAudience(options))`: Aiden, not the person, started this turn.
    pub fn aiden_started(&self) -> bool {
        aiden_extensions::chat_turn_tool_policy::aiden_started_turn(&self.audience())
    }

    /// `chatTurnAudience(options)`: who and what this one turn serves, from its start options.
    pub fn audience(&self) -> ChatTurnAudience {
        chat_turn_audience_for(
            &ChatTurnAudienceOptions {
                unattended: self.unattended,
                windowless: self.windowless(),
                answers_person: self.answers_person,
                goal_round: self.goal_round,
                lead_chat_turn: self.lead_chat_turn,
                scheduled_run: self.scheduled_run,
                workflow_resume_grant: self.workflow_resume_grant.clone(),
                ..ChatTurnAudienceOptions::default()
            },
            &ChatTurnAudienceParams::default(),
        )
    }

    /// `options.excludeToolNames?.has(name)`.
    pub fn excludes(&self, name: &str) -> bool {
        self.excluded_tool_names.contains(name)
    }

    /// `connectorsWithheld: !preparedBotContext && options.unattended === true &&
    /// options.allowMcpTools === false`.
    pub fn connectors_withheld(&self) -> bool {
        !self.bot && self.unattended && self.mcp_withheld
    }

    /// `windowlessChatTurn(ownerScope)` for this turn's owner: an unattended owner
    /// (`createUnattendedOwner`), an owed turn's and that of a goal round off screen
    /// (`attendedTurnOwner`) are neither a window nor a paired device.
    pub fn windowless(&self) -> bool {
        (self.unattended || self.owed || self.off_screen)
            && windowless_chat_turn(&ChatTurnOwnerScope {
                window: false,
                remote: false,
                usage_source: Some(self.usage_source.clone().unwrap_or_else(|| "chat".to_owned())),
                interaction_surface: self.interaction_surface.clone(),
                assistant_mode: self.assistant,
                bot_bound: self.bot,
            })
    }

    /// The turn's refusal (`firstTurnToolRefusal([chatTurnToolRefusal(surface, audience),
    /// chatTurnArgsToolRefusal(audience)])`), or `None` for a turn a person attends.
    /// `window_only_tool_names` are the window-dependent tools the turn declared from its runtime
    /// sources (the browser, Aiden's settings tools); a windowless turn refuses their calls.
    /// A turn Aiden started without being unattended (a goal round, a lead chat's send, a
    /// scheduled run) gets the same refusal for its audience, so a round cannot start chats or
    /// chain check-backs. So does an owed turn, whose calls no window can serve.
    pub fn refusal(&self, window_only_tool_names: BTreeSet<String>) -> Option<TurnToolRefusal> {
        if !self.unattended && !self.owed && !self.goal_round && !self.lead_chat_turn && !self.scheduled_run {
            return None;
        }
        let surface = ChatToolSurface {
            usage_source: Some(self.usage_source.clone().unwrap_or_else(|| "chat".to_owned())),
            interaction_surface: self.interaction_surface.clone(),
            bot: self.bot,
            assistant: self.assistant,
            ..ChatToolSurface::default()
        };
        let windowless = self.windowless();
        let mut audience = self.audience();
        if windowless {
            audience.window_only_tool_names = Some(Arc::new(RwLock::new(window_only_tool_names)));
        }
        Some(first_turn_tool_refusal(Arc::new(RwLock::new(vec![
            chat_turn_tool_refusal(surface, audience.clone()),
            chat_turn_args_tool_refusal(audience),
        ]))))
    }

    /// [`Self::refusal`] for the turn of `chat_id`. A goal round off screen that asks for a tool
    /// only the chat's window can run tells its goal (`goalTurnHooks().windowToolRefused`), so the
    /// goal bar offers Continue here.
    pub fn refusal_in(&self, chat_id: &str, window_only_tool_names: BTreeSet<String>) -> Option<TurnToolRefusal> {
        let refuse = self.refusal(window_only_tool_names.clone())?;
        if !self.goal_round || !self.windowless() {
            return Some(refuse);
        }
        let mut audience = self.audience();
        audience.window_only_tool_names = Some(Arc::new(RwLock::new(window_only_tool_names)));
        let chat_id = chat_id.to_owned();
        Some(Arc::new(move |name, args| {
            let reason = refuse(name, args)?;
            if refused_for_want_of_window(&audience, name) {
                aiden_goals::goal_turn_hooks().window_tool_refused(&chat_id);
            }
            Some(reason)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    fn follow_up() -> Object {
        // `UNATTENDED_FOLLOW_UP_GENERATION`.
        let mut extra = Object::new();
        extra.insert("usageSource", "chat".into());
        extra.insert("unattended", Value::Bool(true));
        extra.insert("allowMcpTools", Value::Bool(false));
        extra
    }

    #[test]
    fn an_attended_turn_has_no_refusal_and_keeps_its_connectors() {
        let turn = UnattendedTurn::of(&Object::new());
        assert!(turn.refusal(BTreeSet::new()).is_none());
        assert!(!turn.connectors_withheld());
        assert!(!turn.windowless());
    }

    #[test]
    fn a_follow_up_refuses_what_needs_a_person_or_its_window() {
        let turn = UnattendedTurn::of(&follow_up());
        assert!(turn.connectors_withheld() && turn.windowless());
        let refuse = turn.refusal(BTreeSet::from(["browser".to_owned()])).expect("refusal");
        for name in ["hooks", "computer_use", "form_fill", "ask_user_question", "todo", "advisor", "browser"] {
            let reason = refuse(name, &json!({})).unwrap_or_default();
            assert!(reason.contains("not available in this turn"), "{name}: {reason}");
        }
        assert!(refuse("subagent", &json!({})).unwrap_or_default().contains("cannot launch"));
        assert_eq!(refuse("subagent", &json!({ "action": "status" })), None);
        assert_eq!(refuse("read_file", &json!({})), None);
    }

    #[test]
    fn a_workflow_resume_turn_may_only_resume_its_granted_workflow() {
        // `workflowResumeGeneration(workflowId)`.
        let mut extra = follow_up();
        extra.insert("workflowResumeGrant", "wf-1".into());
        let turn = UnattendedTurn::of(&extra);
        assert_eq!(turn.audience().workflow_resume_grant.as_deref(), Some("wf-1"));
        let refuse = turn.refusal(BTreeSet::new()).expect("refusal");
        assert_eq!(refuse("subagent", &json!({ "action": "resume_workflow", "workflowId": "wf-1" })), None);
        for args in [
            json!({ "action": "resume_workflow", "workflowId": "wf-2" }),
            json!({ "action": "run_workflow", "script": "x" }),
            json!({ "action": "run_pipeline" }),
            json!({ "tasks": [{ "prompt": "go" }] }),
        ] {
            assert!(refuse("subagent", &args).is_some(), "{args:?}");
        }
        assert!(refuse("computer_use", &json!({})).is_some());
    }

    #[test]
    fn aiden_started_turns_refuse_what_only_the_person_may_start() {
        for key in ["goalRound", "leadChatTurn", "scheduledRun"] {
            let mut extra = Object::new();
            extra.insert(key, Value::Bool(true));
            let turn = UnattendedTurn::of(&extra);
            assert!(turn.aiden_started(), "{key}");
            let refuse = turn.refusal(BTreeSet::new()).expect("refusal");
            assert!(refuse("child_chats", &json!({ "action": "start" })).is_some(), "{key}");
            assert_eq!(refuse("child_chats", &json!({ "action": "list" })), None, "{key}");
            assert!(refuse("check_back", &json!({ "action": "set" })).is_some(), "{key}");
            assert_eq!(refuse("read_file", &json!({})), None, "{key}");
        }
        assert!(!UnattendedTurn::of(&Object::new()).aiden_started());
    }

    #[test]
    fn an_owed_turn_has_no_window_and_is_the_persons_only_for_their_own_message() {
        let turn = |answers_person| {
            let extra = crate::service::owed_turn_extra("m-1", None, answers_person);
            assert!(aiden_hooks_screened(&extra));
            UnattendedTurn::of(&extra)
        };
        let (own, notice) = (turn(true), turn(false));
        assert!(own.windowless() && notice.windowless());
        assert!(!own.aiden_started() && notice.aiden_started());
        for (turn, sets_check_back) in [(&own, true), (&notice, false)] {
            let refuse = turn.refusal(BTreeSet::from(["browser".to_owned()])).expect("refusal");
            assert!(refuse("browser", &json!({})).is_some() && refuse("computer_use", &json!({})).is_some());
            assert_eq!(refuse("check_back", &json!({ "action": "set" })).is_none(), sets_check_back);
            assert_eq!(refuse("read_file", &json!({})), None);
        }
    }

    fn aiden_hooks_screened(extra: &Object) -> bool {
        extra.get("screenedPrompt").and_then(|prompt| prompt.get("messageId")).is_some()
    }

    #[test]
    fn a_goal_round_is_windowless_only_when_it_started_off_screen() {
        let mut extra = Object::new();
        extra.insert("goalRound", Value::Bool(true));
        let on_screen = UnattendedTurn::of(&extra);
        assert!(!on_screen.windowless());
        let names = || BTreeSet::from(["browser".to_owned()]);
        let refuse = on_screen.refusal_in("chat", names()).expect("refusal");
        assert_eq!(refuse("computer_use", &json!({})), None);
        assert_eq!(refuse("browser", &json!({})), None);

        extra.insert("offScreen", Value::Bool(true));
        let off_screen = UnattendedTurn::of(&extra);
        assert!(off_screen.windowless());
        let refuse = off_screen.refusal_in("chat", names()).expect("refusal");
        for name in ["computer_use", "form_fill", "browser"] {
            let reason = refuse(name, &json!({})).unwrap_or_default();
            assert!(reason.contains("not available in this round"), "{name}: {reason}");
        }
        assert_eq!(refuse("read_file", &json!({})), None);
    }

    #[test]
    fn excluded_tool_names_are_read_from_the_start_options() {
        let mut extra = Object::new();
        extra.insert("excludeToolNames", json!(["child_chats"]));
        let turn = UnattendedTurn::of(&extra);
        assert!(turn.excludes("child_chats"));
        assert!(!turn.excludes("read_file"));
    }
}
