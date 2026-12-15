//! Ported from renderer/lib/media-recorder-stop.test.ts (implementation: `renderer/lib/media-recorder-stop.ts`)

/// Chunk timeslice for MediaRecorder capture.
pub const MEDIA_RECORDER_TIMESLICE_MS: u32 = 100;
/// Hangover before a MediaRecorder is stopped so the encoder flushes.
pub const RECORDING_TAIL_FLUSH_MS: u32 = 180;

/// State of a stoppable recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecorderState {
    /// Not capturing.
    Inactive,
    /// Capturing audio.
    Recording,
    /// Capturing paused.
    Paused,
}

/// The parts of a MediaRecorder the stop path drives.
pub trait StoppableMediaRecorder {
    /// Current recorder state.
    fn state(&self) -> RecorderState;
    /// Flushes buffered encoded data; returns Err when the encoder already stopped.
    #[allow(clippy::result_unit_err)]
    fn request_data(&mut self) -> Result<(), ()>;
    /// Stops the recorder; state becomes inactive.
    fn stop(&mut self);
}

/// `startChunkedMediaRecorder`: start with a timeslice so trailing audio is emitted.
pub fn start_chunked_media_recorder(recorder: &mut dyn FnMut(u32), timeslice_ms: u32) {
    recorder(timeslice_ms);
}

/// `scheduleRecorderStopWithTail`: after `hangover_ms`, flush and stop once.
pub fn schedule_recorder_stop_with_tail<'a, R, T>(
    recorder: &'a mut R,
    delay: impl FnOnce(Box<dyn FnOnce() + 'a>, u32) -> T,
    hangover_ms: u32,
) -> T
where
    R: StoppableMediaRecorder + 'a,
{
    let callback = Box::new(move || {
        if !matches!(recorder.state(), RecorderState::Recording | RecorderState::Paused) {
            return;
        }
        let _ = recorder.request_data().ok();
        if !matches!(recorder.state(), RecorderState::Recording | RecorderState::Paused) {
            return;
        }
        recorder.stop();
    });
    delay(callback, hangover_ms)
}
