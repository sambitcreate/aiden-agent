//! `McpAppFrame`'s state (`renderer/components/mcp-app-frame.tsx`): which apps a chat's finished
//! connector calls showed, which of them run, and what each running app waits on.
//!
//! Only an app that appeared while its chat was open, from a turn the person started, opens on its
//! own (never with inline visuals off); a stored one waits behind an **Open app** card. Everything
//! an app asks for (a tool Aiden's approval policy would ask about, a message, a link, full screen,
//! a download) waits on Aiden's own UI here, one ask at a time.
//!
//! The view (`crate::mcp_app_view`) draws from this state; [`sync`] mounts and unmounts frames the
//! way React mounts the component. What only the host can do goes out as an [`McpAppRequest`] and
//! comes back through [`deliver`]. The guest page itself is the host's, shared with inline visuals
//! ([`crate::host::TranscriptHost::html_guest_surface`]) under the owner key [`guest_owner`].

use std::collections::{BTreeMap, BTreeSet};

use aiden_browser::link_opener::OpenLinkOptions;
use aiden_genui_core::bridge::{GuestPromptDecision, GuestPromptInput, admit_guest_prompt};
use aiden_protocol::AgentStep;
use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_DEFAULT_HEIGHT, MCP_APP_IFRAME_SANDBOX, MCP_APP_REFUSED_TEXT, McpAppIndexEntryV1,
    McpAppToolInfo, McpAppViewV1, McpBotAppCall, clamp_mcp_app_height, mcp_app_host_context, mcp_bot_call_apps,
    parse_mcp_app_download,
};
use aiden_transcript_core::timeline::is_live_status;
use rune::Tx;
use serde_json::{Map, Value, json};

use crate::host::TranscriptHost;
use crate::html_frame::{HtmlGuestFrame, TAB_FOCUS_WINDOW_MS};
use crate::mcp_app_host::{McpAppHost, McpAppHostEffect};

/// `MCP_APP_ASK_ARM_MS`: how long an ask's confirming button stays off after it appears.
pub const ASK_ARM_MS: f64 = 1_000.0;
/// A width change smaller than this is not told to the app.
const WIDTH_STEP: f32 = 8.0;
const BUSY: &str = "Another request from this app is waiting for the person.";
const DECLINED: &str = "The person declined.";
const OWNER_PREFIX: &str = "mcp-app:";

/// The guest page owner of the app `app_id` (its engine tab and surface).
pub fn guest_owner(app_id: &str) -> String {
    format!("{OWNER_PREFIX}{app_id}")
}

/// The app a guest page owner names, when it is an app's.
pub fn app_id_of_owner(owner: &str) -> Option<&str> {
    owner.strip_prefix(OWNER_PREFIX)
}

/// The finished connector calls an open chat shows.
#[derive(Clone, Debug, PartialEq)]
pub enum McpAppCalls {
    /// `(generation id, tool call id)` of each call.
    Turns(Vec<(String, String)>),
    /// A Bot's calls with the window each one's app was taken in: its transcript has no
    /// generation ids.
    Bot(Vec<McpBotAppCall>),
}

/// One chat on screen (`McpAppsTranscriptProvider`).
#[derive(Clone, Debug, PartialEq)]
pub struct McpAppChat {
    pub chat_id: String,
    /// `onPrompt` is set: a confirmed message can be sent here.
    pub accepts_messages: bool,
    /// A reply runs, so a confirmed message is drafted instead.
    pub follow_up_busy: bool,
    /// The calls on screen; `None` reads them from the transcript's own messages.
    pub calls: Option<McpAppCalls>,
}

/// What the app session is told about this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpAppEnvironment {
    pub host_version: String,
    pub locale: Option<String>,
    pub time_zone: Option<String>,
    /// Inline visuals are not off, so the live turn's app opens on its own.
    pub auto_open: bool,
}

impl Default for McpAppEnvironment {
    fn default() -> Self {
        Self { host_version: "desktop".to_owned(), locale: None, time_zone: None, auto_open: true }
    }
}

/// `McpAppToolApproval`: what the approval card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameToolApproval {
    pub approval_id: String,
    pub server_name: String,
    pub tool: McpAppToolInfo,
    /// Every argument, as it will be sent.
    pub arguments: String,
}

/// `McpAppToolCallOutcome`.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameToolOutcome {
    Result(Map<String, Value>),
    Approval(FrameToolApproval),
    /// Aiden's rules refused the call; the notice shows here and the app never sees it.
    Refused(String),
}

