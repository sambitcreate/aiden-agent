//! Bot computer screen over RFB: live frame watching, capture, reconnect, and encoding
//! (`main/services/bot-computers/rfb-screen.ts` + `rfb-screen-main.ts`).

use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::bounded_process::CancelToken;
use crate::rfb_client::{RfbClient, RfbClientOptions, connect_rfb};
use crate::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen,
    CaptureFormat, CaptureOptions, KeyEvent, PointerEvent,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    pub image: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[async_trait]
pub trait BotComputerImageEncoder: Send + Sync {
    async fn encode(
        &self,
        bgra: &[u8],
        width: u32,
        height: u32,
        format: CaptureFormat,
        quality: u8,
        max_width: u32,
    ) -> Result<EncodedImage, String>;
}

/// Pure-Rust PNG/JPEG encoder from BGRA pixels (`nativeImageEncoder` equivalent).
pub struct DefaultImageEncoder;

#[async_trait]
impl BotComputerImageEncoder for DefaultImageEncoder {
    async fn encode(
        &self,
        bgra: &[u8],
        width: u32,
        height: u32,
        format: CaptureFormat,
        quality: u8,
        max_width: u32,
    ) -> Result<EncodedImage, String> {
        if bgra.len() < (width as usize * height as usize * 4) {
            return Err("Invalid framebuffer dimensions.".to_owned());
        }
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for px in bgra.chunks(4).take(width as usize * height as usize) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        let mut img = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| "Invalid framebuffer dimensions.".to_owned())?;
        if width > max_width && max_width > 0 {
            let new_h = ((u64::from(height) * u64::from(max_width)) / u64::from(width)).max(1) as u32;
            img = image::imageops::resize(&img, max_width, new_h, image::imageops::FilterType::Triangle);
        }
        let out_w = img.width();
        let out_h = img.height();
        let mut bytes = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut bytes);
        match format {
            CaptureFormat::Png => image::DynamicImage::ImageRgba8(img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?,
            CaptureFormat::Jpeg => {
                let mut rgb = Vec::with_capacity((out_w as usize) * (out_h as usize) * 3);
                for px in img.pixels() {
                    rgb.extend_from_slice(&[px[0], px[1], px[2]]);
                }
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality.clamp(1, 100))
                    .encode(&rgb, out_w, out_h, image::ExtendedColorType::Rgb8)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(EncodedImage { image: bytes, width: out_w, height: out_h })
    }
}

/// Connector trait for [`RfbScreen`].
#[async_trait]
pub trait RfbConnector: Send + Sync {
    async fn connect(&self, cancel: Option<CancelToken>) -> Result<Arc<RfbClient>, String>;
}

/// Loopback TCP connector with optional RFB server-byte recording (`openVnc` / `createRfbScreenFactory`).
pub struct LoopbackRfbConnector {
    pub connection: BotComputerConnection,
    pub recordings_dir: Option<PathBuf>,
    pub now_ms: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[async_trait]
impl RfbConnector for LoopbackRfbConnector {
    async fn connect(&self, cancel: Option<CancelToken>) -> Result<Arc<RfbClient>, String> {
        if self.connection.vnc.host != "127.0.0.1" {
            return Err(BotComputerError::new(
                BotComputerErrorCode::VncNotLoopback,
                "The computer's screen isn't on this Mac's loopback address.",
            )
            .message);
        }
        let stream = TcpStream::connect(("127.0.0.1", self.connection.vnc.port))
            .await
            .map_err(|e| format!("Could not connect to VNC: {e}"))?;
        let _ = stream.set_nodelay(true);
        if let Some(dir) = &self.recordings_dir {
            let _ = std::fs::create_dir_all(dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
            let file = match &self.now_ms {
                Some(now) => dir.join(format!("{}-{}.bin", self.connection.vm_name, iso_stamp(now()))),
                None => dir.join(format!("{}.bin", self.connection.vm_name)),
            };
            match std::fs::OpenOptions::new().create_new(true).write(true).open(&file) {
                Ok(_) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
                    }
                    // Recording is advisory: a full disk never fails the screen.
                }
                Err(e) => {
                    if let Some(log) = &self.log {
                        log(&format!("Could not open an RFB recording. {e}"));
                    }
                }
            }
        }
        connect_rfb(
            stream,
            RfbClientOptions {
                password: Some(self.connection.vnc.password.clone()),
                cancel,
                ..RfbClientOptions::default()
            },
        )
        .await
        .map_err(|e| e.to_string())
    }
}

