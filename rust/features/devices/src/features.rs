//! Device features UI helpers (`renderer/components/device-features.tsx`).

use aiden_devices::shared::devices::DevicePlatform;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};

/// Formats the AX overlay status line.
pub fn ax_overlay_status_text(loading: bool, element_count: usize, error: Option<&str>) -> String {
    if loading {
        return "Loading elements…".to_owned();
    }
    if let Some(e) = error {
        return e.to_owned();
    }
    if element_count == 1 { "1 element".to_owned() } else { format!("{element_count} elements") }
}

/// Formats a hovered AX element label + role, falling back to "Unlabeled".
pub fn ax_hovered_display(label: Option<&str>, role: Option<&str>) -> String {
    let lbl = label.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Unlabeled");
    match role.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => format!("{lbl} ({r})"),
        None => lbl.to_owned(),
    }
}

/// Clamps a hovered AX label x-position so it stays inside the screen width.
pub fn clamp_hover_label_x(x: f64, label_width: f64, screen_width: f64) -> f64 {
    let max_x = (screen_width - label_width - 4.0).max(4.0);
    x.clamp(4.0, max_x)
}

/// Renders the device features drawer section (AX overlay, clipboard, log, erase, recording).
#[allow(clippy::too_many_arguments)]
pub fn device_features_drawer_section(
    p: &Pal,
    t: &Type,
    platform: DevicePlatform,
    local: bool,
    input_connected: bool,
    overlay_on: bool,
    log_open: bool,
    recording_elapsed_secs: Option<u32>,
) -> El {
    let mut root = col().key("device-features-drawer").px(12.0).py(12.0).gap(8.0);

    // Accessibility overlay (both local and paired)
    root = root.child(
        row().gap(6.0).child(
            Button::<()>::new("feat-ax-overlay", "Accessibility overlay")
                .variant(if overlay_on { Variant::Accent } else { Variant::Muted })
                .size(Size::Small)
                .build(p, t),
        ),
    );

    // Clipboard
    if local {
        let mut clip_row = row().gap(6.0);
        clip_row = clip_row.child(
            Button::<()>::new("feat-paste", "Paste to device")
                .variant(Variant::Muted)
                .size(Size::Small)
                .disabled(!input_connected)
                .build(p, t),
        );
        if !input_connected {
            clip_row = clip_row.child(text("Reconnect input to paste").font(t.small).color(p.text2));
        }
        if platform == DevicePlatform::Ios {
            clip_row = clip_row.child(
                Button::<()>::new("feat-copy", "Copy from device")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(p, t),
            );
        } else {
            clip_row = clip_row
                .child(
                    Button::<()>::new("feat-copy", "Copy from device")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .disabled(true)
                        .build(p, t),
                )
                .child(text("Android emulators cannot read clipboard.").font(t.small).color(p.text2));
        }
        root = root.child(clip_row);
    }

    // Event log / Logcat (both local and paired)
    let log_label = if platform == DevicePlatform::Android { "Logcat" } else { "Event log" };
    root = root.child(
        Button::<()>::new("feat-log", log_label)
            .variant(if log_open { Variant::Accent } else { Variant::Muted })
            .size(Size::Small)
            .build(p, t),
    );
    if log_open {
        let mut log_bar = row()
            .gap(6.0)
            .child(Button::<()>::new("log-filter", "Filter").variant(Variant::Muted).size(Size::Small).build(p, t))
            .child(Button::<()>::new("log-pause", "Pause").variant(Variant::Muted).size(Size::Small).build(p, t))
            .child(Button::<()>::new("log-clear", "Clear").variant(Variant::Muted).size(Size::Small).build(p, t))
            .child(Button::<()>::new("log-copy", "Copy").variant(Variant::Muted).size(Size::Small).build(p, t));
        if platform == DevicePlatform::Android {
            log_bar = log_bar.child(
                Button::<()>::new("log-frontmost", "Frontmost app only")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(p, t),
            );
        }
        root = root.child(log_bar);
    }

    // Screenshot split control
    root = root.child(
        row()
            .gap(6.0)
            .child(
                Button::<()>::new("feat-attach", "Attach to chat")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .build(p, t),
            )
            .child(Button::<()>::new("feat-save", "Save PNG…").variant(Variant::Muted).size(Size::Small).build(p, t)),
    );

    // Recording (local only)
    if local {
        let rec_text = match recording_elapsed_secs {
            Some(secs) => format!("Recording {:02}:{:02}", secs / 60, secs % 60),
            None => {
                if platform == DevicePlatform::Android {
                    "Record (3 min max)".to_owned()
                } else {
                    "Record".to_owned()
                }
            }
        };
        root = root
            .child(Button::<()>::new("feat-record", rec_text).variant(Variant::Muted).size(Size::Small).build(p, t));
    }

    // Erase (local only)
    if local {
        root = root.child(
            Button::<()>::new("feat-erase", "Erase device").variant(Variant::Destructive).size(Size::Small).build(p, t),
        );
    }

    root
}