/// What a frame needs from the host (`mcpAppsApi`), answered through [`deliver`]. `session` names
/// the document that asked: an answer for one that is gone is dropped.
#[derive(Clone, Debug, PartialEq)]
pub enum McpAppRequest {
    List,
    Open { app_id: String, session: u64 },
    CallTool { app_id: String, session: u64, rpc_id: JsonRpcId, name: String, arguments: Map<String, Value> },
    ConfirmTool { app_id: String, session: u64, rpc_id: JsonRpcId, approval_id: String },
    DismissTool { app_id: String, approval_id: String },
    ReadResource { app_id: String, session: u64, rpc_id: JsonRpcId, uri: String },
    UpdateModelContext { app_id: String, session: u64, rpc_ids: Vec<JsonRpcId>, params: Map<String, Value> },
    Download { app_id: String, session: u64, rpc_id: JsonRpcId, params: Map<String, Value> },
}

/// The host's answer to an [`McpAppRequest`].
#[derive(Clone, Debug, PartialEq)]
pub enum McpAppReply {
    Listed(Result<Vec<McpAppIndexEntryV1>, String>),
    Opened {
        app_id: String,
        session: u64,
        result: Result<(String, Box<McpAppViewV1>), String>,
    },
    /// `confirmed` when it answers [`McpAppRequest::ConfirmTool`].
    Tool {
        app_id: String,
        session: u64,
        rpc_id: JsonRpcId,
        confirmed: bool,
        result: Result<FrameToolOutcome, String>,
    },
    Resource {
        app_id: String,
        session: u64,
        rpc_id: JsonRpcId,
        result: Result<Value, String>,
    },
    ModelContext {
        app_id: String,
        session: u64,
        rpc_ids: Vec<JsonRpcId>,
        result: Result<(), String>,
    },
    /// How many files were saved.
    Downloaded {
        app_id: String,
        session: u64,
        rpc_id: JsonRpcId,
        result: Result<usize, String>,
    },
}

/// What an app asked for that waits on the person.
#[derive(Clone, Debug, PartialEq)]
pub enum McpAppAskKind {
    Tool {
        rpc_id: JsonRpcId,
        approval: FrameToolApproval,
    },
    Message {
        rpc_id: JsonRpcId,
        text: String,
    },
    /// Answered at once with the current mode: the app hears of a change through host context.
    Fullscreen,
    Download {
        rpc_id: JsonRpcId,
        count: usize,
        params: Map<String, Value>,
    },
}

/// The one ask on screen; a second one is refused, never swapped in under the person's cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct McpAppAsk {
    pub id: u64,
    pub kind: McpAppAskKind,
    /// Host ms when the confirming button turns on.
    pub armed_at: f64,
}

impl McpAppAsk {
    /// Whether the confirming button is on.
    pub fn is_armed(&self, now: f64) -> bool {
        now >= self.armed_at
    }
}

/// A loaded document and its session.
#[derive(Clone, Debug)]
pub struct McpAppLoaded {
    pub src: String,
    pub view: McpAppViewV1,
    session: McpAppHost,
}

/// One mounted `McpAppFrame`.
#[derive(Clone, Debug)]
pub struct McpAppFrameState {
    pub chat_id: String,
    pub entry: McpAppIndexEntryV1,
    /// Runs (or loads) instead of waiting behind **Open app**.
    pub opened: bool,
    pub loaded: Option<McpAppLoaded>,
    pub error: Option<String>,
    pub height: u32,
    pub ask: Option<McpAppAsk>,
    pub guest_focused: bool,
    session: u64,
    loading: bool,
    guest_attached: bool,
    width: f32,
    told_width: f32,
    last_message_at: Option<f64>,
}

impl McpAppFrameState {
    /// `appTitle`.
    pub fn title(&self) -> &str {
        if self.entry.title.is_empty() { &self.entry.server_name } else { &self.entry.title }
    }

    /// The guest page to draw, once its document is loaded.
    pub fn guest_frame(&self) -> Option<HtmlGuestFrame> {
        self.loaded.as_ref().map(|loaded| HtmlGuestFrame {
            owner: guest_owner(&self.entry.id),
            src: loaded.src.clone(),
            title: self.title().to_owned(),
            sandbox: MCP_APP_IFRAME_SANDBOX,
        })
    }
}

/// What a chat's apps were when last listed.
#[derive(Clone, Debug, Default)]
struct ChatIndex {
    /// `indexCache`.
    entries: Option<Vec<McpAppIndexEntryV1>>,
    /// `knownApps`: ids the open chat had when it was last listed.
    known: Option<BTreeSet<String>>,
    open: bool,
    loading: bool,
    stale: bool,
    accepts_messages: bool,
    follow_up_busy: bool,
}

