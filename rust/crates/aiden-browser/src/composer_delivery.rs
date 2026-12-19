//! Handing one browser payload to the composer showing a workspace
//! (`renderer/lib/composer-delivery.ts`).
//!
//! The registry knows which composers are mounted; the window says which of them can take input
//! right now. A recipient belongs to the exact composer it was captured from: if that composer is
//! replaced or stops accepting input, the payload is refused instead of going to another chat.

/// A mounted composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedComposer {
    pub workspace_id: String,
    pub chat_id: String,
}

/// Names one mount of a composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerToken(u64);

/// `ComposerDeliveryRegistry`.
#[derive(Debug, Clone, Default)]
pub struct ComposerDeliveryRegistry {
    last: u64,
    mounted: Vec<(ComposerToken, MountedComposer)>,
}

impl ComposerDeliveryRegistry {
    pub fn register(&mut self, composer: MountedComposer) -> ComposerToken {
        self.last += 1;
        let token = ComposerToken(self.last);
        self.mounted.push((token, composer));
        token
    }

    pub fn unregister(&mut self, token: ComposerToken) {
        self.mounted.retain(|(mounted, _)| *mounted != token);
    }

    /// Make `composer` the only mounted one, keeping its mount when it already was.
    pub fn show_only(&mut self, composer: MountedComposer) {
        if !matches!(self.mounted.as_slice(), [(_, shown)] if *shown == composer) {
            self.mounted.clear();
            self.register(composer);
        }
    }

    /// The one composer that can take a payload for `workspace_id`. With none, or with several,
    /// there is no recipient: composers never race for the same payload.
    pub fn capture(
        &self,
        workspace_id: &str,
        available: impl Fn(&MountedComposer) -> bool,
    ) -> Option<ComposerRecipient> {
        let mut eligible =
            self.mounted.iter().filter(|(_, composer)| composer.workspace_id == workspace_id && available(composer));
        match (eligible.next(), eligible.next()) {
            (Some((token, composer)), None) => {
                Some(ComposerRecipient { token: *token, composer: composer.clone(), delivered: false })
            }
            _ => None,
        }
    }
}

/// A single-use receipt tied to one mounted composer.
#[derive(Debug)]
pub struct ComposerRecipient {
    token: ComposerToken,
    composer: MountedComposer,
    delivered: bool,
}

impl ComposerRecipient {
    pub fn chat_id(&self) -> &str {
        &self.composer.chat_id
    }

    /// Run `receive` if this composer is still mounted and available and has not taken a payload.
    /// Only its acknowledgement counts as delivered.
    pub fn deliver(
        &mut self,
        registry: &ComposerDeliveryRegistry,
        available: impl Fn(&MountedComposer) -> bool,
        receive: impl FnOnce() -> bool,
    ) -> bool {
        let mounted = registry.mounted.iter().any(|(token, _)| *token == self.token);
        if self.delivered || !mounted || !available(&self.composer) {
            return false;
        }
        self.delivered = receive();
        self.delivered
    }
}
