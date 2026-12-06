//! The host's step-recap parsers. TS `aiden-remote-chats.ts` and `aiden-remote-streams.ts` parse
//! stored and live timelines with the real `parseAskUserQuestionRecap` and `parseWebExtractRecap`
//! (`renderer/shared/ask-user-question.ts`, `renderer/shared/web-extract.ts`), so a timeline that
//! carries a questionnaire or web-extract recap projects instead of failing.

use aiden_generation_core::recaps::StepRecaps;
use aiden_json::Value;

/// The questionnaire and web-extract recap parsers the Remote host projects timelines with.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostRecaps;

impl StepRecaps for HostRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        aiden_composer_core::ask_user_question::parse_ask_user_question_recap(value).map(|recap| recap.to_value())
    }

    fn extraction(&self, value: &Value) -> Option<Value> {
        aiden_tools::web_extract::parse_web_extract_recap(value)
    }
}