/// Every app's state plus the module-level records of `mcp-app-frame.tsx`, which outlive a chat
/// switch.
#[derive(Clone, Debug, Default)]
pub struct McpAppFrames {
    chats: BTreeMap<String, ChatIndex>,
    /// `liveApps`: apps that appeared while their chat was open.
    live: BTreeSet<String>,
    /// `openedApps`: apps the person opened.
    opened: BTreeSet<String>,
    /// Mounted frames by app id.
    pub frames: BTreeMap<String, McpAppFrameState>,
    /// The app shown full screen.
    pub expanded: Option<String>,
    sequence: u64,
    last_theme: Option<Value>,
    last_tab_at: Option<f64>,
}

impl McpAppFrames {
    fn next_id(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    /// Whether `chat_id`'s confirmed messages are drafted rather than sent.
    pub fn follow_up_busy(&self, chat_id: &str) -> bool {
        self.chats.get(chat_id).is_some_and(|chat| chat.follow_up_busy)
    }

    /// The apps of `calls` in `chat_id`, in call order.
    pub fn shown(&self, chat_id: &str, calls: &McpAppCalls) -> Vec<&McpAppFrameState> {
        self.entries_for(chat_id, calls).into_iter().filter_map(|entry| self.frames.get(&entry.id)).collect()
    }

    /// Whether `chat_id` has any app (most chats have none).
    pub fn has_apps(&self, chat_id: &str) -> bool {
        self.chats.get(chat_id).and_then(|chat| chat.entries.as_ref()).is_some_and(|entries| !entries.is_empty())
    }

    fn entries_for(&self, chat_id: &str, calls: &McpAppCalls) -> Vec<&McpAppIndexEntryV1> {
        let Some(entries) = self.chats.get(chat_id).and_then(|chat| chat.entries.as_ref()) else { return Vec::new() };
        match calls {
            McpAppCalls::Bot(calls) => mcp_bot_call_apps(entries, calls),
            McpAppCalls::Turns(calls) => calls
                .iter()
                .filter_map(|(generation, call)| {
                    entries.iter().find(|entry| entry.generation_id == *generation && entry.tool_call_id == *call)
                })
                .collect(),
        }
    }

    /// `noteTab`: a keydown in Aiden's window.
    pub fn note_keydown(&mut self, key: &str, now: f64) {
        if key == "Tab" {
            self.last_tab_at = Some(now);
        }
    }

    /// `noteBlur`: the app's guest page took focus.
    pub fn guest_focus_entered(&mut self, app_id: &str, now: f64) {
        let recent_tab = self.last_tab_at.is_some_and(|at| now - at <= TAB_FOCUS_WINDOW_MS);
        if recent_tab && let Some(frame) = self.frames.get_mut(app_id) {
            frame.guest_focused = true;
        }
    }

    /// Focus went to something other than `except`'s guest page.
    pub fn focus_left_guests(&mut self, except: Option<&str>) {
        for (id, frame) in &mut self.frames {
            if Some(id.as_str()) != except {
                frame.guest_focused = false;
            }
        }
    }
}

/// The finished connector calls of `steps` (named `<server>__<tool>`): only these can have an app.
pub fn finished_calls<'a>(generation_id: &str, steps: impl IntoIterator<Item = &'a AgentStep>) -> McpAppCalls {
    McpAppCalls::Turns(
        steps
            .into_iter()
            .filter_map(|step| match step {
                AgentStep::Tool(tool) if tool.tool_name.contains("__") && !is_live_status(tool.status) => {
                    Some((generation_id.to_owned(), tool.tool_call_id.clone()))
                }
                _ => None,
            })
            .collect(),
    )
}

fn transcript_calls(host: &dyn TranscriptHost) -> McpAppCalls {
    let live = crate::list::resolved_live_timeline(host);
    let timelines = host.transcript().messages.iter().filter_map(|message| message.timeline.as_ref()).chain(live);
    let mut all = Vec::new();
    for timeline in timelines {
        if let McpAppCalls::Turns(calls) = finished_calls(&timeline.generation_id, &timeline.steps) {
            all.extend(calls);
        }
    }
    McpAppCalls::Turns(all)
}