fn iso_stamp(epoch_ms: u64) -> String {
    // `new Date(now).toISOString().replace(/[:.]/gu, "-")`
    let total_secs = epoch_ms / 1000;
    let millis = epoch_ms % 1000;
    let days = total_secs / 86_400;
    let secs_of_day = total_secs % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-{millis:03}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveScreenUpdate {
    pub version: u64,
    pub resized: bool,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFrame {
    pub image: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub version: u64,
}

type WatchListener = Arc<dyn Fn(LiveScreenUpdate) + Send + Sync>;
type DisconnectListener = Arc<dyn Fn() + Send + Sync>;

/// What the viewer needs beyond the Bot's screen contract (`BotComputerLiveScreen`).
#[async_trait]
pub trait BotComputerLiveScreen: BotComputerScreen {
    /// The framebuffer size, once connected.
    fn size_opt(&self) -> Option<(u16, u16)>;
    /// The picture's version; it changes when the screen does.
    fn version(&self) -> u64;
    /// Keeps updates flowing while subscribed; `listener` runs after each one.
    fn watch_live(&self, listener: WatchListener) -> Box<dyn FnOnce() + Send>;
    /// The current picture as a JPEG, scaled to at most `maxWidth` wide.
    async fn jpeg(&self, quality: u8, max_width: u32) -> Result<LiveFrame, String>;
    /// Runs when the VNC connection drops; the next use reconnects.
    fn on_disconnect_live(&self, listener: DisconnectListener) -> Box<dyn FnOnce() + Send>;
    /// True once `close()` ran (the computer's run ended); a closed screen never reconnects.
    fn closed(&self) -> bool;
}

struct Watcher {
    id: u64,
    listener: WatchListener,
}

struct DisconnectListenerEntry {
    id: u64,
    listener: DisconnectListener,
}

struct TimerHandle {
    cancel: CancelToken,
}

impl TimerHandle {
    fn cancel(&self) {
        self.cancel.cancel();
    }
}

fn schedule_timer(callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> TimerHandle {
    let cancel = CancelToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(ms)) => callback(),
            () = token.cancelled() => {}
        }
    });
    TimerHandle { cancel }
}

/// Live RFB screen (`createRfbScreen`).
pub struct RfbScreen {
    connector: Arc<dyn RfbConnector>,
    encoder: Arc<dyn BotComputerImageEncoder>,
    capture_timeout: Duration,
    frame_interval: Duration,
    reconnect_delay: Duration,
    max_reconnect_delay: Duration,
    client: Mutex<Option<Arc<RfbClient>>>,
    connecting: tokio::sync::Mutex<()>,
    closed_flag: AtomicBool,
    pictured: Arc<AtomicBool>,
    version: Arc<AtomicU64>,
    watchers: Arc<Mutex<Vec<Watcher>>>,
    disconnect_listeners: Arc<Mutex<Vec<DisconnectListenerEntry>>>,
    cancel_pump: Mutex<Option<TimerHandle>>,
    cancel_reconnect: Mutex<Option<TimerHandle>>,
    reconnect_wait_ms: AtomicU64,
    last_request_at: Mutex<Option<Instant>>,
    next_id: AtomicU64,
    me: OnceLock<Weak<RfbScreen>>,
}

impl RfbScreen {
    pub async fn connect(
        connector: Arc<dyn RfbConnector>,
        encoder: Arc<dyn BotComputerImageEncoder>,
        capture_timeout: Duration,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with_timings(connector, encoder, capture_timeout, cancel, Duration::from_millis(100)).await
    }

