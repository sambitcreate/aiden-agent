//! `streamSimple(model, context, options)`: sends a protocol's request over `ureq` on a worker
//! thread and streams the parsed events through an [`EventStream`]. A second thread reads the
//! body so an abort answers within one poll interval even while a read blocks.

use std::io::Read as _;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use aiden_core::Clock;

use crate::api::{
    self, HttpRequest, ProtocolStream, anthropic_messages, google_generative_ai, openai_codex_responses,
    openai_completions, openai_responses,
};
use crate::error::RequestFailure;
use crate::event::{AbortHandle, AssistantMessageEvent, EventStream};
use crate::faux::FauxProvider;
use crate::types::{
    API_ANTHROPIC_MESSAGES, API_FAUX, API_GOOGLE_GENERATIVE_AI, API_OPENAI_CODEX_RESPONSES, API_OPENAI_COMPLETIONS,
    API_OPENAI_RESPONSES, Context, Model, SimpleStreamOptions,
};

const POLL: Duration = Duration::from_millis(25);
const READ_CHUNK: usize = 16 * 1024;

/// Callback invoked with each HTTP response's status code and lowercased headers.
pub type ResponseObserver = dyn Fn(u16, Vec<(String, String)>) + Send + Sync;

/// What `streamSimple` needs from the host: a clock for timestamps and, for tests, the faux
/// provider.
#[derive(Clone)]
pub struct Client {
    clock: Arc<dyn Clock>,
    faux: Option<FauxProvider>,
    on_response: Option<Arc<ResponseObserver>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("faux", &self.faux.is_some()).finish_non_exhaustive()
    }
}

impl Client {
    /// A client stamping messages with `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, faux: None, on_response: None }
    }

    /// Route `api: "faux"` models to `faux`.
    pub fn with_faux(mut self, faux: FauxProvider) -> Self {
        self.faux = Some(faux);
        self
    }

    /// Observe every HTTP response status and headers (for usage-limit header classification).
    pub fn with_response_observer(mut self, observer: Arc<ResponseObserver>) -> Self {
        self.on_response = Some(observer);
        self
    }
}

/// The request and parser for `model.api`.
pub fn prepare(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now: f64,
) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String> {
    match model.api.as_str() {
        API_OPENAI_COMPLETIONS => Ok((
            openai_completions::build_request(model, context, options)?,
            Box::new(openai_completions::Parser::new(model, now)),
        )),
        API_ANTHROPIC_MESSAGES => Ok((
            anthropic_messages::build_request(model, context, options)?,
            Box::new(anthropic_messages::Parser::new(model, context, options, now)),
        )),
        API_OPENAI_RESPONSES => Ok((
            openai_responses::build_request(model, context, options)?,
            Box::new(openai_responses::Parser::new(model, options, now)),
        )),
        API_OPENAI_CODEX_RESPONSES => Ok((
            openai_codex_responses::build_request(model, context, options)?,
            Box::new(openai_codex_responses::Parser::new(model, options, now)),
        )),
        API_GOOGLE_GENERATIVE_AI => Ok((
            google_generative_ai::build_request(model, context, options)?,
            Box::new(google_generative_ai::Parser::new(model, now)),
        )),
        other => Err(format!("No API provider registered for api: {other}")),
    }
}

/// pi's `onPayload`: sees the built request body for `model` and may return a replacement.
pub type PayloadFn = dyn Fn(&aiden_json::Value, &Model) -> Option<aiden_json::Value> + Send + Sync;

/// [`prepare`] with pi's `onPayload`: the hook sees the request body and its replacement is
/// what goes on the wire.
pub fn prepare_with_payload(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now: f64,
    on_payload: Option<&PayloadFn>,
) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String> {
    let (mut request, parser) = prepare(model, context, options, now)?;
    if let Some(hook) = on_payload {
        let payload = aiden_json::parse(&request.body).map_err(|e| format!("Request body is not JSON: {e}"))?;
        if let Some(replacement) = hook(&payload, model) {
            request.body = aiden_json::to_string(&replacement);
        }
    }
    Ok((request, parser))
}