/// Mounts, opens and unmounts apps as chats and calls come and go, and passes theme changes on.
/// Returns the next host time it needs to run again.
pub fn sync(host: &mut dyn TranscriptHost) -> Option<f64> {
    let chats = host.mcp_app_chats();
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let mut list = Vec::new();
    for (id, chat) in &mut frames.chats {
        chat.open = chats.iter().any(|open| open.chat_id == *id);
    }
    for open in &chats {
        let chat = frames.chats.entry(open.chat_id.clone()).or_default();
        chat.open = true;
        chat.accepts_messages = open.accepts_messages;
        chat.follow_up_busy = open.follow_up_busy;
        if chat.entries.is_none() && !chat.loading {
            chat.loading = true;
            list.push(open.chat_id.clone());
        }
    }
    for chat_id in list {
        host.mcp_app_request(&chat_id, McpAppRequest::List);
    }

    // The apps whose calls are on screen are mounted; any other frame goes, with its session.
    let mut mounted: Vec<(String, McpAppIndexEntryV1)> = Vec::new();
    for open in chats {
        if !host.transcript_ui().mcp_apps.has_apps(&open.chat_id) {
            continue;
        }
        let calls = open.calls.unwrap_or_else(|| transcript_calls(host));
        let entries = host.transcript_ui().mcp_apps.entries_for(&open.chat_id, &calls);
        mounted.extend(entries.into_iter().map(|entry| (open.chat_id.clone(), entry.clone())));
    }
    let gone: Vec<String> = host
        .transcript_ui()
        .mcp_apps
        .frames
        .keys()
        .filter(|id| !mounted.iter().any(|(_, entry)| entry.id == **id))
        .cloned()
        .collect();
    for id in gone {
        unload(host, &id);
        host.transcript_ui_mut().mcp_apps.frames.remove(&id);
    }
    if mounted.is_empty() {
        return None;
    }
    // Asked only for an app that was not on screen before: the answer reads the settings.
    let frames = &host.transcript_ui().mcp_apps.frames;
    let auto_open =
        mounted.iter().any(|(_, entry)| !frames.contains_key(&entry.id)) && host.mcp_app_environment().auto_open;
    let mut open = Vec::new();
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    for (chat_id, entry) in mounted {
        let id = entry.id.clone();
        if !frames.frames.contains_key(&id) {
            let opened = frames.opened.contains(&id) || (auto_open && frames.live.contains(&id));
            frames.frames.insert(
                id.clone(),
                McpAppFrameState {
                    chat_id,
                    entry,
                    opened,
                    loaded: None,
                    error: None,
                    height: MCP_APP_DEFAULT_HEIGHT,
                    ask: None,
                    guest_focused: false,
                    session: 0,
                    loading: false,
                    guest_attached: false,
                    width: 0.0,
                    told_width: 0.0,
                    last_message_at: None,
                },
            );
        }
        let session = frames.next_id();
        let Some(frame) = frames.frames.get_mut(&id) else { continue };
        if frame.opened && !frame.loading && frame.loaded.is_none() && frame.error.is_none() {
            frame.loading = true;
            frame.session = session;
            open.push((frame.chat_id.clone(), McpAppRequest::Open { app_id: id, session }));
        }
    }
    for (chat_id, request) in open {
        host.mcp_app_request(&chat_id, request);
    }

    // `subscribeGenerativeUiTheme`: a changed theme reaches every running app without a reload.
    if host.transcript_ui().mcp_apps.frames.values().any(|frame| frame.loaded.is_some()) {
        let tokens = host.generative_ui_theme();
        let theme = json!({ "colorScheme": tokens.color_scheme, "vars": tokens.vars });
        if host.transcript_ui().mcp_apps.last_theme.as_ref() != Some(&theme) {
            host.transcript_ui_mut().mcp_apps.last_theme = Some(theme);
            let ids: Vec<String> = host.transcript_ui().mcp_apps.frames.keys().cloned().collect();
            for id in ids {
                tell_context(host, &id);
            }
        }
    }
    let now = host.now_ms();
    let asks = host.transcript_ui().mcp_apps.frames.values().filter_map(|frame| frame.ask.as_ref());
    asks.map(|ask| ask.armed_at).filter(|at| *at > now).reduce(f64::min)
}

/// `mcp:apps:changed`: an open chat is listed again; one nobody looks at forgets its apps, so
/// whatever it shows next time is stored, not live.
pub fn index_changed(host: &mut dyn TranscriptHost, chat_id: &str) {
    let Some(chat) = host.transcript_ui_mut().mcp_apps.chats.get_mut(chat_id) else { return };
    if !chat.open {
        chat.entries = None;
        chat.known = None;
    } else if chat.loading {
        // A change landed mid-load: list again once this load settles.
        chat.stale = true;
    } else {
        chat.loading = true;
        host.mcp_app_request(chat_id, McpAppRequest::List);
    }
}

