//! How the news of a background helper reaches its chat, and when it may wake it.

use aiden_subagents::background_runtime::BoxFuture;

use super::{DesktopSubagentRuntime, existing_host};

/// TS `backgroundSubagentNoticesMain`'s `post: noticeDelivery.post(post)`: a coalesced
/// completion notice goes through the desktop's one notice delivery (`github_pr`, TS
/// `NoticeDelivery`): held while the chat's answer runs, an idle chat woken (at most six times an
/// hour) when the notice may wake it, otherwise recorded in the transcript.
pub(super) struct DesktopSubagentNoticePoster {
    pub(super) ui: crate::app::UiSender,
}

/// How long a notice waits for the window to take it (TS `noticeDelivery.post` resolves when
/// the window has delivered, queued, recorded or dropped it).
const SUBAGENT_NOTICE_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

impl aiden_subagents::background_runtime::NoticePoster for DesktopSubagentNoticePoster {
    fn post<'a>(
        &'a self,
        payload: aiden_subagents::background_runtime::SubagentNoticePayload,
    ) -> BoxFuture<'a, aiden_subagents::background_runtime::NoticePostOutcome> {
        use aiden_github::follow_through::{AgentNoticeOutcome, AgentNoticeSource, AgentNoticeTone, agent_notice};
        use aiden_subagents::background_runtime::NoticePostOutcome;
        let ui = self.ui.clone();
        Box::pin(async move {
            let tone = match payload.tone.as_str() {
                "success" => AgentNoticeTone::Success,
                "failure" => AgentNoticeTone::Failure,
                _ => AgentNoticeTone::Info,
            };
            let Ok(notice) =
                agent_notice(AgentNoticeSource::Subagent, tone, &payload.title, &payload.summary, payload.outside)
            else {
                return NoticePostOutcome::Dropped;
            };
            let (reply, answer) = std::sync::mpsc::channel();
            let sent = ui.try_send(crate::app::UiEvent::App(crate::app::AppEvent::GitHub(
                crate::github_pr::GitHubEvent::Notice {
                    chat_id: payload.chat_id.clone(),
                    notice,
                    text: payload.text,
                    wake: payload.wake,
                    reply,
                    on_the_way: None,
                },
            )));
            if !sent {
                return NoticePostOutcome::Dropped;
            }
            let outcome = tokio::task::spawn_blocking(move || answer.recv_timeout(SUBAGENT_NOTICE_REPLY_TIMEOUT))
                .await
                .ok()
                .and_then(Result::ok);
            match outcome {
                Some(AgentNoticeOutcome::Delivered) => NoticePostOutcome::Woke,
                Some(AgentNoticeOutcome::Queued | AgentNoticeOutcome::Recorded) => NoticePostOutcome::Recorded,
                Some(AgentNoticeOutcome::Dropped { .. }) | None => NoticePostOutcome::Dropped,
            }
        })
    }
}

impl DesktopSubagentRuntime {
    /// TS `quietChat`: this chat's background helpers stop waking it.
    pub(crate) fn quiet_chat(&self, chat_id: &str) {
        if let Some(host) = existing_host(self) {
            host.notices.quiet_chat(chat_id);
        }
    }

    /// TS `resumeChat`: the person wrote in the chat again.
    pub(crate) fn resume_chat(&self, chat_id: &str) {
        if let Some(host) = existing_host(self) {
            host.notices.resume_chat(chat_id);
        }
    }
}
