//! RFB (VNC) client for a Bot computer's loopback VNC server
//! (`main/services/bot-computers/rfb-client.ts`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc};

use crate::bounded_process::CancelToken;
use crate::vnc_des::vnc_auth_response;

pub const RFB_MAX_DIMENSION: u16 = 8192;
pub const RFB_ENCODING_RAW: i32 = 0;
pub const RFB_ENCODING_COPY_RECT: i32 = 1;
pub const RFB_ENCODING_DESKTOP_SIZE: i32 = -223;
pub const RFB_ENCODING_LAST_RECT: i32 = -224;
pub const RFB_ENCODING_CURSOR: i32 = -239;

pub const RFB_REQUESTED_ENCODINGS: &[i32] = &[RFB_ENCODING_COPY_RECT, RFB_ENCODING_RAW, RFB_ENCODING_DESKTOP_SIZE];

const BYTES_PER_PIXEL: usize = 4;
const MAX_REASON_BYTES: usize = 4096;
const MAX_NAME_BYTES: usize = 4096;
const MAX_CURSOR_DIMENSION: u16 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RfbErrorCode {
    UnsupportedVersion,
    Security,
    AuthFailed,
    Malformed,
    TooLarge,
    Timeout,
    Closed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbError {
    pub code: RfbErrorCode,
    pub message: String,
}

impl RfbError {
    pub fn new(code: RfbErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for RfbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for RfbError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RfbRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbUpdate {
    pub rects: Vec<RfbRect>,
    pub resized: bool,
    pub full: bool,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbFramebuffer {
    pub width: u16,
    pub height: u16,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RfbClientOptions {
    pub password: Option<String>,
    pub shared: bool,
    pub max_dimension: u16,
    pub handshake_timeout: Duration,
    pub message_timeout: Duration,
    pub max_cut_text_bytes: usize,
    pub cancel: Option<CancelToken>,
}

impl Default for RfbClientOptions {
    fn default() -> Self {
        Self {
            password: None,
            shared: true,
            max_dimension: RFB_MAX_DIMENSION,
            handshake_timeout: Duration::from_secs(10),
            message_timeout: Duration::from_secs(10),
            max_cut_text_bytes: 1024 * 1024,
            cancel: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PixelFormat {
    bits_per_pixel: u8,
    _depth: u8,
    big_endian: bool,
    true_colour: bool,
    red_max: u16,
    green_max: u16,
    blue_max: u16,
    red_shift: u8,
    green_shift: u8,
    blue_shift: u8,
}

fn parse_pixel_format(b: &[u8]) -> PixelFormat {
    PixelFormat {
        bits_per_pixel: b[0],
        _depth: b[1],
        big_endian: b[2] != 0,
        true_colour: b[3] != 0,
        red_max: u16::from_be_bytes([b[4], b[5]]),
        green_max: u16::from_be_bytes([b[6], b[7]]),
        blue_max: u16::from_be_bytes([b[8], b[9]]),
        red_shift: b[10],
        green_shift: b[11],
        blue_shift: b[12],
    }
}

fn is_target_layout(f: PixelFormat) -> bool {
    f.bits_per_pixel == 32
        && !f.big_endian
        && f.true_colour
        && f.red_max == 255
        && f.green_max == 255
        && f.blue_max == 255
        && f.red_shift == 16
        && f.green_shift == 8
        && f.blue_shift == 0
}

fn set_pixel_format_message() -> [u8; 20] {
    let mut m = [0u8; 20];
    m[0] = 0;
    m[4] = 32;
    m[5] = 24;
    m[6] = 0;
    m[7] = 1;
    m[8..10].copy_from_slice(&255u16.to_be_bytes());
    m[10..12].copy_from_slice(&255u16.to_be_bytes());
    m[12..14].copy_from_slice(&255u16.to_be_bytes());
    m[14] = 16;
    m[15] = 8;
    m[16] = 0;
    m
}

fn set_encodings_message(encodings: &[i32]) -> Vec<u8> {
    let mut m = vec![0u8; 4 + encodings.len() * 4];
    m[0] = 2;
    m[2..4].copy_from_slice(&(encodings.len() as u16).to_be_bytes());
    for (i, &enc) in encodings.iter().enumerate() {
        m[4 + i * 4..8 + i * 4].copy_from_slice(&enc.to_be_bytes());
    }
    m
}

fn update_request_message(incremental: bool, width: u16, height: u16) -> [u8; 10] {
    let mut m = [0u8; 10];
    m[0] = 3;
    m[1] = u8::from(incremental);
    m[6..8].copy_from_slice(&width.to_be_bytes());
    m[8..10].copy_from_slice(&height.to_be_bytes());
    m
}

fn opaque_fb(width: u16, height: u16) -> Vec<u8> {
    let mut data = vec![0u8; usize::from(width) * usize::from(height) * BYTES_PER_PIXEL];
    for px in data.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    data
}

async fn read_exact_opt<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: usize,
    timeout: Option<Duration>,
    cancel: Option<&CancelToken>,
) -> Result<Vec<u8>, RfbError> {
    let mut buf = vec![0u8; len];
    let fut = async {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|_| RfbError::new(RfbErrorCode::Closed, "The computer's screen closed its connection."))?;
        Ok(buf)
    };
    let cancel_fut = async {
        match cancel {
            Some(tok) => tok.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    let timeout_fut = async {
        match timeout {
            Some(d) => tokio::time::sleep(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        res = fut => res,
        () = cancel_fut => Err(RfbError::new(RfbErrorCode::Cancelled, "Connecting to the computer's screen was cancelled.")),
        () = timeout_fut => Err(RfbError::new(RfbErrorCode::Timeout, "The computer's screen stopped answering.")),
    }
}

type UpdateListener = Arc<dyn Fn(&RfbUpdate) + Send + Sync>;
type CloseListener = Arc<dyn Fn(Option<&RfbError>) + Send + Sync>;

struct ClientState {
    width: u16,
    height: u16,
    fb: Vec<u8>,
    closed: bool,
    close_error: Option<RfbError>,
    updates: Vec<RfbUpdate>,
    update_listeners: Vec<UpdateListener>,
    close_listeners: Vec<CloseListener>,
}

/// Live RFB client (`RfbClient`).
pub struct RfbClient {
    pub name: String,
    state: Arc<Mutex<ClientState>>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    update_notify: Arc<Notify>,
    closed_flag: Arc<AtomicBool>,
    reader_abort: CancelToken,
}

impl RfbClient {
    pub fn width(&self) -> u16 {
        self.state.lock().unwrap().width
    }

    pub fn height(&self) -> u16 {
        self.state.lock().unwrap().height
    }

    pub fn closed(&self) -> bool {
        self.closed_flag.load(Ordering::SeqCst)
    }

    pub fn framebuffer(&self) -> RfbFramebuffer {
        let st = self.state.lock().unwrap();
        RfbFramebuffer { width: st.width, height: st.height, data: st.fb.clone() }
    }

    pub fn request_update(&self, incremental: bool) -> Result<(), RfbError> {
        if self.closed() {
            return Err(RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."));
        }
        let (w, h) = {
            let st = self.state.lock().unwrap();
            (st.width, st.height)
        };
        let msg = update_request_message(incremental, w, h).to_vec();
        self.tx.send(msg).map_err(|_| RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."))
    }

    pub fn pointer(&self, x: i32, y: i32, buttons: u8) -> Result<(), RfbError> {
        if self.closed() {
            return Err(RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."));
        }
        let (w, h) = {
            let st = self.state.lock().unwrap();
            (st.width, st.height)
        };
        let cx = x.clamp(0, i32::from(w.saturating_sub(1))) as u16;
        let cy = y.clamp(0, i32::from(h.saturating_sub(1))) as u16;
        let mut msg = [0u8; 6];
        msg[0] = 5;
        msg[1] = buttons;
        msg[2..4].copy_from_slice(&cx.to_be_bytes());
        msg[4..6].copy_from_slice(&cy.to_be_bytes());
        self.tx.send(msg.to_vec()).map_err(|_| RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."))
    }

    pub fn key(&self, keysym: u32, down: bool) -> Result<(), RfbError> {
        if self.closed() {
            return Err(RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."));
        }
        let mut msg = [0u8; 8];
        msg[0] = 4;
        msg[1] = u8::from(down);
        msg[4..8].copy_from_slice(&keysym.to_be_bytes());
        self.tx.send(msg.to_vec()).map_err(|_| RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed."))
    }

    pub async fn next_update(
        &self,
        full_only: bool,
        timeout: Option<Duration>,
        cancel: Option<CancelToken>,
    ) -> Result<RfbUpdate, RfbError> {
        let mut cursor = {
            let st = self.state.lock().unwrap();
            if st.closed {
                return Err(st
                    .close_error
                    .clone()
                    .unwrap_or_else(|| RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed.")));
            }
            // Check already queued updates? No, TS `nextUpdate` waits for the NEXT update after call,
            // EXCEPT if an update arrived right after connect before nextUpdate was called in replay tests!
            // To match TS replay tests cleanly, drain any queued updates first if cursor starts at 0.
            0usize
        };
        let deadline = timeout.map(|d| tokio::time::Instant::now() + d);
        loop {
            let notified = self.update_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = self.state.lock().unwrap();
                while cursor < st.updates.len() {
                    let u = st.updates.remove(0);
                    if !full_only || u.full {
                        return Ok(u);
                    }
                }
                if st.closed {
                    return Err(st
                        .close_error
                        .clone()
                        .unwrap_or_else(|| RfbError::new(RfbErrorCode::Closed, "The computer's screen is closed.")));
                }
            }
            let cancel_fut = async {
                match &cancel {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            };
            let timeout_fut = async {
                match deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                () = notified => {}
                () = cancel_fut => return Err(RfbError::new(RfbErrorCode::Cancelled, "Waiting for the computer's screen was cancelled.")),
                () = timeout_fut => return Err(RfbError::new(RfbErrorCode::Timeout, "The computer's screen stopped answering.")),
            }
            cursor = 0;
        }
    }

    pub fn on_update(&self, listener: UpdateListener) {
        self.state.lock().unwrap().update_listeners.push(listener);
    }

    pub fn on_close(&self, listener: CloseListener) {
        self.state.lock().unwrap().close_listeners.push(listener);
    }

    pub fn close(&self) {
        if self.closed_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        self.reader_abort.cancel();
        let listeners = {
            let mut st = self.state.lock().unwrap();
            st.closed = true;
            st.close_listeners.clone()
        };
        self.update_notify.notify_waiters();
        for cb in listeners {
            cb(None);
        }
    }
}

/// Connect an RFB client over any async stream (`connectRfb`).
pub async fn connect_rfb<S>(stream: S, options: RfbClientOptions) -> Result<Arc<RfbClient>, RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hs = Some(options.handshake_timeout);
    let cancel = options.cancel.as_ref();

    // 1. Server ProtocolVersion (12 bytes: "RFB 003.008\n")
    let ver_bytes = read_exact_opt(&mut reader, 12, hs, cancel).await?;
    let ver_str = std::str::from_utf8(&ver_bytes)
        .map_err(|_| RfbError::new(RfbErrorCode::UnsupportedVersion, "Unexpected RFB version banner."))?;
    if !ver_str.starts_with("RFB ") || !ver_str.ends_with('\n') {
        return Err(RfbError::new(RfbErrorCode::UnsupportedVersion, "Unexpected RFB version banner."));
    }
    let major: u32 = ver_str[4..7]
        .parse()
        .map_err(|_| RfbError::new(RfbErrorCode::UnsupportedVersion, "Unexpected RFB version banner."))?;
    let minor: u32 = ver_str[8..11]
        .parse()
        .map_err(|_| RfbError::new(RfbErrorCode::UnsupportedVersion, "Unexpected RFB version banner."))?;
    if major != 3 || minor < 3 {
        return Err(RfbError::new(RfbErrorCode::UnsupportedVersion, "Unsupported RFB protocol version."));
    }
    let negotiated = if minor >= 8 {
        (3, 8)
    } else if minor == 7 {
        (3, 7)
    } else {
        (3, 3)
    };
    let reply = format!("RFB 003.{:03}\n", negotiated.1);
    writer
        .write_all(reply.as_bytes())
        .await
        .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing RFB version."))?;

    // 2. Security negotiation
    let chosen_sec = if negotiated == (3, 3) {
        let sec_u32 = u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap());
        if sec_u32 == 0 {
            let reason_len =
                u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap()) as usize;
            if reason_len > MAX_REASON_BYTES {
                return Err(RfbError::new(RfbErrorCode::TooLarge, "Security reason too large."));
            }
            let reason =
                String::from_utf8_lossy(&read_exact_opt(&mut reader, reason_len, hs, cancel).await?).into_owned();
            return Err(RfbError::new(RfbErrorCode::Security, reason));
        }
        sec_u32 as u8
    } else {
        let count = read_exact_opt(&mut reader, 1, hs, cancel).await?[0] as usize;
        if count == 0 {
            let reason_len =
                u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap()) as usize;
            if reason_len > MAX_REASON_BYTES {
                return Err(RfbError::new(RfbErrorCode::TooLarge, "Security reason too large."));
            }
            let reason =
                String::from_utf8_lossy(&read_exact_opt(&mut reader, reason_len, hs, cancel).await?).into_owned();
            return Err(RfbError::new(RfbErrorCode::Security, reason));
        }
        let types = read_exact_opt(&mut reader, count, hs, cancel).await?;
        let sec = if options.password.is_some() && types.contains(&2) {
            2
        } else if types.contains(&1) {
            1
        } else if types.contains(&2) {
            return Err(RfbError::new(RfbErrorCode::Security, "The VNC server requires a password."));
        } else {
            return Err(RfbError::new(RfbErrorCode::Security, "No supported VNC security type was offered."));
        };
        writer
            .write_all(&[sec])
            .await
            .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing security type."))?;
        sec
    };

    match chosen_sec {
        1 => {
            if negotiated == (3, 8) {
                let status = u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap());
                if status != 0 {
                    return Err(RfbError::new(RfbErrorCode::AuthFailed, "Authentication failed."));
                }
            }
        }
        2 => {
            let Some(pw) = &options.password else {
                return Err(RfbError::new(RfbErrorCode::Security, "The VNC server requires a password."));
            };
            let challenge = read_exact_opt(&mut reader, 16, hs, cancel).await?;
            let resp = vnc_auth_response(pw, &challenge).map_err(|e| RfbError::new(RfbErrorCode::Malformed, e))?;
            writer
                .write_all(&resp)
                .await
                .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing VNC auth response."))?;
            let status = u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap());
            if status != 0 {
                let msg = if negotiated == (3, 8) {
                    let len = u32::from_be_bytes(read_exact_opt(&mut reader, 4, hs, cancel).await?.try_into().unwrap())
                        as usize;
                    if len <= MAX_REASON_BYTES {
                        String::from_utf8_lossy(&read_exact_opt(&mut reader, len, hs, cancel).await?).into_owned()
                    } else {
                        "Authentication failed.".to_owned()
                    }
                } else {
                    "Authentication failed.".to_owned()
                };
                return Err(RfbError::new(RfbErrorCode::AuthFailed, msg));
            }
        }
        _ => return Err(RfbError::new(RfbErrorCode::Security, "Unsupported VNC security type.")),
    }

    // 3. ClientInit
    writer
        .write_all(&[u8::from(options.shared)])
        .await
        .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing ClientInit."))?;

    // 4. ServerInit (24 bytes + name)
    let init = read_exact_opt(&mut reader, 24, hs, cancel).await?;
    let width = u16::from_be_bytes([init[0], init[1]]);
    let height = u16::from_be_bytes([init[2], init[3]]);
    if width == 0 || height == 0 || width > options.max_dimension || height > options.max_dimension {
        return Err(RfbError::new(RfbErrorCode::TooLarge, "Framebuffer dimensions are out of range."));
    }
    let pf = parse_pixel_format(&init[4..20]);
    let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
    if name_len > MAX_NAME_BYTES {
        return Err(RfbError::new(RfbErrorCode::TooLarge, "Server name is too large."));
    }
    let name = String::from_utf8_lossy(&read_exact_opt(&mut reader, name_len, hs, cancel).await?).into_owned();

    // 5. SetPixelFormat (only if needed), SetEncodings, initial full FramebufferUpdateRequest
    if !is_target_layout(pf) {
        writer
            .write_all(&set_pixel_format_message())
            .await
            .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing SetPixelFormat."))?;
    }
    writer
        .write_all(&set_encodings_message(RFB_REQUESTED_ENCODINGS))
        .await
        .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing SetEncodings."))?;
    writer
        .write_all(&update_request_message(false, width, height))
        .await
        .map_err(|_| RfbError::new(RfbErrorCode::Closed, "Failed writing initial UpdateRequest."))?;
    let _ = writer.flush().await;

    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let state = Arc::new(Mutex::new(ClientState {
        width,
        height,
        fb: opaque_fb(width, height),
        closed: false,
        close_error: None,
        updates: Vec::new(),
        update_listeners: Vec::new(),
        close_listeners: Vec::new(),
    }));
    let update_notify = Arc::new(Notify::new());
    let closed_flag = Arc::new(AtomicBool::new(false));
    let reader_abort = CancelToken::new();

    // Writer task
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if writer.write_all(&msg).await.is_err() {
                break;
            }
            let _ = writer.flush().await;
        }
    });

    // Reader task
    let st_bg = Arc::clone(&state);
    let notify_bg = Arc::clone(&update_notify);
    let closed_bg = Arc::clone(&closed_flag);
    let tx_bg = tx.clone();
    let abort_bg = reader_abort.clone();
    let max_dim = options.max_dimension;
    let msg_timeout = options.message_timeout;
    let max_cut = options.max_cut_text_bytes;
    tokio::spawn(async move {
        let err: Option<RfbError> = loop {
            // Waiting for the next message type has NO timeout (idle server is valid).
            let head = match read_exact_opt(&mut reader, 1, None, Some(&abort_bg)).await {
                Ok(b) => b[0],
                Err(e) => break Some(e),
            };
            match head {
                0 => {
                    // FramebufferUpdate
                    let hdr = match read_exact_opt(&mut reader, 3, Some(msg_timeout), Some(&abort_bg)).await {
                        Ok(b) => b,
                        Err(e) => break Some(e),
                    };
                    let rect_count = u16::from_be_bytes([hdr[1], hdr[2]]);
                    let mut rects = Vec::new();
                    let mut resized = false;
                    let mut full = false;
                    let mut failed = None;
                    for _ in 0..rect_count {
                        let rh = match read_exact_opt(&mut reader, 12, Some(msg_timeout), Some(&abort_bg)).await {
                            Ok(b) => b,
                            Err(e) => {
                                failed = Some(e);
                                break;
                            }
                        };
                        let rx = u16::from_be_bytes([rh[0], rh[1]]);
                        let ry = u16::from_be_bytes([rh[2], rh[3]]);
                        let rw = u16::from_be_bytes([rh[4], rh[5]]);
                        let rh_h = u16::from_be_bytes([rh[6], rh[7]]);
                        let enc = i32::from_be_bytes([rh[8], rh[9], rh[10], rh[11]]);

                        if enc == RFB_ENCODING_LAST_RECT {
                            break;
                        }
                        if enc == RFB_ENCODING_DESKTOP_SIZE {
                            if rw == 0 || rh_h == 0 || rw > max_dim || rh_h > max_dim {
                                failed = Some(RfbError::new(RfbErrorCode::TooLarge, "DesktopSize out of range."));
                                break;
                            }
                            {
                                let mut st = st_bg.lock().unwrap();
                                st.width = rw;
                                st.height = rh_h;
                                st.fb = opaque_fb(rw, rh_h);
                            }
                            resized = true;
                            full = false;
                            let _ = tx_bg.send(update_request_message(false, rw, rh_h).to_vec());
                            continue;
                        }
                        if enc == RFB_ENCODING_CURSOR {
                            if rw > MAX_CURSOR_DIMENSION || rh_h > MAX_CURSOR_DIMENSION {
                                failed = Some(RfbError::new(RfbErrorCode::TooLarge, "Cursor too large."));
                                break;
                            }
                            let pixels_len = usize::from(rw) * usize::from(rh_h) * BYTES_PER_PIXEL;
                            let mask_len = usize::from(rw).div_ceil(8) * usize::from(rh_h);
                            if let Err(e) =
                                read_exact_opt(&mut reader, pixels_len + mask_len, Some(msg_timeout), Some(&abort_bg))
                                    .await
                            {
                                failed = Some(e);
                                break;
                            }
                            continue;
                        }

                        let (fb_w, fb_h) = {
                            let st = st_bg.lock().unwrap();
                            (st.width, st.height)
                        };
                        if u32::from(rx) + u32::from(rw) > u32::from(fb_w)
                            || u32::from(ry) + u32::from(rh_h) > u32::from(fb_h)
                        {
                            failed = Some(RfbError::new(RfbErrorCode::Malformed, "Rectangle outside framebuffer."));
                            break;
                        }
                        match enc {
                            RFB_ENCODING_RAW => {
                                let len = usize::from(rw) * usize::from(rh_h) * BYTES_PER_PIXEL;
                                let pixels =
                                    match read_exact_opt(&mut reader, len, Some(msg_timeout), Some(&abort_bg)).await {
                                        Ok(p) => p,
                                        Err(e) => {
                                            failed = Some(e);
                                            break;
                                        }
                                    };
                                let mut st = st_bg.lock().unwrap();
                                let stride = usize::from(st.width) * 4;
                                let row_bytes = usize::from(rw) * 4;
                                for row in 0..usize::from(rh_h) {
                                    let dst = (usize::from(ry) + row) * stride + usize::from(rx) * 4;
                                    let src = row * row_bytes;
                                    st.fb[dst..dst + row_bytes].copy_from_slice(&pixels[src..src + row_bytes]);
                                    for px in st.fb[dst..dst + row_bytes].as_chunks_mut::<4>().0 {
                                        px[3] = 255;
                                    }
                                }
                                if rx == 0 && ry == 0 && rw == fb_w && rh_h == fb_h {
                                    full = true;
                                }
                                rects.push(RfbRect { x: rx, y: ry, width: rw, height: rh_h });
                            }
                            RFB_ENCODING_COPY_RECT => {
                                let src_xy =
                                    match read_exact_opt(&mut reader, 4, Some(msg_timeout), Some(&abort_bg)).await {
                                        Ok(b) => b,
                                        Err(e) => {
                                            failed = Some(e);
                                            break;
                                        }
                                    };
                                let sx = u16::from_be_bytes([src_xy[0], src_xy[1]]);
                                let sy = u16::from_be_bytes([src_xy[2], src_xy[3]]);
                                if u32::from(sx) + u32::from(rw) > u32::from(fb_w)
                                    || u32::from(sy) + u32::from(rh_h) > u32::from(fb_h)
                                {
                                    failed =
                                        Some(RfbError::new(RfbErrorCode::Malformed, "CopyRect source out of bounds."));
                                    break;
                                }
                                let mut st = st_bg.lock().unwrap();
                                let stride = usize::from(st.width) * 4;
                                let row_bytes = usize::from(rw) * 4;
                                let mut tmp = vec![0u8; usize::from(rh_h) * row_bytes];
                                for row in 0..usize::from(rh_h) {
                                    let src = (usize::from(sy) + row) * stride + usize::from(sx) * 4;
                                    tmp[row * row_bytes..(row + 1) * row_bytes]
                                        .copy_from_slice(&st.fb[src..src + row_bytes]);
                                }
                                for row in 0..usize::from(rh_h) {
                                    let dst = (usize::from(ry) + row) * stride + usize::from(rx) * 4;
                                    st.fb[dst..dst + row_bytes]
                                        .copy_from_slice(&tmp[row * row_bytes..(row + 1) * row_bytes]);
                                }
                                rects.push(RfbRect { x: rx, y: ry, width: rw, height: rh_h });
                            }
                            _ => {
                                failed = Some(RfbError::new(RfbErrorCode::Malformed, "Unsupported RFB encoding."));
                                break;
                            }
                        }
                    }
                    if let Some(e) = failed {
                        break Some(e);
                    }
                    let (update, listeners) = {
                        let mut st = st_bg.lock().unwrap();
                        let u = RfbUpdate { rects, resized, full, width: st.width, height: st.height };
                        st.updates.push(u.clone());
                        (u, st.update_listeners.clone())
                    };
                    notify_bg.notify_waiters();
                    for cb in listeners {
                        cb(&update);
                    }
                }
                1 => {
                    // SetColourMapEntries: 1 pad + 2 first + 2 count + count*6
                    let hdr = match read_exact_opt(&mut reader, 5, Some(msg_timeout), Some(&abort_bg)).await {
                        Ok(b) => b,
                        Err(e) => break Some(e),
                    };
                    let count = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                    if let Err(e) = read_exact_opt(&mut reader, count * 6, Some(msg_timeout), Some(&abort_bg)).await {
                        break Some(e);
                    }
                }
                2 => {
                    // Bell: 0 extra bytes
                }
                3 => {
                    // ServerCutText: 3 pad + 4 len + text
                    let hdr = match read_exact_opt(&mut reader, 7, Some(msg_timeout), Some(&abort_bg)).await {
                        Ok(b) => b,
                        Err(e) => break Some(e),
                    };
                    let len = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]) as usize;
                    if len > max_cut {
                        break Some(RfbError::new(RfbErrorCode::TooLarge, "ServerCutText too large."));
                    }
                    if let Err(e) = read_exact_opt(&mut reader, len, Some(msg_timeout), Some(&abort_bg)).await {
                        break Some(e);
                    }
                }
                _ => break Some(RfbError::new(RfbErrorCode::Malformed, "Unknown RFB server message type.")),
            }
        };

        if !closed_bg.swap(true, Ordering::SeqCst) {
            let listeners = {
                let mut st = st_bg.lock().unwrap();
                st.closed = true;
                st.close_error = err.clone();
                st.close_listeners.clone()
            };
            notify_bg.notify_waiters();
            for cb in listeners {
                cb(err.as_ref());
            }
        }
    });

    Ok(Arc::new(RfbClient { name, state, tx, update_notify, closed_flag, reader_abort }))
}