fn listed(host: &mut dyn TranscriptHost, chat_id: &str, result: Result<Vec<McpAppIndexEntryV1>, String>) {
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let Some(chat) = frames.chats.get_mut(chat_id) else { return };
    chat.loading = false;
    if !chat.open {
        chat.stale = false;
        chat.entries = None;
        chat.known = None;
        return;
    }
    match result {
        Ok(entries) => {
            // An app from a turn nobody started here (a Bot's routine, a peer) never opens on its
            // own, even while its conversation is open.
            if let Some(known) = &chat.known {
                let new = entries.iter().filter(|entry| !known.contains(&entry.id) && !entry.unattended);
                frames.live.extend(new.map(|entry| entry.id.clone()));
            }
            chat.known = Some(entries.iter().map(|entry| entry.id.clone()).collect());
            chat.entries = Some(entries);
        }
        Err(_) => {
            chat.entries.get_or_insert_default();
        }
    }
    if std::mem::take(&mut chat.stale) {
        chat.loading = true;
        host.mcp_app_request(chat_id, McpAppRequest::List);
    }
}

/// Delivers the host's answer to a request made for `chat_id`.
pub fn deliver(host: &mut dyn TranscriptHost, chat_id: &str, reply: McpAppReply) {
    match reply {
        McpAppReply::Listed(result) => listed(host, chat_id, result),
        McpAppReply::Opened { app_id, session, result } => opened(host, &app_id, session, result),
        McpAppReply::Tool { app_id, session, rpc_id, confirmed, result } => {
            tool_answered(host, chat_id, &app_id, session, rpc_id, confirmed, result);
        }
        McpAppReply::Resource { app_id, session, rpc_id, result } => settle(host, &app_id, session, &rpc_id, result),
        McpAppReply::ModelContext { app_id, session, rpc_ids, result } => {
            let effects = match loaded_mut(host, &app_id, session) {
                Some(loaded) => loaded.session.settle_model_context(&rpc_ids, result),
                None => return,
            };
            for effect in effects {
                run(host, &app_id, effect);
            }
        }
        McpAppReply::Downloaded { app_id, session, rpc_id, result } => {
            let saved = matches!(result, Ok(count) if count > 0);
            if let Err(message) = result {
                show_error(host, &app_id, session, or(message, "Could not save the file."));
            }
            let answer = if saved { Ok(json!({})) } else { Err(DECLINED.to_owned()) };
            settle(host, &app_id, session, &rpc_id, answer);
        }
    }
}

fn or(message: String, fallback: &str) -> String {
    if message.trim().is_empty() { fallback.to_owned() } else { message }
}

fn opened(
    host: &mut dyn TranscriptHost,
    app_id: &str,
    session: u64,
    result: Result<(String, Box<McpAppViewV1>), String>,
) {
    let version = host.mcp_app_environment().host_version;
    let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id) else { return };
    if frame.session != session || !frame.opened {
        return;
    }
    frame.loading = false;
    match result {
        Ok((src, view)) => {
            frame.error = None;
            frame.loaded = Some(McpAppLoaded { src, session: McpAppHost::new(&view, version), view: *view });
        }
        Err(message) => frame.error = Some(or(message, "Could not load this app.")),
    }
}

/// The loaded document of `app_id`, when it is still the one `session` names.
fn loaded_mut<'a>(host: &'a mut dyn TranscriptHost, app_id: &str, session: u64) -> Option<&'a mut McpAppLoaded> {
    let frame = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id)?;
    if frame.session == session { frame.loaded.as_mut() } else { None }
}

fn show_error(host: &mut dyn TranscriptHost, app_id: &str, session: u64, message: String) {
    if loaded_mut(host, app_id, session).is_some()
        && let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id)
    {
        frame.error = Some(message);
    }
}

fn settle(
    host: &mut dyn TranscriptHost,
    app_id: &str,
    session: u64,
    rpc_id: &JsonRpcId,
    result: Result<Value, String>,
) {
    if let Some(loaded) = loaded_mut(host, app_id, session) {
        let effect = loaded.session.settle(rpc_id, result);
        run(host, app_id, effect);
    }
}

fn tool_answered(
    host: &mut dyn TranscriptHost,
    chat_id: &str,
    app_id: &str,
    session: u64,
    rpc_id: JsonRpcId,
    confirmed: bool,
    result: Result<FrameToolOutcome, String>,
) {
    let answer = match result {
        Ok(FrameToolOutcome::Result(result)) => Ok(Value::Object(result)),
        Ok(FrameToolOutcome::Refused(notice)) => {
            // The rule or hook shows here, in Aiden; the app learns only that it was refused.
            show_error(host, app_id, session, notice);
            Err(MCP_APP_REFUSED_TEXT.to_owned())
        }
        Ok(FrameToolOutcome::Approval(_)) if confirmed => Err("The tool still needs approval.".to_owned()),
        // Aiden's approval policy would ask: its card asks the person first.
        Ok(FrameToolOutcome::Approval(approval)) => {
            let approval_id = approval.approval_id.clone();
            let ask = McpAppAskKind::Tool { rpc_id: rpc_id.clone(), approval };
            if loaded_mut(host, app_id, session).is_some() && offer(host, app_id, ask) {
                return;
            }
            host.mcp_app_request(chat_id, McpAppRequest::DismissTool { app_id: app_id.to_owned(), approval_id });
            Err(BUSY.to_owned())
        }
        Err(message) => Err(message),
    };
    settle(host, app_id, session, &rpc_id, answer);
}