/// [`stream_simple`] with pi's `onPayload` (see [`prepare_with_payload`]).
pub fn stream_simple_with_payload(
    client: &Client,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    abort: AbortHandle,
    on_payload: Option<&PayloadFn>,
) -> Result<EventStream, String> {
    if on_payload.is_none() || model.api == API_FAUX {
        return stream_simple(client, model, context, options, abort);
    }
    let now = client.clock.now_ms() as f64;
    let (sender, receiver) = mpsc::channel();
    let (request, mut parser) = prepare_with_payload(model, context, options, now, on_payload)?;
    let worker_abort = abort.clone();
    let on_response = client.on_response.clone();
    std::thread::spawn(move || {
        let mut sink = |event: AssistantMessageEvent| {
            // The consumer may have dropped the stream; nothing is left to tell.
            sender.send(event).ok();
        };
        run_observed(&request, parser.as_mut(), &worker_abort, on_response.as_deref(), &mut sink);
    });
    Ok(EventStream::new(receiver, abort))
}

/// `streamSimple`. `Err` is what pi throws synchronously (a missing API key, an unknown API).
pub fn stream_simple(
    client: &Client,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    abort: AbortHandle,
) -> Result<EventStream, String> {
    let now = client.clock.now_ms() as f64;
    let (sender, receiver) = mpsc::channel();
    if model.api == API_FAUX {
        let Some(faux) = client.faux.clone() else {
            return Err(format!("No API provider registered for api: {API_FAUX}"));
        };
        let model = model.clone();
        let worker_abort = abort.clone();
        std::thread::spawn(move || {
            for event in faux.stream(&model, &worker_abort, now) {
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        return Ok(EventStream::new(receiver, abort));
    }
    let (request, mut parser) = prepare(model, context, options, now)?;
    let worker_abort = abort.clone();
    let on_response = client.on_response.clone();
    std::thread::spawn(move || {
        let mut sink = |event: AssistantMessageEvent| {
            // The consumer may have dropped the stream; nothing is left to tell.
            sender.send(event).ok();
        };
        run_observed(&request, parser.as_mut(), &worker_abort, on_response.as_deref(), &mut sink);
    });
    Ok(EventStream::new(receiver, abort))
}

fn send(request: &HttpRequest) -> Result<ureq::http::Response<ureq::Body>, RequestFailure> {
    let agent: ureq::Agent = aiden_net_trust::agent_config_for(&request.url).http_status_as_error(false).build().into();
    let mut builder = agent.post(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder.send(request.body.as_bytes()).map_err(|e| RequestFailure::Connection(e.to_string()))
}

fn spawn_reader(mut reader: impl std::io::Read + Send + 'static, chunks: SyncSender<Result<Vec<u8>, RequestFailure>>) {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if chunks.send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    chunks.send(Err(RequestFailure::Body(e.to_string()))).ok();
                    break;
                }
            }
        }
    });
}

/// Send `request` and drive `parser` to its terminal event.
pub fn run(
    request: &HttpRequest,
    parser: &mut dyn ProtocolStream,
    abort: &AbortHandle,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) {
    run_observed(request, parser, abort, None, sink);
}

fn run_observed(
    request: &HttpRequest,
    parser: &mut dyn ProtocolStream,
    abort: &AbortHandle,
    on_response: Option<&ResponseObserver>,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) {
    if abort.is_aborted() {
        sink(api::run_failure(parser, &RequestFailure::Local(String::new()), true));
        return;
    }
    let response = match send(request) {
        Ok(response) => response,
        Err(failure) => {
            sink(api::run_failure(parser, &failure, abort.is_aborted()));
            return;
        }
    };
    let status = response.status().as_u16();
    if let Some(observer) = on_response {
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .filter_map(|(name, val)| {
                let v = val.to_str().ok()?;
                if v.len() <= 512 { Some((name.as_str().to_ascii_lowercase(), v.to_owned())) } else { None }
            })
            .collect();
        observer(status, headers);
    }
    let mut body = response.into_body();
    if !(200..300).contains(&status) {
        let mut text = String::new();
        // An unreadable error body reports as empty, like the SDKs' `(no body)`.
        body.as_reader().read_to_string(&mut text).ok();
        sink(api::run_failure(parser, &RequestFailure::Http { status, body: text }, abort.is_aborted()));
        return;
    }
    let (chunk_sender, chunk_receiver) = mpsc::sync_channel(64);
    spawn_reader(body.into_reader(), chunk_sender);
    let poll_abort = abort.clone();
    let chunks = std::iter::from_fn(move || {
        loop {
            if poll_abort.is_aborted() {
                return None;
            }
            match chunk_receiver.recv_timeout(POLL) {
                Ok(item) => return Some(item),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    });
    let check = || abort.is_aborted();
    api::drive_body(parser, chunks, &check, sink);
}
