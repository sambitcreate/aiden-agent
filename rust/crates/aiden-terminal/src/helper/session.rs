//! One shell in the PTY helper, as one window shows it.
//!
//! A thread starts or attaches to the shell and hands its output to a [`Sink`]; another sends
//! what is typed, in order. Detaching ends both and leaves the shell running. Nothing here waits
//! for the helper on the caller's thread except [`DetachedSession::settle`].

use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use aiden_core::{IdSource, RandomIds};

use super::client::{Attachment, HandedSession, HelperError, PtyHelper};
use super::protocol::{CreatePty, ProcessInfo, StreamEvent, StreamFrame, read_stream_frame};

/// Pasted text goes in pieces, so one frame never holds all of it.
const INPUT_FRAME_BYTES: usize = 64 * 1024;

/// What a session does with what its shell sends. Called on the session's thread, in order.
pub trait Sink: Send {
    /// The shell runs. Called before any output, and again after a lost connection.
    fn started(&mut self, process: &ProcessInfo);
    /// Replaces the screen with the one the helper kept, at this size.
    fn restore(&mut self, checkpoint: &[u8], cols: u16, rows: u16);
    /// Output already in the restored screen that this app has not saved to history.
    fn missed(&mut self, bytes: &[u8]);
    /// New output. `answer` is whether the terminal's replies to it are owed to the program; the
    /// helper has already sent the others.
    fn output(&mut self, bytes: &[u8], answer: bool);
    fn exited(&mut self);
    /// The shell never started, or went down with its helper.
    fn failed(&mut self, error: &HelperError);
    /// The shell runs on, but nothing more will come from it here. Returns whether the session is
    /// still held, so its owner can [`HelperSession::detach`] it to find the shell again. If not,
    /// the shell is ended.
    fn lost(&mut self, error: &HelperError) -> bool;
}

/// Which shell a session shows.
#[derive(Debug)]
pub enum Start {
    Create(CreatePty),
    /// One the helper already runs, in this app or handed over by the last one.
    Resume(DetachedSession),
}

enum Typed {
    Input(Vec<u8>),
    Resize(u16, u16),
    Close,
}

struct Shared {
    helper: Arc<PtyHelper>,
    attachment_id: String,
    /// The shell's id, once it has one.
    id: Mutex<Option<u64>>,
    /// Output handed to the sink so far.
    read_to: AtomicU64,
    detached: AtomicBool,
    closing: AtomicBool,
    stream: Mutex<Option<UnixStream>>,
}

/// A window's hold on one helper shell. Dropping it detaches, unless it is closing.
pub struct HelperSession {
    shared: Arc<Shared>,
    typed: Sender<Typed>,
    output: Option<JoinHandle<()>>,
}

/// A shell no window shows, running in the helper.
#[derive(Debug)]
pub struct DetachedSession {
    helper: Arc<PtyHelper>,
    /// Someone typed in it, so closing it asks first.
    pub typed: bool,
    origin: Origin,
}

enum Origin {
    /// This app showed it. Its last output may still be on the way to the old sink.
    Window(Arc<Shared>, Option<JoinHandle<()>>),
    Handed(HandedSession),
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Window(shared, _) => f.debug_tuple("Window").field(&*lock(&shared.id)).finish(),
            Self::Handed(handed) => f.debug_tuple("Handed").field(handed).finish(),
        }
    }
}

impl DetachedSession {
    /// A shell the last app handed over.
    pub fn handed(helper: Arc<PtyHelper>, session: HandedSession) -> Self {
        Self { helper, typed: session.typed, origin: Origin::Handed(session) }
    }

    pub fn helper(&self) -> Arc<PtyHelper> {
        Arc::clone(&self.helper)
    }

    /// Waits until what the window was given has reached its sink, then says how to find the
    /// shell. `None` if it never started.
    pub fn settle(self) -> Option<HandedSession> {
        match self.origin {
            Origin::Handed(handed) => Some(handed),
            Origin::Window(shared, output) => {
                if let Some(output) = output {
                    drop(output.join());
                }
                let id = *lock(&shared.id);
                Some(HandedSession { id: id?, read_to: shared.read_to.load(Ordering::SeqCst), typed: self.typed })
            }
        }
    }