    pub async fn connect_with_timings(
        connector: Arc<dyn RfbConnector>,
        encoder: Arc<dyn BotComputerImageEncoder>,
        capture_timeout: Duration,
        cancel: Option<CancelToken>,
        frame_interval: Duration,
    ) -> Result<Arc<Self>, String> {
        let initial = connector.connect(cancel).await?;
        let screen = Arc::new(Self {
            connector,
            encoder,
            capture_timeout,
            frame_interval,
            reconnect_delay: Duration::from_secs(1),
            max_reconnect_delay: Duration::from_secs(10),
            client: Mutex::new(None),
            connecting: tokio::sync::Mutex::new(()),
            closed_flag: AtomicBool::new(false),
            pictured: Arc::new(AtomicBool::new(false)),
            version: Arc::new(AtomicU64::new(0)),
            watchers: Arc::new(Mutex::new(Vec::new())),
            disconnect_listeners: Arc::new(Mutex::new(Vec::new())),
            cancel_pump: Mutex::new(None),
            cancel_reconnect: Mutex::new(None),
            reconnect_wait_ms: AtomicU64::new(1_000),
            last_request_at: Mutex::new(None),
            next_id: AtomicU64::new(1),
            me: OnceLock::new(),
        });
        let _ = screen.me.set(Arc::downgrade(&screen));
        screen.adopt(&initial);
        Ok(screen)
    }

    fn current_client(&self) -> Option<Arc<RfbClient>> {
        self.client.lock().unwrap().clone().filter(|c| !c.closed())
    }

    fn adopt(self: &Arc<Self>, next: &Arc<RfbClient>) {
        self.pictured.store(false, Ordering::SeqCst);
        self.version.fetch_add(1, Ordering::SeqCst);
        *self.client.lock().unwrap() = Some(Arc::clone(next));
        let weak = self.me.get().and_then(Weak::upgrade);
        let pictured = Arc::clone(&self.pictured);
        let version = Arc::clone(&self.version);
        let watchers = Arc::clone(&self.watchers);
        let screen_for_update = weak.clone();
        next.on_update(Arc::new(move |u| {
            if u.resized {
                pictured.store(u.full, Ordering::SeqCst);
            } else if u.full {
                pictured.store(true, Ordering::SeqCst);
            }
            let v = version.fetch_add(1, Ordering::SeqCst) + 1;
            let list: Vec<WatchListener> = watchers.lock().unwrap().iter().map(|w| Arc::clone(&w.listener)).collect();
            for cb in list {
                cb(LiveScreenUpdate { version: v, resized: u.resized, width: u.width, height: u.height });
            }
            if let Some(screen) = &screen_for_update {
                screen.pump();
            }
        }));
        let disc = Arc::clone(&self.disconnect_listeners);
        let screen_for_close = weak;
        let target = Arc::clone(next);
        next.on_close(Arc::new(move |_| {
            let Some(screen) = screen_for_close.clone() else {
                return;
            };
            let is_current =
                screen.client.lock().unwrap().as_ref().is_some_and(|current| Arc::ptr_eq(current, &target));
            if !is_current {
                return;
            }
            *screen.client.lock().unwrap() = None;
            if let Some(pump) = screen.cancel_pump.lock().unwrap().take() {
                pump.cancel();
            }
            let list: Vec<DisconnectListener> =
                disc.lock().unwrap().iter().map(|entry| Arc::clone(&entry.listener)).collect();
            for cb in list {
                cb();
            }
            screen.reconnect_watched();
        }));
        if !self.watchers.lock().unwrap().is_empty() {
            self.pump();
        }
    }

