//! Chords written the way tests read them: `"mod+shift+k"`, `"Escape"`, `"ArrowDown"`, `"Tab"`.

use rune::{Key, KeyEvent, Mods};

/// Parses a chord. `mod` is ⌘ on macOS and Ctrl elsewhere (Rune's `cmd`). Unknown names become
/// text keys.
pub fn parse_chord(chord: &str) -> KeyEvent {
    let mut mods = Mods::default();
    let parts: Vec<&str> = chord.split('+').collect();
    let (last, held) = parts.split_last().map_or((chord, &[][..]), |(l, h)| (*l, h));
    for m in held {
        match m.to_ascii_lowercase().as_str() {
            "mod" | "cmd" | "meta" => mods.cmd = true,
            "ctrl" | "control" => {
                mods.ctrl = true;
                if !cfg!(target_os = "macos") {
                    mods.cmd = true;
                }
            }
            "shift" => mods.shift = true,
            "alt" | "option" => mods.alt = true,
            _ => {}
        }
    }
    let key = match last {
        "Enter" => Key::Enter,
        "Escape" | "Esc" => Key::Escape,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "ArrowLeft" | "Left" => Key::Left,
        "ArrowRight" | "Right" => Key::Right,
        "ArrowUp" | "Up" => Key::Up,
        "ArrowDown" | "Down" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Space" | " " => Key::Text(" ".into()),
        "ContextMenu" => Key::ContextMenu,
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if mods.cmd => Key::Command(c.to_ascii_lowercase()),
                _ => Key::Text(other.to_owned()),
            }
        }
    };
    KeyEvent { key, mods }
}
