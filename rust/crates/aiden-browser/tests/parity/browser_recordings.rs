//! port-of: main/services/browser/recordings.test.ts

use std::path::PathBuf;

use aiden_browser::recordings::{
    BrowserRecordingMimeType, browser_recordings_folder, find_browser_recording, read_browser_recording,
};

const MP4_ID: &str = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";
const WEBM_ID: &str = "recording-11111111-2222-4333-8444-555555555555";

fn mp4() -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x24];
    bytes.extend_from_slice(b"ftypisom");
    bytes.extend_from_slice(&[1; 24]);
    bytes
}

fn webm() -> Vec<u8> {
    let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
    bytes.extend_from_slice(&[2; 28]);
    bytes
}

fn store() -> (tempfile::TempDir, PathBuf) {
    let user_data = tempfile::Builder::new().prefix("aiden-recordings-").tempdir().unwrap();
    let folder = browser_recordings_folder(user_data.path());
    std::fs::create_dir_all(&folder).unwrap();
    (user_data, folder)
}

/// ts: a recording is read back by its id after a relaunch, as MP4 or WebM
#[test]
fn a_recording_is_read_back_by_its_id_after_a_relaunch_as_mp4_or_webm() {
    let (user_data, folder) = store();
    std::fs::write(folder.join(format!("{MP4_ID}.mp4")), mp4()).unwrap();
    std::fs::write(folder.join(format!("{WEBM_ID}.webm")), webm()).unwrap();
    assert_eq!(read_browser_recording(user_data.path(), MP4_ID), Some((BrowserRecordingMimeType::Mp4, mp4())));
    assert_eq!(read_browser_recording(user_data.path(), WEBM_ID), Some((BrowserRecordingMimeType::Webm, webm())));
    assert_eq!(
        find_browser_recording(user_data.path(), MP4_ID).map(|r| r.path),
        Some(folder.join(format!("{MP4_ID}.mp4")))
    );
    assert_eq!(read_browser_recording(user_data.path(), "recording-99999999-2222-4333-8444-555555555555"), None);
}

/// ts: only the recorder's own ids, files and video bytes are ever opened
#[test]
fn only_the_recorders_own_ids_files_and_video_bytes_are_ever_opened() {
    let (user_data, folder) = store();
    let outside = user_data.path().join("secret.mp4");
    std::fs::write(&outside, mp4()).unwrap();
    for id in ["../secret", "recording-../../secret", &format!("{MP4_ID}/.."), "secret", ""] {
        assert_eq!(find_browser_recording(user_data.path(), id), None, "{id}");
    }
    // A link planted under a recording's name is not followed.
    std::os::unix::fs::symlink(&outside, folder.join(format!("{MP4_ID}.mp4"))).unwrap();
    assert_eq!(read_browser_recording(user_data.path(), MP4_ID), None);
    // Bytes that aren't the video their name says are refused.
    std::fs::write(folder.join(format!("{WEBM_ID}.webm")), mp4()).unwrap();
    assert_eq!(read_browser_recording(user_data.path(), WEBM_ID), None);
}
