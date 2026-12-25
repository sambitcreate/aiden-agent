//! Read Aloud's audio output. Rune has no audio device, so the Web Audio context
//! [`aiden_tts::TtsPlayer`] schedules on is the system player (`afplay` on macOS; `pw-play`,
//! `paplay` or `aplay` on Linux), one WAV segment at a time.
//!
//! Generated speech never stays on disk: a segment is handed over as the player's standard input
//! from a private file that is already unlinked when the player starts.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_tts::{AudioContextPort, AudioContextState, AudioSourcePort, DecodedAudioBuffer, validate_wav_container};

/// How often a playing segment's process is checked for its end.
const PLAYER_POLL: Duration = Duration::from_millis(25);

type EndedCallback = Box<dyn FnOnce() + Send + 'static>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct SourceState {
    on_ended: Option<EndedCallback>,
    stopped: bool,
    ended: bool,
}

/// One decoded segment (`AudioBufferSourceNode`).
struct SystemAudioSource {
    shared: Arc<Shared>,
    wav: Vec<u8>,
    state: Mutex<SourceState>,
}

impl SystemAudioSource {
    fn finish(&self) {
        let callback = {
            let mut state = locked(&self.state);
            state.ended = true;
            state.on_ended.take()
        };
        if let Some(callback) = callback {
            callback();
        }
    }
}

/// The source the context hands out: it queues itself when it starts.
struct SourceHandle(Arc<SystemAudioSource>);

impl AudioSourcePort for SourceHandle {
    fn connect(&self) {}

    fn disconnect(&self) {}

    // Segments play back to back, so the schedule's start times only fix the order.
    fn start(&self, _at_seconds: f64) {
        let shared = &self.0.shared;
        let mut inner = locked(&shared.inner);
        if inner.state != AudioContextState::Closed {
            inner.queue.push_back(Arc::clone(&self.0));
        }
        drop(inner);
        shared.changed.notify_all();
    }

    fn stop(&self) {
        locked(&self.0.state).stopped = true;
        self.0.shared.changed.notify_all();
    }

    fn set_on_ended(&self, callback: Option<EndedCallback>) {
        let late = {
            let mut state = locked(&self.0.state);
            if state.ended {
                callback
            } else {
                state.on_ended = callback;
                None
            }
        };
        // The segment already ended while the player was still being told about it.
        if let Some(callback) = late {
            callback();
        }
    }
}

struct Inner {
    state: AudioContextState,
    decoded: Option<Vec<u8>>,
    queue: VecDeque<Arc<SystemAudioSource>>,
    child: Option<Child>,
    failed: bool,
}

struct Shared {
    program: String,
    scratch: PathBuf,
    /// Started with the context: `currentTime` is its elapsed time.
    clock: aiden_core::SystemClock,
    inner: Mutex<Inner>,
    changed: Condvar,
}

/// An `AudioContext` over the system player.
pub struct SystemAudioContext {
    shared: Arc<Shared>,
}

impl SystemAudioContext {
    /// Opens a context that plays through `program`, staging segments under `scratch`.
    ///
    /// # Errors
    /// The playback thread could not start.
    pub fn open(program: impl Into<String>, scratch: PathBuf) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            program: program.into(),
            scratch,
            clock: aiden_core::SystemClock::default(),
            inner: Mutex::new(Inner {
                state: AudioContextState::Running,
                decoded: None,
                queue: VecDeque::new(),
                child: None,
                failed: false,
            }),
            changed: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("read-aloud-audio".to_owned())
            .spawn(move || worker.run())
            .map_err(|e| e.to_string())?;
        Ok(Self { shared })
    }
}

impl Drop for SystemAudioContext {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl AudioContextPort for SystemAudioContext {
    fn state(&self) -> AudioContextState {
        locked(&self.shared.inner).state
    }

    fn current_time(&self) -> f64 {
        aiden_core::Clock::monotonic(&self.shared.clock).as_secs_f64()
    }

    fn resume(&self) -> Result<(), String> {
        self.shared.set_running(true)
    }

    fn suspend(&self) -> Result<(), String> {
        self.shared.set_running(false)
    }

    fn close(&self) -> Result<(), String> {
        self.shared.close();
        Ok(())
    }

