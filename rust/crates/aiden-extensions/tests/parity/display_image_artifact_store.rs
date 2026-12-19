//! port-of: main/services/display-image-artifact-store.test.ts
//!
//! The case that needs the image extension; the store's own cases are in aiden-chats.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_chats::display_image_store::{DisplayImageArtifactStore, DisplayImageRecoveryChat};
use aiden_extensions::display_image::{
    DisplayImageExtensionOptions, GeneratedImageInput, create_display_image_extension_runtime,
};
use aiden_json::Value;

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// ts: generated images use the existing staged-artifact recovery and dedup lifecycle
#[tokio::test]
async fn generated_images_use_the_staged_artifact_recovery_and_dedup_lifecycle() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(DisplayImageArtifactStore::at(root.path()));
    store.initialize().unwrap();
    let presented = Arc::new(Mutex::new(HashSet::new()));
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        artifact_namespace: Some("generated-turn".to_owned()),
        existing_chat_image_bytes: 0,
        existing_chat_image_count: 0,
        existing_chat_image_pixels: 0,
        on_artifact: {
            let store = Arc::clone(&store);
            Arc::new(move |artifact, dimensions, _source| {
                let (store, presented) = (Arc::clone(&store), Arc::clone(&presented));
                Box::pin(async move {
                    if !presented.lock().unwrap().insert(artifact.attachment.id.clone()) {
                        return Ok(false);
                    }
                    let pixels = dimensions.width * dimensions.height;
                    store
                        .stage("chat-generated", "generated-turn", Some("conversation-model"), &artifact, pixels)
                        .map_err(|error| error.to_string())?;
                    Ok(true)
                })
            })
        },
        before_artifact: None,
    })
    .unwrap();

    let image = GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG.to_owned() };
    runtime.present_generated_image("paid-call", &image, None).await.unwrap();
    runtime.present_generated_image("paid-call", &image, None).await.unwrap();
    assert_eq!(store.pending().unwrap().len(), 1);

    let restarted = DisplayImageArtifactStore::at(root.path());
    restarted.initialize().unwrap();
    let mut recovered = Vec::new();
    let chat = DisplayImageRecoveryChat { id: "chat-generated".to_owned(), messages: Vec::new() };
    restarted
        .recover(&[chat], &mut |message| {
            recovered.push(message);
            Ok(())
        })
        .unwrap();
    assert_eq!(recovered.len(), 1);
    let [attachment] = recovered[0].attachments.as_slice() else { panic!("one attachment") };
    assert_eq!(attachment.get("data").and_then(Value::as_str), Some(ONE_PIXEL_PNG));
    assert_eq!(attachment.get("name").and_then(Value::as_str), Some("Generated image.png"));
    assert!(restarted.pending().unwrap().is_empty());
}
