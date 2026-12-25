//! Pi's `auth/oauth/callback-server.js`: the browser's redirect back to this computer, or the
//! address the person pastes when the browser cannot reach it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_json::Value;

use super::shared::{LOGIN_CANCELLED, SIGNAL_POLL, first};
use crate::auth_flow::{AuthFailure, AuthInteraction, AuthPrompt};
use crate::pi_remote_catalog::CancelToken;

/// How long a browser may take to send its request line and headers.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CALLBACK_REQUEST_BYTES: u64 = 64 * 1024;

/// Finishes the sign-in with the code (and query) the browser brought. `Err(Refused)` answers
/// that request only: the wait goes on.
pub(crate) type Complete = dyn Fn(String, &str) -> Result<Value, CallbackError> + Send + Sync;

pub(crate) enum CallbackError {
    /// This redirect cannot be used, but another may still come.
    Refused(&'static str),
    /// The sign-in failed.
    Failed(AuthFailure),
}

/// `startOAuthCallbackServer`'s options.
pub(crate) struct CallbackOptions {
    provider: &'static str,
    path: String,
    redirect_host: Option<&'static str>,
    state: Option<String>,
    complete: Arc<Complete>,
    timeout: Option<Duration>,
}

impl CallbackOptions {
    /// Answers `path` and hands over the authorization code.
    pub(crate) fn new(provider: &'static str, path: &str) -> Self {
        Self {
            provider,
            path: path.to_owned(),
            redirect_host: None,
            state: None,
            complete: Arc::new(|code, _| Ok(Value::from(code))),
            timeout: None,
        }
    }
    /// Only a redirect with this state counts.
    pub(crate) fn with_state(mut self, state: &str) -> Self {
        self.state = Some(state.to_owned());
        self
    }
    /// The host the redirect URI names, when it is not the one listened on.
    pub(crate) fn with_redirect_host(mut self, host: &'static str) -> Self {
        self.redirect_host = Some(host);
        self
    }
    /// Finishes the sign-in before the browser gets its page, which then says how it went.
    pub(crate) fn with_complete(
        mut self,
        complete: impl Fn(String, &str) -> Result<Value, CallbackError> + Send + Sync + 'static,
    ) -> Self {
        self.complete = Arc::new(complete);
        self
    }
    /// Gives up after this long.
    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// How the sign-in came back.
#[derive(Debug)]
pub(crate) enum Arrived {
    /// Through the browser: what `complete` made of it.
    Callback(Value),
    /// Pasted by the person.
    Pasted(String),
}

enum Received {
    Callback(Result<Value, AuthFailure>),
    Pasted(Result<String, AuthFailure>),
}

/// The wait for the browser or the person. Dropping it closes the port.
pub(crate) struct CallbackWait {
    server: Option<Server>,
    done: Sender<Received>,
    outcome: Receiver<Received>,
    timeout: Option<(Duration, String)>,
}

impl CallbackWait {
    /// Listens on `host:port`; port 0 is any free one.
    ///
    /// # Errors
    /// When the port cannot be used.
    pub(crate) fn start(host: &str, port: u16, options: CallbackOptions) -> std::io::Result<Self> {
        let (done, outcome) = channel();
        let timeout = options.timeout.map(|time| (time, format!("{} sign-in timed out", options.provider)));
        let server = Server::start(host, port, options, done.clone())?;
        Ok(Self { server: Some(server), done, outcome, timeout })
    }

    /// Only the person can bring the code.
    pub(crate) fn without_server() -> Self {
        let (done, outcome) = channel();
        Self { server: None, done, outcome, timeout: None }
    }

    /// Where the provider sends the browser.
    pub(crate) fn redirect_uri(&self) -> Option<&str> {
        self.server.as_ref().map(|server| server.redirect_uri.as_str())
    }

    /// `waitForCallbackOrManualInput`; without a prompt only the browser can finish. The prompt is
    /// withdrawn once the browser came back.
    pub(crate) fn wait(
        self,
        interaction: &AuthInteraction,
        prompt: Option<AuthPrompt>,
    ) -> Result<Arrived, AuthFailure> {
        let signal = interaction.signal();
        let clock = SystemClock::new();
        let deadline = self.timeout.as_ref().map(|(time, message)| (clock.monotonic() + *time, message));
        let withdrawn = CancelToken::new();
        let claimed = || self.server.as_ref().is_some_and(Server::is_claimed);
        let mut pasted = None;
        if let Some(mut prompt) = prompt {
            prompt.signal = Some(withdrawn.clone());
            let (person, done) = (interaction.clone(), self.done.clone());
            std::thread::spawn(move || done.send(Received::Pasted(person.prompt(prompt))).ok());
        }
        let arrived = loop {
            match self.outcome.recv_timeout(SIGNAL_POLL) {
                Ok(Received::Callback(outcome)) => break outcome.map(Arrived::Callback),
                // A redirect that is being finished already decides.
                Ok(Received::Pasted(input)) if claimed() => pasted = Some(input),
                Ok(Received::Pasted(input)) => break input.map(Arrived::Pasted),
                Err(_) if signal.is_aborted() => break Err(AuthFailure::new(LOGIN_CANCELLED)),
                Err(RecvTimeoutError::Disconnected) => break Err(AuthFailure::new(LOGIN_CANCELLED)),
                Err(RecvTimeoutError::Timeout) => {
                    if !claimed()
                        && let Some(input) = pasted.take()
                    {
                        break input.map(Arrived::Pasted);
                    }
                    if let Some((deadline, message)) = &deadline
                        && clock.monotonic() >= *deadline
                    {
                        break Err(AuthFailure::new(message.as_str()));
                    }
                }
            }
        };
        withdrawn.abort();
        arrived
    }
}

struct Server {
    redirect_uri: String,
    stop: Arc<AtomicBool>,
    callback: Arc<Callback>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(host: &str, port: u16, options: CallbackOptions, done: Sender<Received>) -> std::io::Result<Self> {
        let listener = TcpListener::bind((host, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shown = options.redirect_host.unwrap_or(host);
        let shown = if shown.contains(':') { format!("[{shown}]") } else { shown.to_owned() };
        let redirect_uri = format!("http://{shown}:{port}{}", options.path);
        let stop = Arc::new(AtomicBool::new(false));
        let callback = Arc::new(Callback { options, done: Mutex::new(Some(done)) });
        let (stopped, answering) = (Arc::clone(&stop), Arc::clone(&callback));
        let thread = std::thread::spawn(move || {
            let (_open, never) = channel::<()>();
            while !stopped.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    never.recv_timeout(SIGNAL_POLL).ok();
                    continue;
                };
                // A browser may open a connection it never uses, so each has its own thread.
                let callback = Arc::clone(&answering);
                std::thread::spawn(move || callback.serve(&stream));
            }
        });
        Ok(Self { redirect_uri, stop, callback, thread: Some(thread) })
    }