    fn decode_audio_data(&self, wav_bytes: &[u8]) -> Result<DecodedAudioBuffer, String> {
        let info = validate_wav_container(wav_bytes).map_err(|e| e.message)?;
        let bytes_per_second =
            f64::from(info.sample_rate) * f64::from(info.channels) * f64::from(info.bits_per_sample) / 8.0;
        if bytes_per_second <= 0.0 {
            return Err("Audio container is not playable.".to_owned());
        }
        let mut inner = locked(&self.shared.inner);
        if inner.failed {
            return Err("The system audio player stopped working.".to_owned());
        }
        inner.decoded = Some(wav_bytes.to_vec());
        Ok(DecodedAudioBuffer { duration: f64::from(info.data_bytes) / bytes_per_second })
    }

    /// A source for the segment decoded last: the player decodes and schedules one at a time.
    fn create_buffer_source(&self) -> Arc<dyn AudioSourcePort> {
        let wav = locked(&self.shared.inner).decoded.take().unwrap_or_default();
        Arc::new(SourceHandle(Arc::new(SystemAudioSource {
            shared: Arc::clone(&self.shared),
            wav,
            state: Mutex::new(SourceState::default()),
        })))
    }
}

impl Shared {
    fn run(&self) {
        loop {
            let source = {
                let mut inner = locked(&self.inner);
                loop {
                    match inner.state {
                        AudioContextState::Closed => return,
                        AudioContextState::Running => {
                            if let Some(source) = inner.queue.pop_front() {
                                break source;
                            }
                        }
                        AudioContextState::Suspended => {}
                    }
                    inner = self.changed.wait(inner).unwrap_or_else(PoisonError::into_inner);
                }
            };
            if !locked(&source.state).stopped && self.play(&source).is_err() {
                locked(&self.inner).failed = true;
            }
            source.finish();
        }
    }

