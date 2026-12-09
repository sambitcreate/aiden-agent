//! Pure sample-range planning after Silero VAD (`main/services/local-speech-vad.ts`).

/// Half-open sample index range `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleRange {
    /// Inclusive start sample index.
    pub start: usize,
    /// Exclusive end sample index.
    pub end: usize,
}

const DEFAULT_RATE: usize = 16_000;
/// 450 ms pre/post roll at 16 kHz.
pub const VAD_PAD_SAMPLES: usize = 7_200;
/// Maximum packed window length (seconds).
pub const MAX_SEGMENT_SECONDS: f64 = 28.0;

fn merged_regions(regions: &[SampleRange], total: usize) -> Vec<SampleRange> {
    let mut sorted: Vec<SampleRange> = regions
        .iter()
        .map(|r| SampleRange { start: r.start.min(total), end: r.end.min(total) })
        .filter(|r| r.end > r.start)
        .collect();
    sorted.sort_by_key(|r| r.start);
    let mut merged: Vec<SampleRange> = Vec::new();
    for region in sorted {
        if let Some(last) = merged.last_mut()
            && region.start <= last.end
        {
            last.end = last.end.max(region.end);
        } else {
            merged.push(region);
        }
    }
    merged
}

fn padded_bounds(regions: &[SampleRange], total: usize, pad: usize) -> Vec<SampleRange> {
    let sorted = merged_regions(regions, total);
    sorted
        .iter()
        .enumerate()
        .map(|(idx, region)| {
            let start = if idx > 0 {
                let prev = sorted[idx - 1];
                let mid = (prev.end + region.start).div_ceil(2);
                region.start.saturating_sub(pad).max(mid)
            } else {
                region.start.saturating_sub(pad)
            };
            let end = if idx + 1 < sorted.len() {
                let next = sorted[idx + 1];
                let mid = (region.end + next.start) / 2;
                region.end.saturating_add(pad).min(mid)
            } else {
                region.end.saturating_add(pad).min(total)
            };
            SampleRange { start, end }
        })
        .collect()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn window_limit(max_window_seconds: f64, sample_rate: usize) -> usize {
    let secs = (max_window_seconds - 2.0).min(MAX_SEGMENT_SECONDS);
    let samples = (secs * (sample_rate as f64)).floor();
    if samples.is_finite() && samples >= (sample_rate as f64) { samples as usize } else { sample_rate }
}

fn split(range: SampleRange, limit: usize) -> Vec<SampleRange> {
    let mut out = Vec::new();
    let mut start = range.start;
    while start < range.end {
        let end = (start + limit).min(range.end);
        out.push(SampleRange { start, end });
        start = end;
    }
    out
}

/// Plan padded, non-overlapping decode windows from VAD speech `regions`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
pub fn plan_segments(
    regions: &[SampleRange],
    total_samples: usize,
    max_window_seconds: Option<f64>,
    sample_rate: usize,
) -> Vec<SampleRange> {
    let pad = ((VAD_PAD_SAMPLES as f64) * ((sample_rate as f64) / (DEFAULT_RATE as f64))).round() as usize;
    let bounds = padded_bounds(regions, total_samples, pad);
    if bounds.is_empty() {
        return Vec::new();
    }
    let Some(max_win) = max_window_seconds.filter(|v| v.is_finite()) else {
        return vec![SampleRange { start: bounds[0].start, end: bounds[bounds.len() - 1].end }];
    };
    let limit = window_limit(max_win, sample_rate);
    let mut windows: Vec<SampleRange> = Vec::new();
    for range in bounds.into_iter().flat_map(|r| if r.end - r.start > limit { split(r, limit) } else { vec![r] }) {
        if let Some(last) = windows.last_mut()
            && range.end - last.start <= limit
        {
            last.end = range.end;
        } else {
            windows.push(range);
        }
    }
    windows
}

/// Cover `total_samples` in fixed ≤28 s chunks for windowed models (or one chunk when unwindowed).
#[must_use]
pub fn fixed_chunks(total_samples: usize, max_window_seconds: Option<f64>, sample_rate: usize) -> Vec<SampleRange> {
    if total_samples == 0 {
        return Vec::new();
    }
    let Some(max_win) = max_window_seconds.filter(|v| v.is_finite()) else {
        return vec![SampleRange { start: 0, end: total_samples }];
    };
    split(SampleRange { start: 0, end: total_samples }, window_limit(max_win, sample_rate))
}
