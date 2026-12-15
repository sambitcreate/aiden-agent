//! port-of: renderer/lib/media-recorder-stop.test.ts

use aiden_live::media_recorder_stop::{
    MEDIA_RECORDER_TIMESLICE_MS, RECORDING_TAIL_FLUSH_MS, RecorderState, StoppableMediaRecorder,
    schedule_recorder_stop_with_tail, start_chunked_media_recorder,
};

use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct FakeRecorder {
    state: Rc<Cell<RecorderState>>,
    calls: Rc<RefCell<Vec<&'static str>>>,
    has_request_data: bool,
}

impl StoppableMediaRecorder for FakeRecorder {
    fn state(&self) -> RecorderState {
        self.state.get()
    }
    fn request_data(&mut self) -> Result<(), ()> {
        if !self.has_request_data {
            return Err(());
        }
        self.calls.borrow_mut().push("flush");
        Ok(())
    }
    fn stop(&mut self) {
        self.calls.borrow_mut().push("stop");
        self.state.set(RecorderState::Inactive);
    }
}

/// ts: chunked capture uses a timeslice so the encoder emits trailing audio
#[test]
fn chunked_capture_uses_a_timeslice_so_the_encoder_emits_trailing_audio() {
    let mut starts = Vec::new();
    start_chunked_media_recorder(&mut |timeslice| starts.push(timeslice), MEDIA_RECORDER_TIMESLICE_MS);
    assert_eq!(starts, vec![MEDIA_RECORDER_TIMESLICE_MS]);
}

/// ts: stop waits for the hangover, flushes, then stops once
#[test]
fn stop_waits_for_the_hangover_flushes_then_stops_once() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut recorder = FakeRecorder {
        state: Rc::new(Cell::new(RecorderState::Recording)),
        calls: Rc::clone(&calls),
        has_request_data: true,
    };
    let mut timers: Vec<Box<dyn FnOnce()>> = Vec::new();
    let timer = schedule_recorder_stop_with_tail(
        &mut recorder,
        |callback, hangover| {
            assert_eq!(hangover, RECORDING_TAIL_FLUSH_MS);
            timers.push(callback);
            1u32
        },
        RECORDING_TAIL_FLUSH_MS,
    );
    assert_eq!(timer, 1);
    assert!(calls.borrow().is_empty());
    assert_eq!(timers.len(), 1);
    timers.pop().unwrap()();
    assert_eq!(*calls.borrow(), vec!["flush", "stop"]);
}

/// ts: stop is a no-op when the recorder is already inactive
#[test]
fn stop_is_a_no_op_when_the_recorder_is_already_inactive() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut recorder = FakeRecorder {
        state: Rc::new(Cell::new(RecorderState::Inactive)),
        calls: Rc::clone(&calls),
        has_request_data: false,
    };
    let mut timers: Vec<Box<dyn FnOnce()>> = Vec::new();
    schedule_recorder_stop_with_tail(&mut recorder, |callback, _| timers.push(callback), RECORDING_TAIL_FLUSH_MS);
    timers.pop().unwrap()();
    assert!(calls.borrow().is_empty());
}