    /// Plays one segment to its end, a stop, or the context closing.
    fn play(&self, source: &SystemAudioSource) -> std::io::Result<()> {
        let input = unlinked_file(&self.scratch, &source.wav)?;
        let mut inner = locked(&self.inner);
        if inner.state == AudioContextState::Closed {
            return Ok(());
        }
        let child = Command::new(&self.program)
            .arg("/dev/stdin")
            .stdin(Stdio::from(input))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn_locked()?;
        if inner.state == AudioContextState::Suspended {
            signal(&child, Signal::Pause)?;
        }
        inner.child = Some(child);
        loop {
            let stop = inner.state == AudioContextState::Closed || locked(&source.state).stopped;
            let Some(child) = inner.child.as_mut() else { return Ok(()) };
            if stop {
                child.kill()?;
                child.wait()?;
                inner.child = None;
                return Ok(());
            }
            if let Some(status) = child.try_wait()? {
                inner.child = None;
                return if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other("the system audio player failed"))
                };
            }
            inner = self.changed.wait_timeout(inner, PLAYER_POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn set_running(&self, running: bool) -> Result<(), String> {
        let mut inner = locked(&self.inner);
        if inner.state == AudioContextState::Closed {
            return Err("Audio playback is closed.".to_owned());
        }
        if let Some(child) = &inner.child {
            signal(child, if running { Signal::Resume } else { Signal::Pause }).map_err(|e| e.to_string())?;
        }
        inner.state = if running { AudioContextState::Running } else { AudioContextState::Suspended };
        drop(inner);
        self.changed.notify_all();
        Ok(())
    }

    fn close(&self) {
        let mut inner = locked(&self.inner);
        inner.state = AudioContextState::Closed;
        inner.queue.clear();
        inner.decoded = None;
        // Silence is immediate; the playback thread reaps the process.
        if let Some(child) = inner.child.as_mut()
            && child.kill().is_err()
        {
            // Already ended.
        }
        drop(inner);
        self.changed.notify_all();
    }
}

enum Signal {
    Pause,
    Resume,
}

/// Pauses or continues the player in place (`AudioContext.suspend` / `resume`).
#[cfg(unix)]
fn signal(child: &Child, signal: Signal) -> std::io::Result<()> {
    let signal = match signal {
        Signal::Pause => rustix::process::Signal::STOP,
        Signal::Resume => rustix::process::Signal::CONT,
    };
    rustix::process::kill_process(rustix::process::Pid::from_child(child), signal)?;
    Ok(())
}

#[cfg(not(unix))]
fn signal(_child: &Child, _signal: Signal) -> std::io::Result<()> {
    Err(std::io::Error::other("pausing playback is not supported here"))
}

/// `bytes` as an open file with no name left on disk, readable only by this user while it had one.
fn unlinked_file(dir: &std::path::Path, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    use std::io::Write as _;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(".read-aloud-{}-{}.wav", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut writer = options.open(&path)?;
    let reader = std::fs::File::open(&path);
    let removed = std::fs::remove_file(&path);
    let reader = reader?;
    removed?;
    writer.write_all(bytes)?;
    Ok(reader)
}

#[cfg(all(test, unix))]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// 10 ms of silence at 24 kHz.
    fn wav() -> Vec<u8> {
        aiden_voice::wav_audio::encode_mono_int16_wav(&[0i16; 240], 24_000)
    }

    /// A stand-in player: it copies what it is given to `out`, then runs `then`.
    fn player(dir: &std::path::Path, then: &str) -> (String, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let (script, out) = (dir.join("player.sh"), dir.join("played.wav"));
        std::fs::write(&script, format!("#!/bin/sh\n/bin/cat \"$1\" > '{}'\n{then}\n", out.display())).expect("script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
        (script.to_string_lossy().into_owned(), out)
    }

    fn start(context: &SystemAudioContext) -> (Arc<dyn AudioSourcePort>, std::sync::mpsc::Receiver<()>) {
        context.decode_audio_data(&wav()).expect("decodes");
        let source = context.create_buffer_source();
        let (tx, rx) = channel();
        source.start(0.0);
        source.set_on_ended(Some(Box::new(move || {
            let _ = tx.send(()).ok();
        })));
        (source, rx)
    }

    #[test]
    fn a_segment_reaches_the_player_and_leaves_no_file_behind() {
        let dir = tempfile::tempdir().expect("dir");
        let (program, out) = player(dir.path(), "exit 0");
        let scratch = dir.path().join("scratch");
        let context = SystemAudioContext::open(program, scratch.clone()).expect("opens");
        let (_source, ended) = start(&context);
        ended.recv_timeout(Duration::from_secs(20)).expect("the segment ends");
        assert_eq!(std::fs::read(out).expect("played"), wav());
        assert_eq!(std::fs::read_dir(scratch).expect("scratch").count(), 0, "speech stays off the disk");
    }

    #[test]
    fn a_suspended_context_holds_its_segment_until_it_resumes() {
        let dir = tempfile::tempdir().expect("dir");
        let (program, _out) = player(dir.path(), "exit 0");
        let context = SystemAudioContext::open(program, dir.path().join("scratch")).expect("opens");
        context.suspend().expect("suspends");
        let (_source, ended) = start(&context);
        assert!(ended.recv_timeout(Duration::from_millis(200)).is_err(), "nothing plays while paused");
        context.resume().expect("resumes");
        ended.recv_timeout(Duration::from_secs(20)).expect("the segment ends after resuming");
    }

    #[test]
    fn closing_kills_the_player_at_once() {
        let dir = tempfile::tempdir().expect("dir");
        let (program, out) = player(dir.path(), "exec /bin/sleep 600");
        let context = SystemAudioContext::open(program, dir.path().join("scratch")).expect("opens");
        let (_source, ended) = start(&context);
        let started = (0..4_000).any(|_| {
            assert!(ended.recv_timeout(Duration::from_millis(5)).is_err(), "the player is still running");
            out.exists()
        });
        assert!(started, "the player never started");
        context.close().expect("closes");
        ended.recv_timeout(Duration::from_secs(20)).expect("the playback thread lets go");
        assert_eq!(context.state(), AudioContextState::Closed);
    }

    #[test]
    fn a_player_that_cannot_run_fails_the_next_segment() {
        let dir = tempfile::tempdir().expect("dir");
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        let context = SystemAudioContext::open(missing, dir.path().join("scratch")).expect("opens");
        let (_source, ended) = start(&context);
        ended.recv_timeout(Duration::from_secs(20)).expect("the segment settles");
        assert!(context.decode_audio_data(&wav()).is_err());
    }
}
