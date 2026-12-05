//! Kernel assembly errors. Every one is a programming mistake in a feature's registration; the
//! kernel reports it at build time instead of panicking mid-frame.

use std::fmt;

use aiden_keymap::CommandId;

/// Why a kernel could not be assembled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelError {
    /// A command id was registered twice.
    DuplicateCommand(CommandId),
    /// A slot was registered twice.
    DuplicateSlot(&'static str),
    /// A layer id was declared twice.
    DuplicateLayer(&'static str),
    /// An overlay id was registered twice.
    DuplicateOverlay(&'static str),
    /// An overlay targets a layer nobody declared.
    UnknownLayer {
        /// The overlay.
        overlay: &'static str,
        /// The missing layer.
        layer: &'static str,
    },
    /// An `above` edge names an overlay nobody registered.
    UnknownOverlay {
        /// The overlay declaring the edge.
        overlay: &'static str,
        /// The missing overlay.
        above: &'static str,
    },
    /// An overlay asks to sit above one on a higher layer.
    BackwardEdge {
        /// The overlay declaring the edge.
        overlay: &'static str,
        /// The overlay on a higher layer.
        above: &'static str,
    },
    /// `above` edges form a cycle (the overlays involved, in registration order).
    Cycle(Vec<&'static str>),
    /// An overlay was opened that was never registered.
    NotRegistered(&'static str),
}

impl fmt::Display for KernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateCommand(id) => write!(f, "duplicate command '{id}'"),
            Self::DuplicateSlot(ty) => write!(f, "duplicate state slot `{ty}`"),
            Self::DuplicateLayer(id) => write!(f, "duplicate overlay layer '{id}'"),
            Self::DuplicateOverlay(id) => write!(f, "duplicate overlay '{id}'"),
            Self::UnknownLayer { overlay, layer } => {
                write!(f, "overlay '{overlay}' targets undeclared layer '{layer}'")
            }
            Self::UnknownOverlay { overlay, above } => {
                write!(f, "overlay '{overlay}' sits above unknown overlay '{above}'")
            }
            Self::BackwardEdge { overlay, above } => {
                write!(f, "overlay '{overlay}' cannot sit above '{above}', which is on a higher layer")
            }
            Self::Cycle(ids) => write!(f, "overlay ordering cycle among {}", ids.join(", ")),
            Self::NotRegistered(id) => write!(f, "overlay '{id}' is not registered"),
        }
    }
}

impl std::error::Error for KernelError {}
