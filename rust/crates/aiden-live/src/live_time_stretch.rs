//! Ported from renderer/lib/live-time-stretch.test.ts (implementation: `renderer/lib/live-time-stretch.ts`)

const DEFAULT_FRAME: usize = 720;
const DEFAULT_SEEK: usize = 120;

/// Options for [`LiveTimeStretcher`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LiveTimeStretchOptions {
    /// Frame size in samples (even, at least 16).
    pub frame_size: Option<usize>,
    /// How far a frame may slide to line up (at most half a frame).
    pub seek_range: Option<usize>,
}

/// Pitch-preserving WSOLA time stretcher for 24 kHz mono speech.
pub struct LiveTimeStretcher {
    frame: usize,
    hop: usize,
    seek: usize,
    window: Vec<f32>,
    speed_value: f64,
    buffer: Vec<f32>,
    buffer_start: i64,
    next_analysis: f64,
    previous_start: Option<i64>,
    tail: Vec<f32>,
}

impl LiveTimeStretcher {
    /// Creates a stretcher; panics on an invalid frame size (`Time-stretch frames must be an even number of samples.`).
    pub fn new(options: LiveTimeStretchOptions) -> Self {
        let frame = options.frame_size.unwrap_or(DEFAULT_FRAME);
        assert!(frame >= 16 && frame.is_multiple_of(2), "Time-stretch frames must be an even number of samples.");
        let hop = frame / 2;
        let seek = options.seek_range.unwrap_or(DEFAULT_SEEK).min(hop);
        let window =
            (0..frame).map(|n| 0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / frame as f64).cos() as f32).collect();
        Self {
            frame,
            hop,
            seek,
            window,
            speed_value: 1.0,
            buffer: Vec::new(),
            buffer_start: 0,
            next_analysis: 0.0,
            previous_start: None,
            tail: Vec::new(),
        }
    }

    /// Current speed.
    pub fn speed(&self) -> f64 {
        self.speed_value
    }

    /// Changes speed from the next frame on.
    pub fn set_speed(&mut self, speed: f64) -> Result<(), String> {
        if !speed.is_finite() || speed <= 0.0 {
            return Err("Speed must be a positive number.".to_owned());
        }
        self.speed_value = speed;
        Ok(())
    }

    /// True while input or an unfinished frame is held back.
    pub fn pending(&self) -> bool {
        !self.buffer.is_empty() || !self.tail.is_empty()
    }

    /// Stretches one chunk.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.speed_value == 1.0 && !self.pending() {
            return input.to_vec();
        }
        self.append(input);
        if self.speed_value == 1.0 {
            return self.drain();
        }
        let mut out: Vec<f32> = Vec::new();
        let analysis_hop = self.hop as f64 * self.speed_value;
        loop {
            let nominal = self.next_analysis.round() as i64;
            let end = self.buffer_start + self.buffer.len() as i64;
            if nominal + self.seek as i64 + self.frame as i64 > end {
                break;
            }
            let start = match self.previous_start {
                None => nominal,
                Some(previous) => self.best_start(nominal, previous + self.hop as i64),
            };
            let base = (start - self.buffer_start) as usize;
            let mut head = vec![0f32; self.hop];
            let mut next_tail = vec![0f32; self.hop];
            for n in 0..self.hop {
                let sample = self.buffer[base + n];
                let rising = match self.previous_start {
                    None => sample,
                    Some(_) => sample * self.window[n],
                };
                head[n] = rising + self.tail.get(n).copied().unwrap_or(0.0);
                next_tail[n] = self.buffer[base + self.hop + n] * self.window[self.hop + n];
            }
            out.extend_from_slice(&head);
            self.tail = next_tail;
            self.previous_start = Some(start);
            self.next_analysis += analysis_hop;
        }
        self.trim();
        out
    }

    /// Emits everything held back, unstretched, and starts a new stream.
    pub fn drain(&mut self) -> Vec<f32> {
        let mut out: Vec<f32> = Vec::new();
        if self.previous_start.is_none() {
            let from = ((self.next_analysis.round() as i64) - self.buffer_start).max(0) as usize;
            if from < self.buffer.len() {
                out.extend_from_slice(&self.buffer[from..]);
            }
        } else {
            let previous = self.previous_start.unwrap_or(0);
            let from = ((previous + self.hop as i64 - self.buffer_start).max(0)) as usize;
            let rest: &[f32] = if from < self.buffer.len() { &self.buffer[from..] } else { &[] };
            let length = rest.len().max(self.tail.len());
            let mut joined = vec![0f32; length];
            for (n, sample) in joined.iter_mut().enumerate() {
                let fade_in = if n < self.hop { self.window[n] } else { 1.0 };
                *sample = rest.get(n).copied().unwrap_or(0.0) * fade_in + self.tail.get(n).copied().unwrap_or(0.0);
            }
            out.extend_from_slice(&joined);
        }
        self.reset();
        out
    }

    /// Drops everything held back, for a barge-in flush.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.buffer_start = 0;
        self.next_analysis = 0.0;
        self.previous_start = None;
        self.tail.clear();
    }

    fn append(&mut self, input: &[f32]) {
        if input.is_empty() {
            return;
        }
        self.buffer.extend_from_slice(input);
    }

    fn best_start(&self, nominal: i64, target: i64) -> i64 {
        let end = self.buffer_start + self.buffer.len() as i64;
        let low = self.buffer_start.max(nominal - self.seek as i64);
        let high = (nominal + self.seek as i64).min(end - self.frame as i64);
        let length = self.hop.min((end - target).max(0) as usize);
        if length == 0 || high < low {
            return low.max(nominal.min(high));
        }
        let target_base = (target - self.buffer_start) as usize;
        let mut best = low.max(nominal.min(high));
        let mut best_score = f64::NEG_INFINITY;
        let mut candidate = low;
        while candidate <= high {
            let base = (candidate - self.buffer_start) as usize;
            let mut dot = 0.0f64;
            let mut energy = 1e-9f64;
            let mut n = 0;
            while n < length {
                let sample = f64::from(self.buffer[base + n]);
                dot += sample * f64::from(self.buffer[target_base + n]);
                energy += sample * sample;
                n += 2;
            }
            let score = dot / energy.sqrt();
            if score > best_score {
                best_score = score;
                best = candidate;
            }
            candidate += 1;
        }
        best
    }

    fn trim(&mut self) {
        let keep_from = (self.next_analysis.round() as i64 - self.seek as i64).min(match self.previous_start {
            None => i64::MAX,
            Some(previous) => previous + self.hop as i64,
        });
        let drop = (keep_from - self.buffer_start).clamp(0, self.buffer.len() as i64) as usize;
        if drop == 0 {
            return;
        }
        self.buffer.drain(..drop);
        self.buffer_start += drop as i64;
    }
}