    fn is_claimed(&self) -> bool {
        self.callback.done.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

struct Callback {
    options: CallbackOptions,
    /// Taken by the redirect that ends the wait.
    done: Mutex<Option<Sender<Received>>>,
}

const BAD_REQUEST: &str = "400 Bad Request";

type Answer = (&'static str, String, Option<(Sender<Received>, Result<Value, AuthFailure>)>);

impl Callback {
    fn serve(&self, stream: &TcpStream) {
        let usable =
            stream.set_nonblocking(false).is_ok() && stream.set_read_timeout(Some(CALLBACK_READ_TIMEOUT)).is_ok();
        let Some(target) = usable.then(|| read_target(stream)).flatten() else { return };
        let (status, page, outcome) = self.answer(&target);
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
            page.len()
        );
        // The page comes first; a browser that left already does not undo the sign-in.
        let mut stream = stream;
        stream.write_all(response.as_bytes()).ok();
        if let Some((done, outcome)) = outcome {
            done.send(Received::Callback(outcome)).ok();
        }
    }

    fn answer(&self, (method, target): &(String, String)) -> Answer {
        let options = &self.options;
        let provider = options.provider;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = query.split('#').next().unwrap_or_default();
        let refused = |message: &str| (BAD_REQUEST, error_page(message, None), None);
        if method != "GET" || path != options.path {
            return ("404 Not Found", error_page("Callback route not found.", None), None);
        }
        if options.state.is_some() && first(query, "state") != options.state {
            return refused("State mismatch.");
        }
        let take = || self.done.lock().unwrap_or_else(PoisonError::into_inner).take();
        let handled = || ("409 Conflict", error_page("This sign-in has already been handled.", None), None);
        if let Some(error) = first(query, "error").filter(|error| !error.is_empty()) {
            let Some(done) = take() else { return handled() };
            let description = first(query, "error_description").unwrap_or(error);
            let page = error_page(&format!("{provider} authorization failed."), Some(&description));
            let failure = AuthFailure::new(format!("{provider} authorization failed: {description}"));
            return (BAD_REQUEST, page, Some((done, Err(failure))));
        }
        let Some(code) = first(query, "code").filter(|code| !code.is_empty()) else {
            return refused("Missing authorization code.");
        };
        let Some(done) = take() else { return handled() };
        match (options.complete)(code, query) {
            Ok(value) => {
                let message =
                    format!("Your {provider} account is connected to Aiden Agent. You can close this window.");
                let page = page("Aiden Agent sign-in successful", &message, None);
                ("200 OK", page, Some((done, Ok(value))))
            }
            Err(CallbackError::Refused(message)) => {
                *self.done.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
                refused(message)
            }
            Err(CallbackError::Failed(failure)) => {
                let page = error_page(&format!("{provider} sign-in failed."), Some(&failure.message));
                ("502 Bad Gateway", page, Some((done, Err(failure))))
            }
        }
    }
}

/// The request's method and target, once its headers have been read.
fn read_target(stream: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream.take(MAX_CALLBACK_REQUEST_BYTES));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let target = (parts.next()?.to_owned(), parts.next()?.to_owned());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 || header.trim_end().is_empty() {
            return Some(target);
        }
    }
}

fn escape_html(value: &str) -> String {
    let value = value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    value.replace('"', "&quot;").replace('\'', "&#39;")
}

fn error_page(message: &str, details: Option<&str>) -> String {
    page("Aiden Agent sign-in failed", message, details)
}

/// `renderPage`, without Pi's embedded logo.
fn page(heading: &str, message: &str, details: Option<&str>) -> String {
    let (heading, message) = (escape_html(heading), escape_html(message));
    let details = details.map(|text| format!("<p><code>{}</code></p>", escape_html(text))).unwrap_or_default();
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{heading}</title><style>\
         html{{color-scheme:dark}}body{{margin:0;min-height:100vh;display:flex;align-items:center;\
         justify-content:center;background:#09090b;color:#fafafa;font-family:system-ui,sans-serif;\
         text-align:center}}p{{color:#a1a1aa}}</style></head><body><main><h1>{heading}</h1><p>{message}</p>\
         {details}</main></body></html>"
    )
}
