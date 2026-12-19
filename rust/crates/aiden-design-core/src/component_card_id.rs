//! Pure leaf validators for component card filenames and export identifiers
//! (`renderer/shared/design-canvas/component-card-id.ts`).

use aiden_core::utf16_len;

const MAX_COMPONENT_FILE_CHARS: usize = 256;

/// An app-relative POSIX `*.canvas.{tsx,jsx}` path: no hidden segments, no `node_modules`, no `:`, `?`, or `#`.
pub fn is_component_canvas_file(value: &str) -> bool {
    let len = utf16_len(value);
    if len == 0 || len > MAX_COMPONENT_FILE_CHARS {
        return false;
    }
    if !(value.ends_with(".canvas.tsx") || value.ends_with(".canvas.jsx")) {
        return false;
    }
    if value.chars().any(|c| {
        let code = c as u32;
        code <= 0x1f || code == 0x7f || matches!(c, '\\' | ':' | '?' | '#')
    }) {
        return false;
    }
    if value.starts_with('/') {
        return false;
    }
    let mut chars = value.chars();
    if let (Some(first), Some(':')) = (chars.next(), chars.next())
        && first.is_ascii_alphabetic()
    {
        return false;
    }
    value.split('/').all(|segment| {
        !segment.is_empty() && !segment.starts_with('.') && !segment.eq_ignore_ascii_case("node_modules")
    })
}

/// An uppercase-initial JavaScript identifier naming one exported component card.
pub fn is_component_export_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_uppercase() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$')
}
