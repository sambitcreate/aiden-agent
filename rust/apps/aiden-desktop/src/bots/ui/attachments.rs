//! What a message to a Bot takes from the files in its box.

use super::*;

/// The text files of a send, as the words Bots read them in.
pub(super) fn text_files_body(attachments: &[BotChatAttachment]) -> Result<String, String> {
    let files = attachments
        .iter()
        .filter(|attachment| !attachment.mime_type.starts_with("image/"))
        .map(|attachment| match &attachment.path {
            Some(path) => crate::attachment_intake::read_attachment(std::path::Path::new(path)),
            None => Err(format!("Couldn’t read {}.", attachment.name)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(aiden_shared::attachment_contract::text_attachment_body(&files))
}

/// Reads the composer's photos for a send.
pub(super) fn read_attachments(attachments: &[BotChatAttachment]) -> Result<Vec<BotInputAttachment>, String> {
    use base64::Engine as _;
    attachments
        .iter()
        .filter(|attachment| attachment.mime_type.starts_with("image/"))
        .map(|attachment| {
            let data = match (&attachment.data, &attachment.path) {
                (Some(data), _) => data.clone(),
                (None, Some(path)) => {
                    let bytes = std::fs::read(path).map_err(|_| format!("Couldn’t read {}.", attachment.name))?;
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                }
                (None, None) => return Err(format!("Couldn’t read {}.", attachment.name)),
            };
            Ok(BotInputAttachment { mime_type: attachment.mime_type.clone(), data })
        })
        .collect()
}
