//! What the composer asks its host to do.

/// A side effect the composer state cannot perform itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerEffect {
    /// Open the file picker for at most this many files (images only when the model takes them).
    PickFiles {
        /// Slots left in the message.
        max_files: usize,
        /// Offer images.
        include_images: bool,
    },
    /// Move keyboard focus to the composer.
    FocusComposer,
    /// Send the draft now.
    Send,
    /// Hand the draft to the running reply (Steer).
    Steer,
    /// Queue the draft to send after the reply.
    Queue,
    /// Stop the running reply.
    StopGeneration,
    /// Show a short message.
    Toast(String),
}
