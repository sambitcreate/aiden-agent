//! `BrowserRecordingCard` (`renderer/components/browser-recording-card.tsx`): compact card for a
//! recorded browser session under its activity line.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use crate::host::{browser_recording_duration_label, browser_recording_size_label};

/// Wire shape of a browser recording recap (`BrowserRecordingRecapV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserRecordingRecap {
    /// Recording id.
    pub id: String,
    /// Duration in ms.
    pub duration_ms: u64,
    /// File size in bytes.
    pub size_bytes: u64,
}

/// Playback phase of [`browser_recording_card`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RecordingPlayback {
    /// Not loaded yet (bytes stay on disk until Play is pressed).
    #[default]
    Idle,
    /// Loading recording bytes.
    Loading,
    /// Loaded and ready to play.
    Ready {
        /// The recording's local video file (React's object URL over its bytes).
        src: String,
    },
    /// File missing from disk.
    Missing,
}

/// Renders `BrowserRecordingCard` matching `renderer/components/browser-recording-card.tsx`.
#[allow(clippy::too_many_arguments, reason = "explicit stateless view arguments")]
pub fn browser_recording_card<S: 'static>(
    key: &str,
    recording: &BrowserRecordingRecap,
    playback: &RecordingPlayback,
    reveal_failed: bool,
    is_mac: bool,
    player: Option<&rune::Player>,
    on_play: impl Fn(&mut S, &mut Tx) + 'static,
    on_reveal: impl Fn(&mut S, &mut Tx) + 'static,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let duration = browser_recording_duration_label(recording.duration_ms);
    let size = browser_recording_size_label(recording.size_bytes);
    let title = format!("Browser recording, {duration}");
    let noun = if is_mac { "Mac" } else { "computer" };
    let missing_copy = format!("This recording is no longer on this {noun}.");
    let reveal_label = if is_mac { "Show in Finder" } else { "Show in folder" };

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .grow(1.0)
                .min_w(0.0)
                .child(icon(&lucide::VIDEO, 14.0).color(p.text2))
                .child(text("Browser recording").font(t.small).color(p.text2).truncate())
                .child(text(format!("{duration} · {size}")).font(t.small).color(p.text3)),
        )
        .child(
            Button::new(format!("{key}-reveal"), reveal_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::FOLDER_OPEN)
                .reduced(reduced)
                .on_press(on_reveal)
                .build(p, t),
        );

    let mut card = col()
        .key(key.to_owned())
        .role("region")
        .label(title.clone())
        .w_full()
        .radius(RADII.card)
        .fill(p.well)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .child(header);

    match playback {
        RecordingPlayback::Ready { src } => {
            // `<video aria-label controls autoPlay playsInline src className="mt-2.5 max-h-90 w-full
            // rounded-control bg-well object-contain">`: the player letterboxes the clip in the
            // card's width, at most 360 tall, at the clip's own aspect ratio.
            let (w, h) = player.and_then(rune::Player::natural_size).unwrap_or((16, 9));
            let aspect = if w > 0 { h as f32 / w as f32 } else { 9.0 / 16.0 };
            let mut video = rune::el()
                .key(format!("{key}-player"))
                .role("figure")
                .label(title)
                .description(src.clone())
                .w_full()
                .aspect_ratio(1.0 / aspect)
                .max_h(360.0)
                .radius(RADII.control)
                .fill(p.well);
            if let Some(player) = player {
                video = video.video(player, rune::SurfaceFit::Fit);
            }
            card = card.child(video);
        }
        RecordingPlayback::Idle | RecordingPlayback::Loading | RecordingPlayback::Missing => {
            let loading = *playback == RecordingPlayback::Loading;
            let mut actions = row().items_center().gap(8.0).child(
                Button::new(format!("{key}-play"), if loading { "Loading…" } else { "Play" })
                    .size(Size::Small)
                    .icon(&lucide::PLAY)
                    .disabled(loading)
                    .reduced(reduced)
                    .on_press(on_play)
                    .build(p, t),
            );
            if *playback == RecordingPlayback::Missing {
                actions = actions.child(
                    text(missing_copy.clone())
                        .key(format!("{key}-missing"))
                        .role("status")
                        .font(t.small)
                        .color(p.text2),
                );
            }
            card = card.child(actions);
        }
    }

    if reveal_failed && *playback != RecordingPlayback::Missing {
        card = card
            .child(text(missing_copy).key(format!("{key}-reveal-missing")).role("status").font(t.small).color(p.text2));
    }

    card
}
