//! A Bot computer's live screen, over the same stream client a simulator uses
//! (`useDeviceStream` as `bot-computer-tab.tsx` calls it: MJPEG only, through the viewer's own
//! grants). One screen is watched at a time: the open Bot's, in its panel or floating over its chat.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_devices::client::{MjpegImage, MjpegImageEvent};
use aiden_devices::device_stream::{MjpegFrameParser, StreamHttpConnection, decode_jpeg_frame};
use aiden_devices::shared::{DevicePlatform, DeviceStreamGrant};
use aiden_feature_devices::ViewerStreamStatus;

use super::{
    Canvas, DesktopDevicesState, DeviceGrantCache, GrantSource, LiveFrame, Mailbox, SessionKey, StreamInput,
    StreamSession, StreamUpdate, key_for_char, spawn_stream_session,
};

/// Lends a watch-only grant for the computer's screen. It never starts the computer.
pub(crate) type ComputerGrants = Box<dyn Fn() -> Result<DeviceStreamGrant, String> + Send>;

/// The stream client's MJPEG image (the hidden `<img>`): reads the stream on its own thread and
/// leaves each frame for the window.
pub(super) struct MjpegPicture {
    mailbox: Arc<Mailbox>,
    key: SessionKey,
    /// Width and height of the newest frame, `0` before one arrived.
    size: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    reader: RefCell<Option<Arc<AtomicBool>>>,
    on_error: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl MjpegPicture {
    pub(super) fn new(mailbox: Arc<Mailbox>, key: SessionKey) -> Rc<Self> {
        Rc::new(Self {
            mailbox,
            key,
            size: Arc::default(),
            failed: Arc::default(),
            reader: RefCell::default(),
            on_error: RefCell::default(),
        })
    }

    /// Tells the client, on its own thread, that the stream ended.
    pub(super) fn report(&self) {
        if self.failed.swap(false, Ordering::SeqCst) {
            // Copied out first: a listener drops itself while it runs.
            let listeners = self.on_error.borrow().clone();
            for listener in listeners {
                listener();
            }
        }
    }
}

impl MjpegImage for MjpegPicture {
    fn natural_width(&self) -> u32 {
        (self.size.load(Ordering::SeqCst) >> 32) as u32
    }

    fn natural_height(&self) -> u32 {
        self.size.load(Ordering::SeqCst) as u32
    }

    fn set_src(&self, src: &str) {
        self.remove_src();
        let stop = Arc::new(AtomicBool::new(false));
        *self.reader.borrow_mut() = Some(Arc::clone(&stop));
        let (url, mailbox, key) = (src.to_owned(), Arc::clone(&self.mailbox), self.key.clone());
        let (size, failed) = (Arc::clone(&self.size), Arc::clone(&self.failed));
        std::thread::spawn(move || {
            let stopped = || stop.load(Ordering::SeqCst) || mailbox.closing.load(Ordering::SeqCst);
            read_frames(&url, stopped, |frame| {
                size.store(u64::from(frame.width) << 32 | u64::from(frame.height), Ordering::SeqCst);
                mailbox.post(|updates| {
                    updates.frames.insert(key.clone(), frame);
                });
            });
            if !stopped() {
                failed.store(true, Ordering::SeqCst);
            }
        });
    }

    fn remove_src(&self) {
        if let Some(stop) = self.reader.borrow_mut().take() {
            stop.store(true, Ordering::SeqCst);
        }
    }

    fn add_listener(&self, event: MjpegImageEvent, listener: Rc<dyn Fn()>) {
        // The client reads the size every 250 ms by itself, so only the end is told.
        if event == MjpegImageEvent::Error {
            self.on_error.borrow_mut().push(listener);
        }
    }

    fn remove_listener(&self, _event: MjpegImageEvent, listener: Rc<dyn Fn()>) {
        self.on_error.borrow_mut().retain(|kept| !Rc::ptr_eq(kept, &listener));
    }
}

/// Hands over each frame of the MJPEG stream at `url` until it ends or `stopped`.
fn read_frames(url: &str, stopped: impl Fn() -> bool, show: impl Fn(LiveFrame)) {
    let Ok(mut connection) = StreamHttpConnection::open(url, Duration::from_secs(5)) else { return };
    if connection.status == 200 {
        let mut parser = MjpegFrameParser::new(connection.content_type());
        let mut buffer = [0u8; 64 * 1024];
        while !stopped() {
            let Ok(Some(read)) = connection.read_body(&mut buffer) else { break };
            let Some(jpeg) = parser.push(&buffer[..read]).pop() else { continue };
            let Ok(frame) = decode_jpeg_frame(&jpeg) else { continue };
            show(LiveFrame::upright(frame.width, frame.height, frame.rgba.into()));
        }
    }
    connection.close();
}

/// One key as the person pressed it: a character or a `KeyboardEvent.code`, and what was held.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ComputerKey<'a> {
    pub(crate) code: &'a str,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
}

/// The presses and releases `key` makes. Characters a US keyboard has no key for send nothing, as
/// `hidUsageForCode` decides in main.
fn key_events(key: ComputerKey<'_>) -> Vec<(String, &'static str)> {
    let keys: Vec<(String, bool)> = match key.code.strip_prefix("text:") {
        Some(typed) => typed.chars().filter_map(key_for_char).collect(),
        None => vec![(key.code.to_owned(), key.shift)],
    };
    let mut events = Vec::new();
    for (code, shift) in keys {
        let held: Vec<&str> = [("ControlLeft", key.ctrl), ("AltLeft", key.alt), ("ShiftLeft", shift)]
            .into_iter()
            .filter_map(|(modifier, held)| held.then_some(modifier))
            .collect();
        events.extend(held.iter().map(|modifier| ((*modifier).to_owned(), "down")));
        events.push((code.clone(), "down"));
        events.push((code, "up"));
        events.extend(held.iter().rev().map(|modifier| ((*modifier).to_owned(), "up")));
    }
    events
}