    fn pump(self: &Arc<Self>) {
        if let Some(previous) = self.cancel_pump.lock().unwrap().take() {
            previous.cancel();
        }
        let Some(current) = self.current_client() else {
            return;
        };
        if self.watchers.lock().unwrap().is_empty() {
            return;
        }
        let wait = {
            let last = *self.last_request_at.lock().unwrap();
            match last {
                Some(at) => self.frame_interval.saturating_sub(at.elapsed()).as_millis() as u64,
                None => 0,
            }
        };
        let screen = Arc::clone(self);
        let client_for_timer = Arc::clone(&current);
        let handle = schedule_timer(
            Arc::new(move || {
                let Some(screen) = screen.me.get().and_then(Weak::upgrade) else {
                    return;
                };
                *screen.cancel_pump.lock().unwrap() = None;
                let still = screen
                    .client
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(c, &client_for_timer) && !c.closed());
                if !still || screen.watchers.lock().unwrap().is_empty() {
                    return;
                }
                *screen.last_request_at.lock().unwrap() = Some(Instant::now());
                let incremental = screen.pictured.load(Ordering::SeqCst);
                let client = Arc::clone(&client_for_timer);
                tokio::spawn(async move {
                    let _ = client.request_update(incremental);
                });
            }),
            wait,
        );
        *self.cancel_pump.lock().unwrap() = Some(handle);
    }

    fn stop_reconnecting(&self) {
        if let Some(handle) = self.cancel_reconnect.lock().unwrap().take() {
            handle.cancel();
        }
        self.reconnect_wait_ms.store(self.reconnect_delay.as_millis() as u64, Ordering::SeqCst);
    }

    fn reconnect_watched(self: &Arc<Self>) {
        if self.closed_flag.load(Ordering::SeqCst)
            || self.watchers.lock().unwrap().is_empty()
            || self.current_client().is_some()
            || self.cancel_reconnect.lock().unwrap().is_some()
        {
            return;
        }
        let wait = self.reconnect_wait_ms.load(Ordering::SeqCst);
        self.reconnect_wait_ms
            .store(wait.saturating_mul(2).min(self.max_reconnect_delay.as_millis() as u64), Ordering::SeqCst);
        let weak = self.me.get().and_then(Weak::upgrade);
        let Some(screen) = weak else {
            return;
        };
        let screen_for_timer = Arc::clone(&screen);
        let handle = schedule_timer(
            Arc::new(move || {
                let Some(screen) = screen_for_timer.me.get().and_then(Weak::upgrade) else {
                    return;
                };
                *screen.cancel_reconnect.lock().unwrap() = None;
                if screen.closed_flag.load(Ordering::SeqCst)
                    || screen.watchers.lock().unwrap().is_empty()
                    || screen.current_client().is_some()
                {
                    return;
                }
                let screen_for_task = Arc::clone(&screen);
                tokio::spawn(async move {
                    match screen_for_task.live().await {
                        Ok(_) => {
                            screen_for_task
                                .reconnect_wait_ms
                                .store(screen_for_task.reconnect_delay.as_millis() as u64, Ordering::SeqCst);
                        }
                        Err(_) => screen_for_task.reconnect_watched(),
                    }
                });
            }),
            wait,
        );
        *self.cancel_reconnect.lock().unwrap() = Some(handle);
    }

    async fn live(self: &Arc<Self>) -> Result<Arc<RfbClient>, String> {
        if self.closed_flag.load(Ordering::SeqCst) {
            return Err("The computer's screen was closed.".to_owned());
        }
        if let Some(c) = self.current_client() {
            return Ok(c);
        }
        let _guard = self.connecting.lock().await;
        if self.closed_flag.load(Ordering::SeqCst) {
            return Err("The computer's screen was closed.".to_owned());
        }
        if let Some(c) = self.current_client() {
            return Ok(c);
        }
        let next = self.connector.connect(None).await?;
        if self.closed_flag.load(Ordering::SeqCst) {
            next.close();
            return Err("The computer's screen was closed.".to_owned());
        }
        self.adopt(&next);
        Ok(next)
    }

    async fn picture_of(&self, current: &Arc<RfbClient>, cancel: Option<&CancelToken>) -> Result<(), String> {
        if self.pictured.load(Ordering::SeqCst) {
            return Ok(());
        }
        let full = {
            let client = Arc::clone(current);
            let timeout = self.capture_timeout;
            let cancel = cancel.cloned();
            tokio::spawn(async move { client.next_update(true, Some(timeout), cancel).await })
        };
        let _ = current.request_update(false);
        full.await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn snapshot(
        self: &Arc<Self>,
        format: CaptureFormat,
        quality: u8,
        max_width: u32,
    ) -> Result<(EncodedImage, u16, u16, u64), String> {
        let current = self.live().await?;
        self.picture_of(&current, None).await?;
        let fb = current.framebuffer();
        let version = self.version.load(Ordering::SeqCst);
        let encoded = self
            .encoder
            .encode(&fb.data, u32::from(fb.width), u32::from(fb.height), format, quality, max_width)
            .await?;
        Ok((encoded, fb.width, fb.height, version))
    }

    pub fn size(&self) -> Option<(u16, u16)> {
        self.current_client().map(|c| (c.width(), c.height()))
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    pub fn is_closed(&self) -> bool {
        self.closed_flag.load(Ordering::SeqCst)
    }

    pub fn watch(&self, listener: impl Fn(LiveScreenUpdate) + Send + Sync + 'static) -> impl FnOnce() + Send + 'static {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.watchers.lock().unwrap().push(Watcher { id, listener: Arc::new(listener) });
        let was_empty = self.watchers.lock().unwrap().len() == 1;
        if was_empty {
            let weak = self.me.get().and_then(Weak::upgrade);
            if let Some(screen) = weak {
                tokio::spawn(async move {
                    match screen.live().await {
                        Ok(_) => screen.pump(),
                        Err(_) => screen.reconnect_watched(),
                    }
                });
            }
        }
        let watchers = Arc::clone(&self.watchers);
        move || {
            let now_empty = {
                let mut list = watchers.lock().unwrap();
                list.retain(|w| w.id != id);
                list.is_empty()
            };
            let _ = now_empty;
        }
    }

    pub fn on_disconnect(&self, listener: impl Fn() + Send + Sync + 'static) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.disconnect_listeners.lock().unwrap().push(DisconnectListenerEntry { id, listener: Arc::new(listener) });
    }

    pub async fn jpeg(&self, quality: u8, max_width: u32) -> Result<LiveFrame, String> {
        if max_width == 0 || max_width > 8192 {
            return Err("A frame's width must be 1 to 8192 pixels.".to_owned());
        }
        let weak = self.me.get().and_then(Weak::upgrade);
        let Some(strong) = weak else {
            // Fall back through the inner implementation without the self Arc.
            let current = self.live_unsized().await?;
            let _ = current;
            return Err("The computer's screen was closed.".to_owned());
        };
        let (enc, _, _, version) = strong.snapshot(CaptureFormat::Jpeg, quality, max_width).await?;
        Ok(LiveFrame { image: enc.image, width: enc.width, height: enc.height, version })
    }

    async fn live_unsized(&self) -> Result<Arc<RfbClient>, String> {
        if self.closed_flag.load(Ordering::SeqCst) {
            return Err("The computer's screen was closed.".to_owned());
        }
        if let Some(c) = self.current_client() {
            return Ok(c);
        }
        let next = self.connector.connect(None).await?;
        if self.closed_flag.load(Ordering::SeqCst) {
            next.close();
            return Err("The computer's screen was closed.".to_owned());
        }
        self.version.fetch_add(1, Ordering::SeqCst);
        *self.client.lock().unwrap() = Some(Arc::clone(&next));
        Ok(next)
    }
}

#[async_trait]
impl BotComputerScreen for RfbScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        if options.max_width == 0 || options.max_width > 8192 {
            return Err("A capture's width must be 1 to 8192 pixels.".to_owned());
        }
        let quality = options.quality.unwrap_or(70);
        if quality == 0 || quality > 100 {
            return Err("JPEG quality must be 1 to 100.".to_owned());
        }
        let weak = self.me.get().and_then(Weak::upgrade);
        let Some(strong) = weak else {
            return Err("The computer's screen was closed.".to_owned());
        };
        let current = strong.live().await?;
        strong.picture_of(&current, None).await?;
        let fb = current.framebuffer();
        let enc = self
            .encoder
            .encode(&fb.data, u32::from(fb.width), u32::from(fb.height), options.format, quality, options.max_width)
            .await?;
        let mime_type = match options.format {
            CaptureFormat::Png => "image/png",
            CaptureFormat::Jpeg => "image/jpeg",
        };
        Ok(BotComputerCapture {
            image: enc.image,
            mime_type: mime_type.to_owned(),
            width: enc.width,
            height: enc.height,
            framebuffer_width: u32::from(fb.width),
            framebuffer_height: u32::from(fb.height),
        })
    }

    async fn capture_with_cancel(
        &self,
        options: CaptureOptions,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerCapture, String> {
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err("The computer action was cancelled.".to_owned());
        }
        self.capture(options).await
    }

    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.live_unsized()
            .await?
            .pointer(i32::from(event.x), i32::from(event.y), event.buttons)
            .map_err(|e| e.to_string())
    }

    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.live_unsized().await?.key(event.keysym, event.down).map_err(|e| e.to_string())
    }

    async fn close(&self) -> Result<(), String> {
        self.closed_flag.store(true, Ordering::SeqCst);
        self.watchers.lock().unwrap().clear();
        if let Some(pump) = self.cancel_pump.lock().unwrap().take() {
            pump.cancel();
        }
        self.stop_reconnecting();
        let current = self.client.lock().unwrap().take();
        if let Some(c) = current {
            c.close();
        }
        Ok(())
    }

    fn live_handle(&self) -> Option<Arc<dyn BotComputerLiveScreen>> {
        let strong = self.me.get().and_then(Weak::upgrade)?;
        Some(strong as Arc<dyn BotComputerLiveScreen>)
    }
}

