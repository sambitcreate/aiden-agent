//! port-of: renderer/components/browser-recording-card.test.tsx

use aiden_feature_browser::{
    BrowserRecordingRecap, RecordingPlayback, browser_recording_card, browser_recording_size_label,
};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::El;

fn kit(dark: bool) -> (Pal, Type) {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance { dark, ..Default::default() });
    (Pal::new(&applied), Type::of(&applied))
}

fn sample() -> BrowserRecordingRecap {
    BrowserRecordingRecap {
        id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678".to_owned(),
        duration_ms: 72_400,
        size_bytes: 3_250_000,
    }
}

struct CardHarness {
    recording: BrowserRecordingRecap,
    playback: RecordingPlayback,
    reveal_failed: bool,
    is_mac: bool,
    play_calls: Vec<String>,
    reveal_calls: Vec<String>,
    fail_play: bool,
    fail_reveal: bool,
    mounted: bool,
    created_urls: Vec<String>,
    revoked_urls: Vec<String>,
    /// The `<video>`'s player while one is shown (React's `src` object URL).
    player: Option<rune::Player>,
}

impl CardHarness {
    fn new(is_mac: bool) -> Self {
        Self {
            recording: sample(),
            playback: RecordingPlayback::Idle,
            reveal_failed: false,
            is_mac,
            play_calls: Vec::new(),
            reveal_calls: Vec::new(),
            fail_play: false,
            fail_reveal: false,
            mounted: true,
            created_urls: Vec::new(),
            revoked_urls: Vec::new(),
            player: None,
        }
    }

    fn unmount(&mut self) {
        self.mounted = false;
        if let RecordingPlayback::Ready { src } = std::mem::replace(&mut self.playback, RecordingPlayback::Idle) {
            self.player = None;
            self.revoked_urls.push(src);
        }
    }
}

fn view(s: &CardHarness, _cx: &mut rune::Cx<CardHarness>) -> El {
    let (p, t) = kit(false);
    let rec_id_play = s.recording.id.clone();
    let rec_id_rev = s.recording.id.clone();
    browser_recording_card(
        "rec-card",
        &s.recording,
        &s.playback,
        s.reveal_failed,
        s.is_mac,
        s.player.as_ref(),
        move |h: &mut CardHarness, _| {
            h.play_calls.push(rec_id_play.clone());
            if h.fail_play {
                h.playback = RecordingPlayback::Missing;
            } else {
                h.playback = RecordingPlayback::Loading;
            }
        },
        move |h: &mut CardHarness, _| {
            h.reveal_calls.push(rec_id_rev.clone());
            h.reveal_failed = h.fail_reveal;
        },
        true,
        &p,
        &t,
    )
}

fn all_text(h: &Harness<CardHarness>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

/// ts: the card names the recording's length and size, and loads nothing until Play
#[test]
fn the_card_names_the_recordings_length_and_size_and_loads_nothing_until_play() {
    let h = Harness::mount(CardHarness::new(false), view, (600.0, 400.0), false);
    assert!(h.by_role("region", "Browser recording, 1:12").is_some());
    assert!(all_text(&h).contains("1:12 · 3.1 MB"));
    assert!(h.by_role("button", "Play").is_some());
    assert!(h.by_role("button", "Show in folder").is_some());
    assert!(h.by_key("rec-card-player").is_none());
    assert!(h.state().play_calls.is_empty());
    assert!(h.state().reveal_calls.is_empty());
}

/// ts: Play loads that recording's video from this computer and shows a player
#[test]
fn play_loads_that_recordings_video_from_this_computer_and_shows_a_player() {
    let mut h = Harness::mount(CardHarness::new(false), view, (600.0, 400.0), false);
    let play = h.by_role("button", "Play").unwrap();
    h.click_node(&play);
    h.update(|s, _| {
        assert_eq!(s.playback, RecordingPlayback::Loading);
        if s.mounted {
            s.created_urls.push("blob:recording".to_owned());
            s.player = Some(rune::Player::file("blob:recording"));
            s.playback = RecordingPlayback::Ready { src: "blob:recording".to_owned() };
        }
    });
    assert_eq!(h.state().play_calls, vec![sample().id]);
    let video = h.by_key("rec-card-player").expect("the card shows a player");
    assert_eq!(video.info.description.as_deref(), Some("blob:recording"), "the player's src");
    assert!(
        matches!(h.state().player.as_ref().map(rune::Player::source), Some(rune::MediaSource::File(path)) if path.as_os_str() == "blob:recording"),
        "the player plays that recording's video"
    );
    assert!(h.by_role("button", "Play").is_none());
    h.update(|s, _| s.unmount());
    assert_eq!(h.state().revoked_urls, vec!["blob:recording"]);
}

/// ts: leaving the chat while a recording loads never keeps its video in memory
#[test]
fn leaving_the_chat_while_a_recording_loads_never_keeps_its_video_in_memory() {
    let mut h = Harness::mount(CardHarness::new(false), view, (600.0, 400.0), false);
    let play = h.by_role("button", "Play").unwrap();
    h.click_node(&play);
    h.update(|s, _| s.unmount());
    h.update(|s, _| {
        if s.mounted {
            s.created_urls.push("blob:late".to_owned());
            s.playback = RecordingPlayback::Ready { src: "blob:late".to_owned() };
        }
    });
    assert!(h.state().created_urls.is_empty());
}

/// ts: a recording that was deleted says so instead of playing
#[test]
fn a_recording_that_was_deleted_says_so_instead_of_playing() {
    let mut st = CardHarness::new(false);
    st.fail_play = true;
    let mut h = Harness::mount(st, view, (600.0, 400.0), false);
    let play = h.by_role("button", "Play").unwrap();
    h.click_node(&play);
    assert!(all_text(&h).contains("This recording is no longer on this computer."));
    assert!(h.by_key("rec-card-player").is_none());
}

/// ts: Show in Finder asks for that recording, and a missing file says so
#[test]
fn show_in_finder_asks_for_that_recording_and_a_missing_file_says_so() {
    let mut st = CardHarness::new(false);
    st.fail_reveal = true;
    let mut h = Harness::mount(st, view, (600.0, 400.0), false);
    let reveal = h.by_role("button", "Show in folder").unwrap();
    h.click_node(&reveal);
    assert!(all_text(&h).contains("This recording is no longer on this computer."));
    assert_eq!(h.state().reveal_calls, vec![sample().id]);
}

/// ts: sizes read in KB below a megabyte and never as zero
#[test]
fn sizes_read_in_kb_below_a_megabyte_and_never_as_zero() {
    assert_eq!(browser_recording_size_label(1), "1 KB");
    assert_eq!(browser_recording_size_label(640 * 1024), "640 KB");
    assert_eq!(browser_recording_size_label(5 * 1024 * 1024), "5.0 MB");
}
