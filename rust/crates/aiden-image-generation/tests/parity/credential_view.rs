//! port-of: main/services/image-generation/credential-view.test.ts

use aiden_image_generation::credential_view::{CredentialStore as _, ImageCredentials};
use aiden_secrets::pi_store::CredentialInfo;
use pretty_assertions::assert_eq;

use crate::support::{MemoryCredentialStore, api_key};

/// ts: the image view cannot see or change the chat OpenRouter credential
#[test]
fn the_image_view_cannot_see_or_change_the_chat_credential() {
    let base = MemoryCredentialStore::new([
        ("openrouter", "sk-or-chat-key"),
        ("replicate", "r8-chat-namespace"),
        ("aiden-internal:tts-api-key", "tts"),
    ]);
    let view = ImageCredentials::new(base.clone());

    assert_eq!(view.read("openrouter", None).unwrap(), None);
    assert_eq!(view.read("replicate", None).unwrap(), None);
    assert_eq!(view.list(None).unwrap(), []);

    view.modify("openrouter", Box::new(|_| Ok(Some(api_key("sk-or-image-key")))), None).unwrap();
    assert_eq!(base.entry("openrouter"), Some(api_key("sk-or-chat-key")));
    assert_eq!(view.read("openrouter", None).unwrap(), Some(api_key("sk-or-image-key")));
    assert_eq!(
        view.list(None).unwrap(),
        [CredentialInfo { provider_id: "openrouter".to_owned(), credential_type: "api_key".to_owned() }]
    );

    view.delete("openrouter", None).unwrap();
    assert_eq!(view.read("openrouter", None).unwrap(), None);
    assert_eq!(base.entry("openrouter"), Some(api_key("sk-or-chat-key")));
    assert!(base.touched.lock().unwrap().iter().all(|id| id.starts_with("aiden-internal:image-gen:")));
}

/// ts: the view has no slot for ids outside the three image providers
#[test]
fn the_view_has_no_slot_for_other_ids() {
    let base = MemoryCredentialStore::new([("aiden-internal:image-gen:anthropic", "planted")]);
    let view = ImageCredentials::new(base.clone());

    assert_eq!(view.read("anthropic", None).unwrap(), None);
    assert_eq!(view.read("../openrouter", None).unwrap(), None);
    assert_eq!(view.list(None).unwrap(), []);
    let refused = view.modify("anthropic", Box::new(|_| Ok(Some(api_key("x")))), None).unwrap_err();
    assert!(refused.to_string().contains("no credential slot"));
    assert!(view.delete("tts", None).unwrap_err().to_string().contains("no credential slot"));
    assert_eq!(base.entries.lock().unwrap().len(), 1);
}
