//! The durable `ask_user_question` tool for Bot turns (`bot-question-tool.ts`).

use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_composer_core::ask_user_question::{
    ASK_USER_QUESTION_TOOL_NAME, format_ask_user_question_answers, parse_ask_user_questions,
    summarize_ask_user_question_response,
};
use aiden_json::Object;
use serde_json::{Value, json};

use crate::bot_questions::BotQuestions;
use crate::error::random_uuid;
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, details_result, to_aiden};

/// `BOT_QUESTION_MEMO`.
pub const BOT_QUESTION_MEMO: &str = "aiden.question";

const DESCRIPTION: &str = "Ask the person 1-4 concise structured questions when a material choice cannot be inferred safely. \
     Each question needs 2-5 distinct options with short labels and useful descriptions. The app shows them as \
     quick replies and adds a custom answer and Skip automatically, so do not add Other or a skip option. \
     If you recommend an option, list it first and end its label with \"(Recommended)\"; the app preselects it \
     (in a multi-select, mark each option you recommend). The marker counts toward the 60-character label limit. \
     The answer comes back as this tool's result; wait for it and do not guess.";

fn parameters_schema() -> Value {
    let option = json!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "minLength": 1, "maxLength": 60 },
            "description": { "type": "string", "minLength": 1, "maxLength": 2000 },
        },
        "required": ["label", "description"],
        "additionalProperties": false,
    });
    let question = json!({
        "type": "object",
        "properties": {
            "question": { "type": "string", "minLength": 1, "maxLength": 1000 },
            "header": { "type": "string", "minLength": 1, "maxLength": 16 },
            "options": { "type": "array", "items": option, "minItems": 2, "maxItems": 5 },
            "multiSelect": { "type": "boolean", "default": false },
        },
        "required": ["question", "header", "options"],
        "additionalProperties": false,
    });
    json!({
        "type": "object",
        "properties": {
            "questions": { "type": "array", "items": question, "minItems": 1, "maxItems": 4 },
        },
        "required": ["questions"],
        "additionalProperties": false,
    })
}

/// `formatAskUserQuestionResponse` (main's extension copy).
pub fn format_ask_user_question_response_text(
    questions: &[aiden_composer_core::ask_user_question::AskUserQuestion],
    response: &aiden_composer_core::ask_user_question::AskUserQuestionResponse,
) -> String {
    if response.timed_out {
        return "No answer was received before the question expired. Proceed with your best judgement, using any default you stated in the question. Say which assumption you made so the user can correct it. Do not ask the same question again; the user may still send their answer as a follow-up message.".to_owned();
    }
    if response.cancelled {
        return "The user closed the questionnaire without answering. Do not repeat it immediately; continue only if the task can proceed safely, otherwise ask in chat.".to_owned();
    }
    format_ask_user_question_answers(questions, &response.answers)
}

struct SchemaTool {
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for SchemaTool {
    fn name(&self) -> &str {
        ASK_USER_QUESTION_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Ask User Question"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure("A question needs the Bot's conversation.".to_owned()))
    }
}

struct BoundQuestionTool {
    bot_id: String,
    questions: BotQuestions,
    call: BotToolCall,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundQuestionTool {
    fn name(&self) -> &str {
        ASK_USER_QUESTION_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Ask User Question"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let raw = arguments_to_serde(&arguments);
        validate_tool_arguments(ASK_USER_QUESTION_TOOL_NAME, &self.parameters, &arguments, None)
            .map_err(ToolFailure)?;
        let questions_value = raw.get("questions").cloned().unwrap_or(Value::Null);
        let Some(parsed) = parse_ask_user_questions(&to_aiden(&questions_value)) else {
            return Err(ToolFailure(
                "The questions are invalid: each needs 2-5 distinct options and a unique question.".to_owned(),
            ));
        };
        let memo = self
            .call
            .memo_value(BOT_QUESTION_MEMO, json!({ "waitId": random_uuid() }))
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let wait_id = memo
            .get("waitId")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolFailure("The question wait id is unavailable.".to_owned()))?
            .to_owned();
        let response = self
            .questions
            .request(crate::bot_questions::BotQuestionRequest {
                bot_id: self.bot_id.clone(),
                wait_id,
                tool_call_id: self.call.call_id.clone(),
                questions: parsed.clone(),
                signal: Some(self.call.signal.clone()),
            })
            .await
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let text = format_ask_user_question_response_text(&parsed, &response);
        let answer_text = summarize_ask_user_question_response(&parsed, response.cancelled, &response.answers);
        Ok(details_result(text, json!({ "answerText": answer_text })))
    }
}

/// `botQuestionCandidate`.
pub fn bot_question_candidate(bot_id: &str, questions: &BotQuestions) -> BotToolCandidate {
    let parameters = to_aiden(&parameters_schema());
    let schema: Arc<dyn AgentTool> = Arc::new(SchemaTool { parameters: parameters.clone() });
    let questions = questions.clone();
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(schema, Some(BotToolReplay::Safe), move |call| {
        Arc::new(BoundQuestionTool {
            bot_id: bot_id.clone(),
            questions: questions.clone(),
            call,
            parameters: parameters.clone(),
        })
    })
    .interactive()
}
