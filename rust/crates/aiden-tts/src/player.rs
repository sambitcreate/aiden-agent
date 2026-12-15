//! Read-aloud playback scheduling (`renderer/lib/tts-player.ts`).

use std::sync::{Arc, Mutex};

pub const WARM_BUFFER_SECONDS: f64 = 0.08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContextState {
    Suspended,
    Running,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedAudioBuffer {
    pub duration: f64,
}

pub trait AudioSourcePort: Send + Sync {
    fn connect(&self);
    fn disconnect(&self);
    fn start(&self, at_seconds: f64);
    fn stop(&self);
    fn set_on_ended(&self, cb: Option<Box<dyn FnOnce() + Send + 'static>>);
}

pub trait AudioContextPort: Send + Sync {
    fn state(&self) -> AudioContextState;
    fn current_time(&self) -> f64;
    fn resume(&self) -> Result<(), String>;
    fn suspend(&self) -> Result<(), String>;
    fn close(&self) -> Result<(), String>;
    fn decode_audio_data(&self, wav_bytes: &[u8]) -> Result<DecodedAudioBuffer, String>;
    fn create_buffer_source(&self) -> Arc<dyn AudioSourcePort>;
}

struct PlayerInner {
    context: Option<Arc<dyn AudioContextPort>>,
    scheduled_sources: Vec<(u64, Arc<dyn AudioSourcePort>)>,
    next_source_id: u64,
    next_start_time: f64,
    played_segments: usize,
    playing: bool,
    stopped: bool,
    paused: bool,
}

impl crate::client::TtsClientPlayer for TtsPlayer {
    fn prime(&self) -> Result<(), String> {
        Self::prime(self)
    }
    fn play_segment(&self, index: usize, bytes: &[u8]) -> Result<(), String> {
        Self::play_segment(self, index, bytes)
    }
    fn pause(&self) -> Result<(), String> {
        Self::pause(self)
    }
    fn resume(&self) -> Result<(), String> {
        Self::resume(self)
    }
    fn stop(&self) {
        Self::stop(self);
    }
    fn is_playing(&self) -> bool {
        Self::is_playing(self)
    }
    fn segments_played(&self) -> usize {
        Self::segments_played(self)
    }
}

type SegmentEndedCallback = Arc<dyn Fn(usize) + Send + Sync>;

pub struct TtsPlayer {
    inner: Arc<Mutex<PlayerInner>>,
    factory: Arc<dyn Fn() -> Result<Arc<dyn AudioContextPort>, String> + Send + Sync>,
    on_segment_ended: Option<SegmentEndedCallback>,
}

impl TtsPlayer {
    pub fn new(
        factory: Arc<dyn Fn() -> Result<Arc<dyn AudioContextPort>, String> + Send + Sync>,
        on_segment_ended: Option<SegmentEndedCallback>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PlayerInner {
                context: None,
                scheduled_sources: Vec::new(),
                next_source_id: 1,
                next_start_time: 0.0,
                played_segments: 0,
                playing: false,
                stopped: false,
                paused: false,
            })),
            factory,
            on_segment_ended,
        }
    }

    pub fn prime(&self) -> Result<(), String> {
        let context = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return Ok(());
            }
            match &inner.context {
                Some(ctx) => Arc::clone(ctx),
                None => {
                    let created = (self.factory)()?;
                    inner.context = Some(Arc::clone(&created));
                    created
                }
            }
        };
        if context.state() == AudioContextState::Suspended {
            context.resume()?;
        }
        Ok(())
    }

    pub fn is_playing(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).playing
    }

    pub fn segments_played(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).played_segments
    }

    pub fn play_segment(&self, index: usize, wav_bytes: &[u8]) -> Result<(), String> {
        let context = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return Ok(());
            }
            inner.context.clone().ok_or_else(|| "Audio playback is unavailable in this window.".to_owned())?
        };

        let decoded = context.decode_audio_data(wav_bytes)?;

        let (source, source_id) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return Ok(());
            }
            let same_ctx = inner.context.as_ref().is_some_and(|c| Arc::ptr_eq(c, &context));
            if !same_ctx {
                return Ok(());
            }
            let source = context.create_buffer_source();
            source.connect();
            let start_at = (context.current_time() + WARM_BUFFER_SECONDS).max(inner.next_start_time);
            source.start(start_at);
            inner.next_start_time = start_at + decoded.duration;
            let sid = inner.next_source_id;
            inner.next_source_id += 1;
            inner.scheduled_sources.push((sid, Arc::clone(&source)));
            inner.playing = !inner.paused;
            (source, sid)
        };

        let inner_weak = Arc::downgrade(&self.inner);
        let ctx_for_cb = Arc::clone(&context);
        let src_for_cb = Arc::clone(&source);
        let on_ended = self.on_segment_ended.clone();
        source.set_on_ended(Some(Box::new(move || {
            let Some(inner_arc) = inner_weak.upgrade() else {
                return;
            };
            let should_notify = {
                let mut inner = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
                let same_ctx = inner.context.as_ref().is_some_and(|c| Arc::ptr_eq(c, &ctx_for_cb));
                if inner.stopped || !same_ctx {
                    false
                } else {
                    src_for_cb.disconnect();
                    inner.scheduled_sources.retain(|(id, _)| *id != source_id);
                    inner.played_segments = inner.played_segments.max(index + 1);
                    inner.playing = !inner.paused && !inner.scheduled_sources.is_empty();
                    true
                }
            };
            if should_notify && let Some(cb) = on_ended {
                cb(index);
            }
        })));

        Ok(())
    }

    pub fn pause(&self) -> Result<(), String> {
        let context = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.paused = true;
            inner.playing = false;
            inner.context.clone()
        };
        if let Some(ctx) = context
            && ctx.state() == AudioContextState::Running
        {
            ctx.suspend()?;
        }
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).playing = false;
        Ok(())
    }

    pub fn resume(&self) -> Result<(), String> {
        let context = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return Ok(());
            }
            inner.context.clone()
        };
        if let Some(ctx) = context
            && ctx.state() == AudioContextState::Suspended
        {
            ctx.resume()?;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped {
            return Ok(());
        }
        inner.paused = false;
        inner.playing = !inner.scheduled_sources.is_empty();
        Ok(())
    }

    pub fn stop(&self) {
        let (sources, context) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopped = true;
            let sources: Vec<Arc<dyn AudioSourcePort>> = inner.scheduled_sources.drain(..).map(|(_, s)| s).collect();
            inner.next_start_time = 0.0;
            inner.played_segments = 0;
            inner.playing = false;
            (sources, inner.context.take())
        };
        for src in sources {
            src.set_on_ended(None);
            src.stop();
            src.disconnect();
        }
        if let Some(ctx) = context
            && ctx.state() != AudioContextState::Closed
        {
            drop(ctx.close());
        }
    }
}