    /// Hangs the shell up in the background, and calls `gone` once it has ended.
    pub fn close(self, gone: impl FnOnce() + Send + 'static) {
        let closing = move || {
            let helper = Arc::clone(&self.helper);
            if let Some(session) = self.settle() {
                helper.end(session.id);
            }
            gone();
        };
        drop(std::thread::Builder::new().name("aiden-terminal-close".to_owned()).spawn(closing));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl std::fmt::Debug for HelperSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperSession").field("id", &self.id()).finish_non_exhaustive()
    }
}

impl HelperSession {
    /// Starts or attaches in the background; `sink` hears how it went. `size` is the size the
    /// window shows. Without one a running shell keeps its own until [`Self::resize`].
    pub fn open(
        helper: Arc<PtyHelper>,
        start: Start,
        size: Option<(u16, u16)>,
        mut sink: Box<dyn Sink>,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            helper,
            attachment_id: RandomIds.uuid(),
            id: Mutex::new(None),
            read_to: AtomicU64::new(0),
            detached: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            stream: Mutex::new(None),
        });
        let (typed, inputs) = channel();
        let running = Arc::clone(&shared);
        let output = std::thread::Builder::new().name("aiden-terminal-helper".to_owned()).spawn(move || {
            if let Err(error) = running.run(start, size, inputs, &mut *sink)
                && !running.detached.load(Ordering::SeqCst)
            {
                running.give_up(&error, &mut *sink);
            }
        })?;
        Ok(Self { shared, typed, output: Some(output) })
    }

    pub fn id(&self) -> Option<u64> {
        *lock(&self.shared.id)
    }

    pub fn write(&self, bytes: &[u8]) {
        self.typist().write(bytes);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        drop(self.typed.send(Typed::Resize(cols, rows)));
    }

    pub fn typist(&self) -> Typist {
        Typist(self.typed.clone())
    }

    /// Hangs the shell up. The sink hears [`Sink::exited`] once it is gone.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        drop(self.typed.send(Typed::Close));
    }

    /// Stops showing the shell and leaves it running. `typed` is whether someone typed in it.
    pub fn detach(mut self, typed: bool) -> DetachedSession {
        self.let_go();
        let helper = Arc::clone(&self.shared.helper);
        DetachedSession { helper, typed, origin: Origin::Window(Arc::clone(&self.shared), self.output.take()) }
    }

    fn let_go(&self) {
        self.shared.detached.store(true, Ordering::SeqCst);
        if let Some(stream) = lock(&self.shared.stream).take() {
            drop(stream.shutdown(Shutdown::Both));
        }
    }
}

impl Drop for HelperSession {
    fn drop(&mut self) {
        // A closing session's thread stays to hear the shell end.
        if !self.shared.closing.load(Ordering::SeqCst) {
            self.let_go();
        }
    }
}

/// Types into a session, for the terminal's own replies to its program.
#[derive(Clone)]
pub struct Typist(Sender<Typed>);

impl Typist {
    pub fn write(&self, bytes: &[u8]) {
        for piece in bytes.chunks(INPUT_FRAME_BYTES) {
            drop(self.0.send(Typed::Input(piece.to_vec())));
        }
    }
}

fn pty_size(process: &ProcessInfo) -> (u16, u16) {
    process.pty.as_ref().map_or((80, 24), |pty| (pty.cols, pty.rows))
}

