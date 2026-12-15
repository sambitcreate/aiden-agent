//! Real port of `renderer/lib/device-3d/`: procedural device models, normalized model contract,
//! scene graphs, cameras, raycast projection, orbit dynamics, framing, view snapping, the phone and
//! Duo viewer controllers, and the Android fold scene.

pub mod android_fold_scene;
pub mod device_motion;
pub mod duo_model;
pub mod duo_scene;
pub mod duo_snap;
pub mod duo_viewer;
pub mod frame_mode;
pub mod framing;
pub mod geometry;
pub mod glb;
pub mod hardware_models;
pub mod interaction;
pub mod math;
pub mod model_kit;
pub mod model_registry;
pub mod model_scene;
pub mod model_source;
pub mod phone_scene;
pub mod phone_viewer;
pub mod scene;
pub mod shape_profile;
pub mod trackpad;
pub mod view_snap;
pub mod viewer_runtime;

pub use android_fold_scene::*;
pub use device_motion::*;
pub use duo_model::*;
pub use duo_scene::*;
pub use duo_snap::*;
pub use duo_viewer::*;
pub use frame_mode::*;
pub use framing::*;
pub use geometry::*;
pub use glb::*;
pub use hardware_models::*;
pub use interaction::*;
pub use math::*;
pub use model_kit::*;
pub use model_registry::*;
pub use model_scene::*;
pub use model_source::*;
pub use phone_scene::*;
pub use phone_viewer::*;
pub use scene::*;
pub use shape_profile::*;
pub use trackpad::*;
pub use view_snap::*;
pub use viewer_runtime::*;

// The stream runtime re-exports the shared abort signal and runtime traits used by the viewers.
pub use crate::client::{AbortSignal, DeviceScreen};