#[async_trait]
impl BotComputerLiveScreen for RfbScreen {
    fn size_opt(&self) -> Option<(u16, u16)> {
        self.size()
    }

    fn version(&self) -> u64 {
        RfbScreen::version(self)
    }

    fn watch_live(&self, listener: WatchListener) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let was_empty = {
            let mut list = self.watchers.lock().unwrap();
            list.push(Watcher { id, listener });
            list.len() == 1
        };
        if was_empty && let Some(screen) = self.me.get().and_then(Weak::upgrade) {
            tokio::spawn(async move {
                match screen.live().await {
                    Ok(_) => screen.pump(),
                    Err(_) => screen.reconnect_watched(),
                }
            });
        }
        let watchers = Arc::clone(&self.watchers);
        let cancel_pump = Arc::new(());
        let _ = cancel_pump;
        let weak = self.me.get().and_then(Weak::upgrade);
        Box::new(move || {
            let empty = {
                let mut list = watchers.lock().unwrap();
                list.retain(|w| w.id != id);
                list.is_empty()
            };
            if empty && let Some(screen) = weak {
                if let Some(pump) = screen.cancel_pump.lock().unwrap().take() {
                    pump.cancel();
                }
                screen.stop_reconnecting();
            }
        })
    }

    async fn jpeg(&self, quality: u8, max_width: u32) -> Result<LiveFrame, String> {
        RfbScreen::jpeg(self, quality, max_width).await
    }

    fn on_disconnect_live(&self, listener: DisconnectListener) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.disconnect_listeners.lock().unwrap().push(DisconnectListenerEntry { id, listener });
        let list = Arc::clone(&self.disconnect_listeners);
        Box::new(move || {
            list.lock().unwrap().retain(|entry| entry.id != id);
        })
    }

    fn closed(&self) -> bool {
        self.closed_flag.load(Ordering::SeqCst)
    }
}