/// `offerAsk`: shows an ask, or refuses it (false) while another one waits.
fn offer(host: &mut dyn TranscriptHost, app_id: &str, kind: McpAppAskKind) -> bool {
    let armed_at = host.now_ms() + ASK_ARM_MS;
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let id = frames.next_id();
    match frames.frames.get_mut(app_id) {
        Some(frame) if frame.ask.is_none() => {
            frame.ask = Some(McpAppAsk { id, kind, armed_at });
            true
        }
        _ => false,
    }
}

/// `takeAsk`: the ask the person is answering, if it is still the one on screen (and armed).
fn take_ask(host: &mut dyn TranscriptHost, app_id: &str, ask_id: u64, armed: bool) -> Option<McpAppAskKind> {
    let now = host.now_ms();
    let frame = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id)?;
    frame.ask.take_if(|ask| ask.id == ask_id && (!armed || ask.is_armed(now))).map(|ask| ask.kind)
}

/// Deny or Dismiss on the ask `ask_id`.
pub fn decline_ask(host: &mut dyn TranscriptHost, app_id: &str, ask_id: u64) {
    let Some(kind) = take_ask(host, app_id, ask_id, false) else { return };
    let Some(frame) = host.transcript_ui().mcp_apps.frames.get(app_id) else { return };
    let (chat_id, session) = (frame.chat_id.clone(), frame.session);
    let (rpc_id, message) = match kind {
        McpAppAskKind::Tool { rpc_id, approval } => {
            let request = McpAppRequest::DismissTool { app_id: app_id.to_owned(), approval_id: approval.approval_id };
            host.mcp_app_request(&chat_id, request);
            (rpc_id, DECLINED)
        }
        McpAppAskKind::Message { rpc_id, .. } => (rpc_id, "The person dismissed the message."),
        McpAppAskKind::Download { rpc_id, .. } => (rpc_id, DECLINED),
        McpAppAskKind::Fullscreen => return,
    };
    settle(host, app_id, session, &rpc_id, Err(message.to_owned()));
}

/// The confirming button (Run, Send, Save…, Full screen): it answers only the ask it was drawn
/// for, once that ask is armed.
pub fn confirm_ask(host: &mut dyn TranscriptHost, app_id: &str, ask_id: u64, tx: &mut Tx) {
    let Some(kind) = take_ask(host, app_id, ask_id, true) else { return };
    let Some(frame) = host.transcript_ui().mcp_apps.frames.get(app_id) else { return };
    let (chat_id, session, app_id) = (frame.chat_id.clone(), frame.session, app_id.to_owned());
    match kind {
        McpAppAskKind::Tool { rpc_id, approval } => {
            let approval_id = approval.approval_id;
            host.mcp_app_request(&chat_id, McpAppRequest::ConfirmTool { app_id, session, rpc_id, approval_id });
        }
        McpAppAskKind::Message { rpc_id, text } => {
            host.send_mcp_app_message(&chat_id, &text, tx);
            settle(host, &app_id, session, &rpc_id, Ok(json!({})));
        }
        McpAppAskKind::Fullscreen => set_expanded(host, &app_id, true),
        McpAppAskKind::Download { rpc_id, params, .. } => {
            host.mcp_app_request(&chat_id, McpAppRequest::Download { app_id, session, rpc_id, params });
        }
    }
}

/// The person pressed **Open app**.
pub fn open_app(host: &mut dyn TranscriptHost, app_id: &str) {
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    if let Some(frame) = frames.frames.get_mut(app_id) {
        frame.opened = true;
        frame.error = None;
        frames.opened.insert(app_id.to_owned());
    }
}

/// Moves the app to full screen or back; its page, and so its state, stays.
pub fn set_expanded(host: &mut dyn TranscriptHost, app_id: &str, expanded: bool) {
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let previous = frames.expanded.clone();
    if expanded {
        if frames.frames.get(app_id).is_some_and(|frame| frame.loaded.is_some()) {
            frames.expanded = Some(app_id.to_owned());
        }
    } else if previous.as_deref() == Some(app_id) {
        frames.expanded = None;
    }
    if host.transcript_ui().mcp_apps.expanded != previous {
        for id in previous.into_iter().chain([app_id.to_owned()]).collect::<BTreeSet<_>>() {
            tell_context(host, &id);
        }
    }
}

