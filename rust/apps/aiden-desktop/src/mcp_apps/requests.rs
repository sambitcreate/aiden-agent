//! What the transcript's app frames ask of this computer (`main/handlers/mcp-apps.ts`), answered
//! back on the window through [`super::McpAppsEvent`].

use std::collections::VecDeque;
use std::future::Future;

use aiden_chat_orchestration::mcp_apps::McpAppToolCallOutcome;
use aiden_feature_transcript::mcp_app_frame::{
    FrameToolApproval, FrameToolOutcome, McpAppReply, McpAppRequest, deliver,
};
use aiden_mcp::download_quarantine::quarantine_downloaded_file;
use aiden_shared::mcp_apps::{JsonRpcId, McpAppDownloadFile, parse_mcp_app_download};
use rune::Tx;

use super::McpAppsEvent;
use crate::app::{App, AppEvent, UiEvent, UiSender};

const STARTING: &str = "Aiden is still starting. Try again in a moment.";
const NOT_EMBEDDED: &str = "The app's download is not an embedded file within the limit.";

fn tell(ui: &UiSender, event: McpAppsEvent) {
    ui.send(UiEvent::App(AppEvent::McpApps(event)));
}

/// Answers `work` on the app's runtime; [`STARTING`] while there is none.
fn answer<T: Send + 'static>(
    app: &App,
    chat_id: &str,
    work: impl Future<Output = Result<T, String>> + Send + 'static,
    reply: impl FnOnce(Result<T, String>) -> McpAppReply + Send + 'static,
) {
    let (ui, chat_id) = (app.services.ui.clone(), chat_id.to_owned());
    let send = move |result| tell(&ui, McpAppsEvent::Reply { chat_id, reply: Box::new(reply(result)) });
    match &app.services.background {
        Some(background) => drop(background.runtime.handle().spawn(async move { send(work.await) })),
        None => send(Err(STARTING.to_owned())),
    }
}

fn frame_outcome(outcome: McpAppToolCallOutcome) -> FrameToolOutcome {
    match outcome {
        McpAppToolCallOutcome::Result { result } => FrameToolOutcome::Result(result),
        McpAppToolCallOutcome::Refused { notice } => FrameToolOutcome::Refused(notice),
        McpAppToolCallOutcome::Approval { approval } => FrameToolOutcome::Approval(FrameToolApproval {
            approval_id: approval.approval_id,
            server_name: approval.server_name,
            tool: approval.tool,
            arguments: approval.arguments,
        }),
    }
}

/// `mcpAppsApi`: one frame's request in `chat_id`.
pub fn request(app: &mut App, chat_id: &str, request: McpAppRequest) {
    let Some(apps) = app.services.extensions.mcp_apps() else { return };
    let chat = chat_id.to_owned();
    match request {
        McpAppRequest::List => {
            // A chat's file holds its apps' documents, so it is never read on the window's thread.
            let ui = app.services.ui.clone();
            let list = move || {
                let reply = Box::new(McpAppReply::Listed(Ok(apps.list(&chat))));
                tell(&ui, McpAppsEvent::Reply { chat_id: chat, reply });
            };
            drop(std::thread::Builder::new().name("aiden-mcp-apps-list".to_owned()).spawn(list));
        }
        McpAppRequest::Open { app_id, session } => {
            let id = app_id.clone();
            let work = async move { apps.requests().open(&chat, &id).await };
            answer(app, chat_id, work, move |result| McpAppReply::Opened {
                app_id,
                session,
                result: result.map(|(src, view)| (src, Box::new(view))),
            });
        }
        McpAppRequest::CallTool { app_id, session, rpc_id, name, arguments } => {
            let id = app_id.clone();
            let work = async move { apps.requests().call_tool(&chat, &id, name, arguments).await };
            answer(app, chat_id, work, move |result| McpAppReply::Tool {
                app_id,
                session,
                rpc_id,
                confirmed: false,
                result: result.map(frame_outcome),
            });
        }
        McpAppRequest::ConfirmTool { app_id, session, rpc_id, approval_id } => {
            let id = app_id.clone();
            let work = async move { apps.requests().confirm_tool(&chat, &id, &approval_id).await };
            answer(app, chat_id, work, move |result| McpAppReply::Tool {
                app_id,
                session,
                rpc_id,
                confirmed: true,
                result: result.map(frame_outcome),
            });
        }
        McpAppRequest::DismissTool { app_id, approval_id } => {
            apps.requests().dismiss_tool(chat_id, &app_id, &approval_id);
        }
        McpAppRequest::ReadResource { app_id, session, rpc_id, uri } => {
            let id = app_id.clone();
            let work = async move { apps.requests().read_resource(&chat, &id, &uri).await };
            answer(app, chat_id, work, move |result| McpAppReply::Resource { app_id, session, rpc_id, result });
        }
        McpAppRequest::UpdateModelContext { app_id, session, rpc_ids, params } => {
            let id = app_id.clone();
            let work = async move { apps.requests().update_model_context(&chat, &id, &params).await };
            answer(app, chat_id, work, move |result| McpAppReply::ModelContext { app_id, session, rpc_ids, result });
        }
        McpAppRequest::Download { app_id, session, rpc_id, params } => {
            let save = Saving { chat_id: chat, app_id, session, rpc_id, files: VecDeque::new(), saved: 0 };
            save.step(app, move |save| {
                // Only an app that still exists in this chat.
                apps.store().get(&save.chat_id, &save.app_id)?;
                save.files = parse_mcp_app_download(&params).ok_or(NOT_EMBEDDED)?.into();
                Ok(())
            });
        }
    }
}

