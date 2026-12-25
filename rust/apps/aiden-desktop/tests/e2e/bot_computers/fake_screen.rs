//! A Bot computer's screen that is only a picture: it answers with one JPEG and writes down what
//! reached it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::rfb_screen::{
    BotComputerImageEncoder as _, BotComputerLiveScreen, DefaultImageEncoder, LiveFrame, LiveScreenUpdate,
};
use aiden_bot_computers::sessions::BotComputerScreenFactory;
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerScreen, CaptureFormat, CaptureOptions,
    KeyEvent, PointerEvent,
};

pub(super) const WIDTH: u16 = 320;
pub(super) const HEIGHT: u16 = 200;

type Listeners<T> = Mutex<Vec<Arc<T>>>;

/// Opens [`FakeScreen`]s and keeps what every one of them was sent.
#[derive(Default)]
pub(super) struct FakeScreens {
    sent: Arc<Mutex<Vec<String>>>,
    open: Mutex<Vec<Arc<FakeScreen>>>,
}

impl FakeScreens {
    /// What reached a screen since the last look.
    pub(super) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }

    pub(super) fn got(&self, what: &str) -> bool {
        self.sent.lock().unwrap().iter().any(|sent| sent == what)
    }

    /// Every open screen closes, as when its computer's run ends.
    pub(super) fn end(&self) {
        for screen in self.open.lock().unwrap().iter() {
            screen.closed.store(true, Ordering::SeqCst);
            for watcher in screen.watchers.lock().unwrap().iter() {
                watcher(LiveScreenUpdate { version: 2, resized: false, width: WIDTH, height: HEIGHT });
            }
        }
    }

    pub(super) fn opened(&self) -> usize {
        self.open.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl BotComputerScreenFactory for FakeScreens {
    async fn open(
        &self,
        _connection: &BotComputerConnection,
        _cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let screen = Arc::new_cyclic(|me| FakeScreen {
            me: me.clone(),
            sent: Arc::clone(&self.sent),
            watchers: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        self.open.lock().unwrap().push(Arc::clone(&screen));
        Ok(screen)
    }
}

struct FakeScreen {
    me: Weak<FakeScreen>,
    sent: Arc<Mutex<Vec<String>>>,
    watchers: Listeners<dyn Fn(LiveScreenUpdate) + Send + Sync>,
    closed: AtomicBool,
}

impl FakeScreen {
    fn note(&self, what: String) -> Result<(), String> {
        self.sent.lock().unwrap().push(what);
        Ok(())
    }

    async fn picture(&self, format: CaptureFormat) -> Vec<u8> {
        let (width, height) = (u32::from(WIDTH), u32::from(HEIGHT));
        let blue = [200, 80, 20, 255].repeat(usize::from(WIDTH) * usize::from(HEIGHT));
        DefaultImageEncoder.encode(&blue, width, height, format, 80, width).await.unwrap().image
    }
}

#[async_trait::async_trait]
impl BotComputerScreen for FakeScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        let (width, height) = (u32::from(WIDTH), u32::from(HEIGHT));
        Ok(BotComputerCapture {
            image: self.picture(options.format).await,
            mime_type: if options.format == CaptureFormat::Png { "image/png" } else { "image/jpeg" }.to_owned(),
            width,
            height,
            framebuffer_width: width,
            framebuffer_height: height,
        })
    }

    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.note(format!("pointer {},{} buttons {}", event.x, event.y, event.buttons))
    }

    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.note(format!("key {:#x} {}", event.keysym, if event.down { "down" } else { "up" }))
    }

    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn live_handle(&self) -> Option<Arc<dyn BotComputerLiveScreen>> {
        self.me.upgrade().map(|screen| screen as Arc<dyn BotComputerLiveScreen>)
    }
}

#[async_trait::async_trait]
impl BotComputerLiveScreen for FakeScreen {
    fn size_opt(&self) -> Option<(u16, u16)> {
        Some((WIDTH, HEIGHT))
    }

    fn version(&self) -> u64 {
        1
    }

    fn watch_live(&self, listener: Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.watchers.lock().unwrap().push(listener);
        Box::new(|| {})
    }

    async fn jpeg(&self, _quality: u8, _max_width: u32) -> Result<LiveFrame, String> {
        Ok(LiveFrame {
            image: self.picture(CaptureFormat::Jpeg).await,
            width: u32::from(WIDTH),
            height: u32::from(HEIGHT),
            version: 1,
        })
    }

    fn on_disconnect_live(&self, _listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}