/// The app's box was laid out `width` px wide.
pub fn note_width(host: &mut dyn TranscriptHost, app_id: &str, width: f32) {
    let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id) else { return };
    frame.width = width;
    if (width - frame.told_width).abs() >= WIDTH_STEP {
        tell_context(host, app_id);
    }
}

/// Ends the app's session: a waiting approval is forgotten and late answers are dropped.
fn unload(host: &mut dyn TranscriptHost, app_id: &str) {
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    if frames.expanded.as_deref() == Some(app_id) {
        frames.expanded = None;
    }
    let session = frames.next_id();
    let Some(frame) = frames.frames.get_mut(app_id) else { return };
    frame.session = session;
    frame.loaded = None;
    frame.loading = false;
    frame.guest_attached = false;
    frame.guest_focused = false;
    if let Some(McpAppAsk { kind: McpAppAskKind::Tool { approval, .. }, .. }) = frame.ask.take() {
        let chat_id = frame.chat_id.clone();
        let request = McpAppRequest::DismissTool { app_id: app_id.to_owned(), approval_id: approval.approval_id };
        host.mcp_app_request(&chat_id, request);
    }
}

/// `hostContext()` as it is now.
fn context(host: &dyn TranscriptHost, app_id: &str) -> Map<String, Value> {
    let frames = &host.transcript_ui().mcp_apps;
    let Some((frame, loaded)) = frames.frames.get(app_id).and_then(|f| f.loaded.as_ref().map(|l| (f, l))) else {
        return Map::new();
    };
    let theme = host.generative_ui_theme();
    let vars: BTreeMap<String, String> = theme.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let environment = host.mcp_app_environment();
    mcp_app_host_context(
        &theme.color_scheme,
        &vars,
        if frames.expanded.as_deref() == Some(app_id) { "fullscreen" } else { "inline" },
        frame.width,
        &loaded.view.tool,
        environment.locale.as_deref(),
        environment.time_zone.as_deref(),
    )
}

/// `updateHostContext()`.
fn tell_context(host: &mut dyn TranscriptHost, app_id: &str) {
    let next = context(host, app_id);
    let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id) else { return };
    frame.told_width = frame.width;
    let effect = frame.loaded.as_mut().and_then(|loaded| loaded.session.update_host_context(next));
    if let Some(effect) = effect {
        run(host, app_id, effect);
    }
}

/// The app's guest page exists (`true`) or is gone. A page made again starts a new session, as a
/// reloaded document does.
pub fn set_guest_attached(host: &mut dyn TranscriptHost, app_id: &str, attached: bool) {
    let version = host.mcp_app_environment().host_version;
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let session = frames.next_id();
    let Some(frame) = frames.frames.get_mut(app_id) else { return };
    if attached || !frame.guest_attached {
        frame.guest_attached = attached;
        return;
    }
    let Some(mut loaded) = frame.loaded.take() else { return };
    let was_expanded = frames.expanded.clone();
    unload(host, app_id);
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    frames.expanded = was_expanded;
    if let Some(frame) = frames.frames.get_mut(app_id) {
        frame.session = session;
        loaded.session = McpAppHost::new(&loaded.view, version);
        frame.loaded = Some(loaded);
    }
}

/// A `message` from the app's own guest page.
pub fn receive_guest_message(host: &mut dyn TranscriptHost, app_id: &str, data: &Value, tx: &mut Tx) {
    let now = host.now_ms();
    // Only the handshake reads the context.
    let handshake = data
        .get("method")
        .and_then(Value::as_str)
        .is_some_and(|method| matches!(method, "ui/initialize" | "ui/notifications/initialized"));
    let next = if handshake { context(host, app_id) } else { Map::new() };
    let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id) else { return };
    let Some(loaded) = frame.loaded.as_mut().filter(|_| frame.guest_attached) else { return };
    let effects = loaded.session.receive(data, &|| next.clone(), now);
    for effect in effects {
        run_with(host, app_id, effect, tx);
    }
}

