//! Paste to device. Port of `renderer/lib/device-clipboard.ts`.

use crate::shared::DevicePlatform;

/// Cmd down, V down, V up, Cmd up.
pub const DEVICE_PASTE_KEYS: [(&str, &str); 4] =
    [("MetaLeft", "down"), ("KeyV", "down"), ("KeyV", "up"), ("MetaLeft", "up")];

/// The pause between paste key events. Sent in one burst, iOS sometimes handles V before it
/// registers Cmd, so the field receives a literal "v" or nothing at all.
pub const DEVICE_PASTE_KEY_GAP_MS: u64 = 40;

/// Plain Cmd+V while the device screen has focus. `key` is the physical code (`KeyV`) or the
/// character the key typed.
pub fn is_plain_cmd_v(key: &str, meta: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    meta && !ctrl && !alt && !shift && (key.eq_ignore_ascii_case("v") || key == "KeyV")
}

/// iOS: `copy` sets the simulator pasteboard, then Cmd+V pastes it. Android: `copy` types the text
/// into the focused field, so no key follows. Either way the device must be accepting input first.
///
/// `copy` and `wait` block, so run this off the UI thread.
pub fn paste_host_clipboard_to_device<FCopy, FKey, FWait>(
    platform: DevicePlatform,
    copy: FCopy,
    send_key: Option<FKey>,
    mut wait: FWait,
) -> Result<usize, String>
where
    FCopy: FnOnce() -> Result<usize, String>,
    FKey: FnMut(&str, &str),
    FWait: FnMut(u64),
{
    let noun = if platform == DevicePlatform::Android { "emulator" } else { "simulator" };
    let mut send_key = send_key.ok_or_else(|| format!("The {noun} is not accepting input right now."))?;
    let bytes = copy()?;
    if platform == DevicePlatform::Ios {
        for (index, (code, phase)) in DEVICE_PASTE_KEYS.into_iter().enumerate() {
            if index > 0 {
                wait(DEVICE_PASTE_KEY_GAP_MS);
            }
            send_key(code, phase);
        }
    }
    Ok(bytes)
}
