//! Effects the transcript asks its host to perform. The Rune view crate executes them through
//! its `TranscriptActions` trait (master plan 6.1), so nothing here touches a `Tx`.

/// Where a fork starts relative to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForkPosition {
    /// Fork including the message.
    At,
    /// Fork before the message.
    Before,
}

/// An action on an image stored in a settled assistant reply (`message-attachments.tsx`
/// `copyImage` / `saveImageToDownloads`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageAction {
    /// "Copy" / "Copy image".
    Copy,
    /// "Save" / "Save to Downloads".
    SaveToDownloads,
}

/// One effect for the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptEffect {
    /// Open a link through the opener seam (never `Tx::open_url` directly).
    OpenLink(String),
    /// Put text on the clipboard ("Copied" feedback follows).
    CopyText(String),
    /// Load an external Markdown image the person consented to ("Load image").
    LoadTranscriptImage(String),
    /// Resume an interrupted reply.
    ResumeInterrupted {
        /// Chat id.
        chat_id: String,
    },
    /// Fork the chat at a message.
    Fork {
        /// Chat id.
        chat_id: String,
        /// Message id.
        message_id: String,
        /// Where the fork starts.
        position: ForkPosition,
    },
    /// Open "Fork with summary…" for a message (`onForkWithSummary`).
    ForkWithSummary {
        /// Chat id.
        chat_id: String,
        /// Message id.
        message_id: String,
        /// Where the fork starts.
        position: ForkPosition,
    },
    /// Copy or save an image stored in a chat (`chats:copyImage`, `chats:saveImageToDownloads`).
    Image {
        /// Chat id.
        chat_id: String,
        /// The image attachment's id.
        attachment_id: String,
        /// What to do with it.
        action: ImageAction,
    },
    /// Scroll the transcript to its bottom.
    ScrollToBottom {
        /// Animate the jump.
        smooth: bool,
    },
}

/// `renderer/components/transcript-image.tsx`: an external Markdown image never loads on its own.
/// Only a press of "Load image" starts the host fetch (the fetch and its validation live in
/// `aiden-web`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptImageConsent {
    /// A fetch is in flight ("Loading image…", button disabled).
    pub loading: bool,
    /// The image loaded and is drawn instead of the placeholder.
    pub loaded: bool,
    /// The status line under the placeholder.
    pub error: Option<String>,
}

/// "This image could not be loaded."
pub const IMAGE_LOAD_FAILED: &str = "This image could not be loaded.";
/// "This image could not be decoded."
pub const IMAGE_DECODE_FAILED: &str = "This image could not be decoded.";

impl TranscriptImageConsent {
    /// The person pressed Load image; returns whether the host must start the fetch.
    pub fn press_load(&mut self) -> bool {
        if self.loading {
            return false;
        }
        self.loading = true;
        self.error = None;
        true
    }

    /// The host fetch finished (`Err` carries the host's message, if it had one).
    pub fn fetched(&mut self, result: Result<(), Option<String>>) {
        self.loading = false;
        match result {
            Ok(()) => self.loaded = true,
            Err(message) => self.error = Some(message.unwrap_or_else(|| IMAGE_LOAD_FAILED.to_owned())),
        }
    }

    /// The loaded bytes did not decode: back to the placeholder with the decode message.
    pub fn decode_failed(&mut self) {
        self.loaded = false;
        self.error = Some(IMAGE_DECODE_FAILED.to_owned());
    }
}

/// The placeholder of an external image: `Some((label, host))` for `http(s)://` and `//` sources,
/// `None` for anything else (the view shows only the alt text).
pub fn external_image_placeholder(src: &str, alt: Option<&str>) -> Option<(String, String)> {
    let lower = src.get(..8).map(str::to_ascii_lowercase).unwrap_or_else(|| src.to_ascii_lowercase());
    if !(lower.starts_with("http://") || lower.starts_with("https://") || src.starts_with("//")) {
        return None;
    }
    let absolute = if src.starts_with("//") { format!("https:{src}") } else { src.to_owned() };
    let host = url::Url::parse(&absolute)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_owned();
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| "External image".to_owned());
    let label = alt.filter(|a| !a.is_empty()).unwrap_or("External image").to_owned();
    Some((label, host))
}