/// What a poll of the screen found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ComputerScreenChange {
    /// A frame arrived or finished decoding.
    pub(crate) picture: bool,
    /// The stream ended; the person can reconnect.
    pub(crate) failed: bool,
}

/// The screen being watched. Dropping it ends its stream.
pub(crate) struct ComputerScreen {
    bot_id: String,
    vm_name: String,
    mailbox: Arc<Mailbox>,
    stream: StreamSession,
    canvas: Canvas,
    /// The newest frame, while it still has to go into the canvas.
    due: Option<LiveFrame>,
    size: Option<(u32, u32)>,
    input_connected: bool,
}

impl ComputerScreen {
    /// Whether this is `bot_id`'s screen on the computer `vm_name`.
    pub(crate) fn shows(&self, bot_id: &str, vm_name: &str) -> bool {
        self.bot_id == bot_id && self.vm_name == vm_name
    }

    /// The picture and its size, once a frame arrived.
    pub(crate) fn picture(&self) -> Option<(rune::Image, (u32, u32))> {
        Some((self.canvas.image.clone(), self.size?))
    }

    /// Whether clicks and keys reach the computer now.
    pub(crate) fn input_connected(&self) -> bool {
        self.input_connected
    }

    /// Takes in what the stream left since the last look.
    pub(crate) fn poll(&mut self) -> ComputerScreenChange {
        let updates = self.mailbox.take();
        let mut change = ComputerScreenChange { picture: updates.decoded, failed: false };
        for update in updates.stream {
            match update {
                StreamUpdate::InputConnected { connected, .. } => self.input_connected = connected,
                StreamUpdate::Status { status, .. } => change.failed = status == ViewerStreamStatus::Offline,
                _ => {}
            }
        }
        if let Some(frame) = updates.frames.into_values().next() {
            self.size = Some((frame.width, frame.height));
            self.due = Some(frame);
        }
        if let Some(frame) = self.due.take() {
            if self.canvas.present(&frame) {
                change.picture = true;
            } else {
                self.due = Some(frame);
            }
        }
        change
    }

    /// A press, drag or release at a point of the picture (0 to 1).
    pub(crate) fn pointer(&self, phase: &str, x: f64, y: f64) {
        self.send(StreamInput::Pointer { phase: phase.to_owned(), x, y, second: None });
    }

    pub(crate) fn wheel(&self, (x, y): (f64, f64), (dx, dy): (f64, f64)) {
        self.send(StreamInput::Scroll { x, y, dx, dy });
    }

    pub(crate) fn key(&self, key: ComputerKey<'_>) {
        for (code, phase) in key_events(key) {
            self.send(StreamInput::KeyEvent { code, phase: phase.to_owned() });
        }
    }

    fn send(&self, input: StreamInput) {
        let _ignored = self.stream.input.send(input);
    }
}

impl Drop for ComputerScreen {
    fn drop(&mut self) {
        self.stream.stop.store(true, Ordering::SeqCst);
        self.mailbox.closing.store(true, Ordering::SeqCst);
    }
}

impl DesktopDevicesState {
    /// Watches the computer `vm_name` for `bot_id`, in place of whatever was watched.
    pub(crate) fn open_computer_screen(&mut self, host_id: &str, bot_id: &str, vm_name: &str, grants: ComputerGrants) {
        let wake = self.mailbox.wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mailbox = Arc::new(Mailbox { wake: Mutex::new(wake), ..Mailbox::default() });
        let source = GrantSource::Computer(grants);
        let cache = DeviceGrantCache::default();
        self.bot_computer = Some(ComputerScreen {
            bot_id: bot_id.to_owned(),
            vm_name: vm_name.to_owned(),
            canvas: Canvas::new(&mailbox),
            stream: spawn_stream_session(source, Arc::clone(&mailbox), cache, host_id, vm_name, DevicePlatform::Ios),
            mailbox,
            due: None,
            size: None,
            input_connected: false,
        });
    }

    /// Stops watching. Returns whether a screen was being watched.
    pub(crate) fn close_computer_screen(&mut self) -> bool {
        self.bot_computer.take().is_some()
    }

    pub(crate) fn computer_screen(&mut self) -> Option<&mut ComputerScreen> {
        self.bot_computer.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(code: &str, (ctrl, alt, shift): (bool, bool, bool)) -> Vec<String> {
        key_events(ComputerKey { code, ctrl, alt, shift })
            .into_iter()
            .map(|(code, phase)| format!("{phase} {code}"))
            .collect()
    }

    /// A shortcut reaches the computer with its modifiers held around the key, and typed text with the
    /// Shift its characters need.
    #[test]
    fn a_key_brings_its_modifiers() {
        let ctrl_c = ["down ControlLeft", "down KeyC", "up KeyC", "up ControlLeft"];
        assert_eq!(pressed("text:c", (true, false, false)), ctrl_c);
        assert_eq!(pressed("text:A", (false, false, true)), ["down ShiftLeft", "down KeyA", "up KeyA", "up ShiftLeft"]);
        assert_eq!(
            pressed("ArrowLeft", (false, true, true)),
            ["down AltLeft", "down ShiftLeft", "down ArrowLeft", "up ArrowLeft", "up ShiftLeft", "up AltLeft"]
        );
        assert!(pressed("text:\u{e9}", (false, false, false)).is_empty());
    }
}