/// The files one app offered (`mcp:apps:download`), each saved where the person chose in a system
/// save panel. The panel needs the window; everything that reads or writes a file runs off its
/// thread, because the chat's apps and the files are megabytes and a chosen folder may be slow.
#[derive(Debug)]
pub struct Saving {
    chat_id: String,
    app_id: String,
    session: u64,
    rpc_id: JsonRpcId,
    files: VecDeque<McpAppDownloadFile>,
    saved: usize,
}

impl Saving {
    /// The app's answer, for the chat that asked.
    fn finished(self, result: Result<(), String>) -> (String, McpAppReply) {
        let (app_id, session, rpc_id) = (self.app_id, self.session, self.rpc_id);
        let result = result.map(|()| self.saved);
        (self.chat_id, McpAppReply::Downloaded { app_id, session, rpc_id, result })
    }

    /// Runs `work` off the window's thread, then offers the next file, or tells the app what failed.
    fn step(mut self, app: &App, work: impl FnOnce(&mut Self) -> Result<(), String> + Send + 'static) {
        let ui = app.services.ui.clone();
        let fail = |save: Self, ui: &UiSender, error: String| {
            let (chat_id, reply) = save.finished(Err(error));
            tell(ui, McpAppsEvent::Reply { chat_id, reply: Box::new(reply) });
        };
        let Some(background) = &app.services.background else { return fail(self, &ui, STARTING.to_owned()) };
        drop(background.runtime.handle().spawn_blocking(move || match work(&mut self) {
            Ok(()) => tell(&ui, McpAppsEvent::SaveNext(self)),
            Err(error) => fail(self, &ui, error),
        }));
    }
}

/// Asks where the next file goes, or answers the app when none is left.
pub fn save_next(app: &mut App, mut save: Saving, tx: &mut Tx) {
    let Some(file) = save.files.pop_front() else {
        let (chat_id, reply) = save.finished(Ok(()));
        return deliver(app, &chat_id, reply);
    };
    let options = rune::FileDialogOptions {
        title: "Save file from app".to_owned(),
        file_name: Some(file.name.clone()),
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |app: &mut App, chosen, tx: &mut Tx| match chosen {
        Ok(Some(path)) => save.step(app, move |save| {
            std::fs::write(&path, &file.bytes).map_err(|error| error.to_string())?;
            // Gatekeeper checks it before it opens, as for a browser download.
            quarantine_downloaded_file(&path);
            save.saved += 1;
            Ok(())
        }),
        Ok(None) => save_next(app, save, tx),
        Err(error) => {
            let (chat_id, reply) = save.finished(Err(error.to_string()));
            deliver(app, &chat_id, reply);
        }
    });
}
