//! Images a generation may hand to a model tool by id (`main/services/pi-model-image-references.ts`):
//! those of its admitted transcript that are still unchanged, plus the images it made itself.

pub use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id;
use indexmap::IndexMap;
use std::collections::HashSet;

/// Why an id resolves to nothing.
pub const MISSING_REFERENCE: &str =
    "Reference image is missing, changed, or does not belong to this chat generation. Use list_image_references again.";

const MAX_ID_UNITS: usize = 128;
const MAX_NAME_CHARS: usize = 64;
const MAX_IMAGE_BYTES: f64 = 8.0 * 1024.0 * 1024.0;

/// One row of `list_image_references`.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageReference {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: f64,
}

/// The bytes behind a reference id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedImage {
    pub name: String,
    pub mime_type: String,
    /// Base64, as stored.
    pub data: String,
}

/// The images that can be referenced right now, in transcript order.
#[derive(Clone, Debug, Default)]
pub struct ImageReferences {
    images: IndexMap<String, Attachment>,
}

fn same_image(a: &Attachment, b: &Attachment) -> bool {
    a.id == b.id
        && a.kind == AttachmentKind::Image
        && b.kind == AttachmentKind::Image
        && a.data == b.data
        && a.mime_type == b.mime_type
        && a.name == b.name
}

fn name_for(item: &Attachment) -> String {
    let name: String =
        item.name.as_str().chars().map(|c| if c.is_ascii_control() { ' ' } else { c }).take(MAX_NAME_CHARS).collect();
    let name = name.trim();
    if name.is_empty() { "Image".to_owned() } else { name.to_owned() }
}

/// A thumbnail of a grabbed page element is context for its element, never an image of its own.
fn referencable(item: &Attachment) -> bool {
    item.kind == AttachmentKind::Image
        && item.data.as_deref().is_some_and(|data| !data.is_empty())
        && !item.id.is_empty()
        && item.id.encode_utf16().count() <= MAX_ID_UNITS
        && !is_grabbed_element_thumbnail_id(&item.id)
        && item.size.fract() == 0.0
        && (1.0..=MAX_IMAGE_BYTES).contains(&item.size)
}

impl ImageReferences {
    /// `snapshot` is the transcript the generation was admitted with, `current` the chat as it is
    /// now, and `generated` what the generation itself has presented.
    pub fn new(snapshot: &[Attachment], current: &[Attachment], generated: &[Attachment]) -> Self {
        let kept = snapshot.iter().filter(|item| {
            let mut twins = current.iter().filter(|candidate| candidate.id == item.id).peekable();
            twins.peek().is_some() && twins.all(|candidate| same_image(item, candidate))
        });
        let mut images: IndexMap<String, Attachment> = IndexMap::new();
        let mut collisions = HashSet::new();
        for item in kept.chain(generated).filter(|item| referencable(item)) {
            if images.get(&item.id).is_some_and(|previous| !same_image(previous, item)) {
                collisions.insert(item.id.clone());
            }
            images.insert(item.id.clone(), item.clone());
        }
        images.retain(|id, _| !collisions.contains(id));
        Self { images }
    }

    pub fn list(&self) -> Vec<ImageReference> {
        self.images
            .values()
            .map(|item| ImageReference {
                id: item.id.clone(),
                name: name_for(item),
                mime_type: item.mime_type.clone(),
                bytes: item.size,
            })
            .collect()
    }

    pub fn resolve(&self, id: &str) -> Result<ResolvedImage, &'static str> {
        let item = self.images.get(id).ok_or(MISSING_REFERENCE)?;
        Ok(ResolvedImage {
            name: name_for(item),
            mime_type: item.mime_type.clone(),
            data: item.data.clone().unwrap_or_default(),
        })
    }
}