/// Runs an effect that needs no window (`Post` and the host's own requests).
fn run(host: &mut dyn TranscriptHost, app_id: &str, effect: McpAppHostEffect) {
    let Some(frame) = host.transcript_ui().mcp_apps.frames.get(app_id) else { return };
    let (chat_id, session, app_id) = (frame.chat_id.clone(), frame.session, app_id.to_owned());
    let request = match effect {
        McpAppHostEffect::Post(message) => return host.post_to_html_guest(&guest_owner(&app_id), message),
        McpAppHostEffect::ReadResource { rpc_id, uri } => McpAppRequest::ReadResource { app_id, session, rpc_id, uri },
        McpAppHostEffect::UpdateModelContext { rpc_ids, params } => {
            McpAppRequest::UpdateModelContext { app_id, session, rpc_ids, params }
        }
        McpAppHostEffect::CallTool { rpc_id, name, arguments } => {
            if frame.ask.is_some() {
                return settle(host, &app_id, session, &rpc_id, Err(BUSY.to_owned()));
            }
            McpAppRequest::CallTool { app_id, session, rpc_id, name, arguments }
        }
        _ => return,
    };
    host.mcp_app_request(&chat_id, request);
}

fn run_with(host: &mut dyn TranscriptHost, app_id: &str, effect: McpAppHostEffect, tx: &mut Tx) {
    let Some(frame) = host.transcript_ui().mcp_apps.frames.get(app_id) else { return };
    let session = frame.session;
    let (rpc_id, answer) = match effect {
        McpAppHostEffect::OpenLink { rpc_id, url } => {
            // Aiden's link prompt shows the address; the person's choice opens it.
            let options = OpenLinkOptions { force_prompt: true, ..OpenLinkOptions::default() };
            let answer = if crate::link_open::open_link(host, &url, options, tx) {
                Ok(json!({}))
            } else {
                Err("Aiden could not open that link.".to_owned())
            };
            (rpc_id, answer)
        }
        McpAppHostEffect::SendMessage { rpc_id, text } => match offer_message(host, app_id, &rpc_id, &text) {
            Ok(()) => return,
            Err(message) => (rpc_id, Err(message.to_owned())),
        },
        McpAppHostEffect::RequestDisplayMode { rpc_id, mode } => {
            let full = host.transcript_ui().mcp_apps.expanded.as_deref() == Some(app_id);
            // Full screen waits on the person's click; the app hears through host context.
            if mode == "fullscreen" && !full && !offer(host, app_id, McpAppAskKind::Fullscreen) {
                (rpc_id, Err(BUSY.to_owned()))
            } else {
                if mode == "inline" && full {
                    set_expanded(host, app_id, false);
                }
                let mode = if mode == "fullscreen" && full { "fullscreen" } else { "inline" };
                (rpc_id, Ok(json!({ "mode": mode })))
            }
        }
        McpAppHostEffect::DownloadFile { rpc_id, params } => match parse_mcp_app_download(&params) {
            None => (rpc_id, Err("Only embedded files within Aiden's size limit can be saved.".to_owned())),
            Some(files) => {
                let ask = McpAppAskKind::Download { rpc_id: rpc_id.clone(), count: files.len(), params };
                if offer(host, app_id, ask) {
                    return;
                }
                (rpc_id, Err(BUSY.to_owned()))
            }
        },
        McpAppHostEffect::Height(height) => {
            if let Some(frame) = host.transcript_ui_mut().mcp_apps.frames.get_mut(app_id) {
                frame.height = clamp_mcp_app_height(Some(height));
            }
            return;
        }
        McpAppHostEffect::RequestTeardown => {
            unload(host, app_id);
            let frames = &mut host.transcript_ui_mut().mcp_apps;
            frames.opened.remove(app_id);
            frames.live.remove(app_id);
            if let Some(frame) = frames.frames.get_mut(app_id) {
                frame.opened = false;
                frame.error = None;
            }
            return;
        }
        effect => return run(host, app_id, effect),
    };
    settle(host, app_id, session, &rpc_id, answer);
}

fn offer_message(
    host: &mut dyn TranscriptHost,
    app_id: &str,
    rpc_id: &JsonRpcId,
    text: &str,
) -> Result<(), &'static str> {
    let now = host.now_ms();
    let frames = &mut host.transcript_ui_mut().mcp_apps;
    let Some(frame) = frames.frames.get_mut(app_id) else { return Err(BUSY) };
    if !frames.chats.get(&frame.chat_id).is_some_and(|chat| chat.accepts_messages) {
        return Err("This conversation cannot accept messages from apps.");
    }
    let input = GuestPromptInput { text, now, last_accepted_at: frame.last_message_at };
    let GuestPromptDecision::Confirm { text } = admit_guest_prompt(&input) else {
        return Err("The message was not offered to the person.");
    };
    frame.last_message_at = Some(now);
    if offer(host, app_id, McpAppAskKind::Message { rpc_id: rpc_id.clone(), text }) { Ok(()) } else { Err(BUSY) }
}