impl Shared {
    fn run(
        self: &Arc<Self>,
        start: Start,
        size: Option<(u16, u16)>,
        inputs: Receiver<Typed>,
        sink: &mut dyn Sink,
    ) -> Result<(), HelperError> {
        let mut attachment = match start {
            Start::Create(request) => {
                let process = self.helper.create(&request)?;
                *lock(&self.id) = Some(process.id);
                sink.started(&process);
                // Everything so far came before anyone was attached: the helper answered it.
                let attachment = self.helper.attach(process.id, &self.attachment_id, 0, false)?;
                sink.output(&attachment.replay, false);
                self.read_past(&attachment);
                attachment
            }
            Start::Resume(session) => {
                let gone = || HelperError::Request("The terminal is no longer running.".to_owned());
                let session = session.settle().ok_or_else(gone)?;
                *lock(&self.id) = Some(session.id);
                self.read_to.store(session.read_to, Ordering::SeqCst);
                self.reattach(session.id, sink)?
            }
        };
        let id = attachment.process.id;
        let own_size = pty_size(&attachment.process);
        let typist = Arc::clone(self);
        let typing = std::thread::Builder::new().name("aiden-terminal-input".to_owned());
        typing
            .spawn(move || typist.type_inputs(id, size, own_size, &inputs))
            .map_err(|error| HelperError::Spawn(error.to_string()))?;
        loop {
            if self.follow(attachment, sink) {
                drop(self.helper.terminate(id));
                sink.exited();
                return Ok(());
            }
            if self.detached.load(Ordering::SeqCst) {
                return Ok(());
            }
            // The connection broke but the shell may be fine.
            attachment = self.reattach(id, sink)?;
        }
    }

    /// Shows the shell from the helper's own screen. That screen has all the output the helper
    /// got while nobody was attached; what it no longer keeps is missing from history only.
    fn reattach(&self, id: u64, sink: &mut dyn Sink) -> Result<Attachment, HelperError> {
        let attachment = self.helper.attach(id, &self.attachment_id, self.read_to.load(Ordering::SeqCst), true)?;
        sink.started(&attachment.process);
        let (cols, rows) = pty_size(&attachment.process);
        sink.restore(attachment.checkpoint.as_deref().unwrap_or_default(), cols, rows);
        sink.missed(&attachment.replay);
        self.read_past(&attachment);
        Ok(attachment)
    }

    /// Tells `sink` how a session that cannot go on ends.
    fn give_up(&self, error: &HelperError, sink: &mut dyn Sink) {
        let id = *lock(&self.id);
        match id {
            Some(id) if self.helper.still_runs(id) => {
                if !sink.lost(error) {
                    self.helper.end(id);
                    sink.exited();
                }
            }
            // It ended before the window came back to it.
            Some(_) if matches!(error, HelperError::Request(_)) => sink.exited(),
            _ => sink.failed(error),
        }
    }

    fn read_past(&self, attachment: &Attachment) {
        let end = attachment.replay_from + attachment.replay.len() as u64;
        self.read_to.store(end, Ordering::SeqCst);
    }

    /// Hands output to `sink` until the shell exits (`true`) or the connection ends.
    fn follow(&self, attachment: Attachment, sink: &mut dyn Sink) -> bool {
        let Ok(mut stream) = attachment.stream.try_clone() else { return false };
        *lock(&self.stream) = Some(attachment.stream);
        if self.detached.load(Ordering::SeqCst) {
            return false;
        }
        while let Ok(Some(frame)) = read_stream_frame(&mut stream) {
            match frame {
                StreamFrame::Output { end, data, .. } => {
                    sink.output(&data, true);
                    self.read_to.store(end, Ordering::SeqCst);
                }
                StreamFrame::Event(StreamEvent::Exited { .. }) => return true,
                // One window controls each shell, so nobody else sizes it.
                StreamFrame::Event(StreamEvent::Resized { .. } | StreamEvent::ControllerChanged { .. }) => {}
            }
        }
        false
    }

    fn type_inputs(&self, id: u64, shown: Option<(u16, u16)>, own: (u16, u16), inputs: &Receiver<Typed>) {
        if let Some(size) = shown {
            // The window may have been resized while the shell started.
            drop(self.helper.resize(id, &self.attachment_id, size));
        }
        let mut size = shown.unwrap_or(own);
        for typed in inputs {
            // A refusal means the shell is gone or going, which the output side reports.
            drop(match typed {
                Typed::Input(bytes) => self.helper.input(id, &self.attachment_id, size, &bytes),
                Typed::Resize(cols, rows) => {
                    size = (cols, rows);
                    self.helper.resize(id, &self.attachment_id, size)
                }
                Typed::Close => self.helper.terminate(id),
            });
        }
    }
}
