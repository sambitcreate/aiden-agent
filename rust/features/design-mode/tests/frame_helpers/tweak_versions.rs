//! port-of: renderer/design/tweak-versions.test.ts

use aiden_design_core::schema::{
    DESIGN_FIRST_PAGE_ID, DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignCanvasParseResult, DesignFrame,
    DesignFrameKind, empty_design_canvas, parse_design_canvas,
};
use aiden_design_core::tweaks::{DesignTweakValues, DesignTweakVersion};
use aiden_feature_design_mode::frame_helpers::tweak_versions::{
    DESIGN_TWEAK_PICTURE_SIDE, DESIGN_TWEAK_V1, TweakPictureCanvasView, TweakVersionPictureStore,
    show_design_tweak_versions, shrink_design_picture, shrink_design_picture_default,
};
use aiden_studio::{StudioImageDimensionLimits, validate_studio_image};

fn tweak_map(pairs: &[(&str, &str)]) -> DesignTweakValues {
    let mut map = DesignTweakValues::new();
    for &(k, v) in pairs {
        map.insert(k.to_owned(), v.to_owned());
    }
    map
}

fn page_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, "Picker", DESIGN_FIRST_PAGE_ID);
    f.path = Some("design/picker.html".to_owned());
    f.x = 100.0;
    f.y = 200.0;
    f.w = 390.0;
    f.h = 800.0;
    f.design_width = Some(390);
    f.created_by = DesignAuthor::Aiden;
    f.tweaks = Some(tweak_map(&[("--accent", "#ff0055")]));
    f.tweak_versions = Some(vec![
        DesignTweakVersion {
            id: "v-2".to_owned(),
            name: "V2".to_owned(),
            tweaks: Some(tweak_map(&[("data-density", "compact")])),
            dark: None,
        },
        DesignTweakVersion { id: "v-3".to_owned(), name: "Night".to_owned(), tweaks: None, dark: Some(true) },
    ]);
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn counter() -> impl FnMut() -> String {
    let mut n = 0usize;
    move || {
        n += 1;
        format!("new-{n}")
    }
}

fn inside(outer: &DesignFrame, inner: &DesignFrame) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn overlap(a: &DesignFrame, b: &DesignFrame) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// ts: Show all lays out V1 and each saved version as its own page, in a group beside the original
#[test]
fn show_all_lays_out_v1_and_saved_versions_in_group_beside_original() {
    let original = page_frame("page");
    let shown = show_design_tweak_versions(&canvas(vec![original.clone()]), "page", counter()).expect("shown");
    let group = shown.doc.frames.iter().find(|f| f.id == shown.group_id).expect("group");
    let copies: Vec<&DesignFrame> =
        shown.ids.iter().map(|id| shown.doc.frames.iter().find(|f| &f.id == id).expect("copy")).collect();

    assert_eq!(group.kind, DesignFrameKind::Group);
    assert_eq!(
        copies.iter().map(|c| (c.title.as_str(), c.tweaks.clone(), c.dark)).collect::<Vec<_>>(),
        vec![
            ("Picker · V1", None, None),
            ("Picker · V2", Some(tweak_map(&[("data-density", "compact")])), None),
            ("Picker · Night", None, Some(true)),
        ]
    );
    for copy in &copies {
        assert_eq!(copy.path, original.path);
        assert_eq!(copy.group_id.as_deref(), Some(group.id.as_str()));
        assert_eq!(copy.tweak_versions, None, "a copy shows one version; it doesn't carry the list");
        assert!(inside(group, copy), "{} sits inside the group", copy.title);
        assert!(!overlap(copy, &original), "{} doesn't cover the original", copy.title);
    }
    assert!(!overlap(group, &original));
    assert!(!overlap(copies[0], copies[1]) && !overlap(copies[1], copies[2]));
    assert_eq!(shown.doc.frames.iter().find(|f| f.id == "page"), Some(&original));

    // Result is accepted verbatim by `parse_design_canvas` with 0 dropped frames.
    let val = aiden_json::to_value(&shown.doc).expect("serialize canvas");
    match parse_design_canvas(&val) {
        DesignCanvasParseResult::Ok { doc, dropped } => {
            assert_eq!(dropped, 0);
            let parsed_ids: Vec<String> = doc
                .frames
                .iter()
                .filter(|f| f.group_id.as_deref() == Some(group.id.as_str()))
                .map(|f| f.id.clone())
                .collect();
            assert_eq!(parsed_ids, shown.ids);
        }
        DesignCanvasParseResult::Err { issues } => panic!("parse_design_canvas failed: {issues:?}"),
    }
}

/// ts: many versions of a wide page wrap into rows that stay within a group's largest size
#[test]
fn many_versions_of_wide_page_wrap_within_max_group_size() {
    let versions: Vec<DesignTweakVersion> = (0..12)
        .map(|index| DesignTweakVersion {
            id: format!("v-{}", index + 2),
            name: format!("V{}", index + 2),
            tweaks: None,
            dark: None,
        })
        .collect();
    let mut wide = page_frame("page");
    wide.w = 1440.0;
    wide.h = 900.0;
    wide.tweak_versions = Some(versions);

    let shown = show_design_tweak_versions(&canvas(vec![wide]), "page", counter()).expect("shown");
    let group = shown.doc.frames.iter().find(|f| f.id == shown.group_id).expect("group");
    assert!(group.w <= DesignCanvasLimits::MAX_SIZE && group.h <= DesignCanvasLimits::MAX_SIZE);

    let copies: Vec<&DesignFrame> =
        shown.doc.frames.iter().filter(|f| f.group_id.as_deref() == Some(group.id.as_str())).collect();
    assert_eq!(copies.len(), 13);
    for (index, copy) in copies.iter().enumerate() {
        assert!(inside(group, copy));
        for other in &copies[index + 1..] {
            assert!(!overlap(copy, other), "{} and {} overlap", copy.title, other.title);
        }
    }
}

/// ts: Show all needs saved versions and room on the canvas
#[test]
fn show_all_requires_saved_versions_and_room() {
    let mut no_versions = page_frame("page");
    no_versions.tweak_versions = None;
    assert!(show_design_tweak_versions(&canvas(vec![no_versions]), "page", counter()).is_none());

    let mut artifact = page_frame("page");
    artifact.kind = DesignFrameKind::Artifact;
    assert!(show_design_tweak_versions(&canvas(vec![artifact]), "page", counter()).is_none());

    assert!(show_design_tweak_versions(&canvas(vec![page_frame("page")]), "missing", counter()).is_none());

    let mut crowded = vec![page_frame("page")];
    for index in 0..(DesignCanvasLimits::FRAMES_PER_PAGE - 2) {
        let mut note = DesignFrame::new(format!("note-{index}"), DesignFrameKind::Note, "Note", DESIGN_FIRST_PAGE_ID);
        note.y = 5000.0 + (index as f64) * 10.0;
        note.created_by = DesignAuthor::Person;
        crowded.push(note);
    }
    assert!(show_design_tweak_versions(&canvas(crowded), "page", counter()).is_none());
}

/// ts: Show all steps past whatever already sits to the page's right, so nothing on the page is covered
#[test]
fn show_all_steps_past_existing_frames_to_the_right() {
    let original = page_frame("page");
    let mut neighbour = page_frame("neighbour");
    neighbour.tweak_versions = None;
    neighbour.title = "Pricing".to_owned();
    neighbour.x = original.x + original.w + 64.0;

    let mut note = DesignFrame::new("note", DesignFrameKind::Note, "Note", DESIGN_FIRST_PAGE_ID);
    note.x = neighbour.x + neighbour.w + 40.0;
    note.y = 300.0;
    note.w = 240.0;
    note.h = 160.0;
    note.created_by = DesignAuthor::Person;

    let shown =
        show_design_tweak_versions(&canvas(vec![original.clone(), neighbour.clone(), note.clone()]), "page", counter())
            .expect("shown");
    let group = shown.doc.frames.iter().find(|f| f.id == shown.group_id).expect("group");
    for other in [&original, &neighbour, &note] {
        assert!(!overlap(group, other), "the group covers {}", other.title);
    }
    for id in &shown.ids {
        let copy = shown.doc.frames.iter().find(|f| &f.id == id).expect("copy");
        assert!(inside(group, copy));
    }
}

struct FakeCanvasView {
    current: Option<DesignFrame>,
    file_version: u64,
}

impl TweakPictureCanvasView for FakeCanvasView {
    fn frame_now(&self, _frame_id: &str) -> Option<DesignFrame> {
        self.current.clone()
    }
    fn file_version(&self, _frame: &DesignFrame) -> u64 {
        self.file_version
    }
}

/// ts: a version's picture checks the canvas's frame as it is when taken, whoever asked for it
#[test]
fn version_picture_checks_live_frame_before_and_after_capture() {
    let mut store = TweakVersionPictureStore::new();
    let mut shot_frame = page_frame("shot-a");
    shot_frame.tweaks = Some(tweak_map(&[("data-density", "compact")]));
    let mut view = FakeCanvasView { current: Some(shot_frame.clone()), file_version: 1 };
    let mut shots = 0usize;

    // 1. Scheduled for V2, then frame changes to roomy before delay fires -> 0 captures.
    store.schedule_picture("shot-a", "v-2", 20);
    if let Some(f) = view.current.as_mut() {
        f.tweaks = Some(tweak_map(&[("data-density", "roomy")]));
    }
    let reqs = store.tick(40, &view);
    shots += reqs.len();
    assert_eq!(shots, 0, "no picture of a look that isn't V2");

    // 2. Back on V2: capture starts, then page switches to Night before capture resolves -> discarded.
    if let Some(f) = view.current.as_mut() {
        f.tweaks = Some(tweak_map(&[("data-density", "compact")]));
    }
    store.schedule_picture("shot-a", "v-2", 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 1);
    if let Some(f) = view.current.as_mut() {
        f.tweaks = None;
        f.dark = Some(true);
    }
    assert!(!store.complete_capture(reqs[0].ticket, Some("data:image/png;base64,TkIHVA==".to_owned()), &view));
    assert_eq!(store.picture("shot-a", "v-2", None), None, "Night's look isn't filed under V2");

    // 3. V2 deleted while capture is in flight -> nothing kept.
    if let Some(f) = view.current.as_mut() {
        f.dark = None;
        f.tweaks = Some(tweak_map(&[("data-density", "compact")]));
    }
    store.schedule_picture("shot-a", "v-2", 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 2);
    if let Some(f) = view.current.as_mut() {
        f.tweak_versions = f.tweak_versions.take().map(|vs| vs.into_iter().filter(|v| v.id != "v-2").collect());
    }
    assert!(!store.complete_capture(reqs[0].ticket, Some("data:image/png;base64,VjI=".to_owned()), &view));
    assert_eq!(store.picture("shot-a", "v-2", None), None);

    // 4. Frame left the canvas -> nothing taken.
    view.current = None;
    store.schedule_picture("shot-a", DESIGN_TWEAK_V1, 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 2, "no picture once the frame is gone");

    // 5. Left alone on V1 -> gets its picture.
    let mut v1_frame = page_frame("shot-a");
    v1_frame.tweaks = None;
    view.current = Some(v1_frame);
    store.schedule_picture("shot-a", DESIGN_TWEAK_V1, 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 3);
    assert!(store.complete_capture(reqs[0].ticket, Some("data:image/png;base64,VjE=".to_owned()), &view));
    assert_eq!(store.picture("shot-a", DESIGN_TWEAK_V1, Some(1)), Some("data:image/png;base64,VjE="));

    // 6. Shown again from same file version -> cached picture kept, no new capture.
    store.schedule_picture("shot-a", DESIGN_TWEAK_V1, 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 3);

    // 7. File version changes -> old picture no longer counts, new capture starts.
    view.file_version = 2;
    assert_eq!(store.picture("shot-a", DESIGN_TWEAK_V1, Some(2)), None);
    store.schedule_picture("shot-a", DESIGN_TWEAK_V1, 0);
    let reqs = store.tick(0, &view);
    shots += reqs.len();
    assert_eq!(shots, 4);

    // 8. File changes again while capture runs -> not filed under either version.
    view.file_version = 3;
    assert!(!store.complete_capture(reqs[0].ticket, Some("data:image/png;base64,VjFi".to_owned()), &view));
    assert_eq!(store.picture("shot-a", DESIGN_TWEAK_V1, Some(2)), None);
    assert_eq!(store.picture("shot-a", DESIGN_TWEAK_V1, Some(3)), None);
}

fn solid_png_data_url(width: u32, height: u32) -> String {
    fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in kind.iter().chain(data.iter()) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(&kind, data).to_be_bytes());
    }
    let stride = (width as usize) * 4;
    let mut row_bytes = Vec::with_capacity(stride + 1);
    row_bytes.push(0);
    for _ in 0..width {
        row_bytes.extend_from_slice(&[64, 128, 240, 255]);
    }
    let mut raw = Vec::with_capacity((height as usize) * row_bytes.len());
    for _ in 0..height {
        raw.extend_from_slice(&row_bytes);
    }
    let mut zlib = vec![0x78u8, 0x01];
    let mut offset = 0;
    while offset < raw.len() {
        let n = (raw.len() - offset).min(65535);
        zlib.push(u8::from(offset + n >= raw.len()));
        let len = n as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + n]);
        offset += n;
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in &raw {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

    let mut png = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    push_chunk(&mut png, *b"IHDR", &ihdr);
    push_chunk(&mut png, *b"IDAT", &zlib);
    push_chunk(&mut png, *b"IEND", &[]);

    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(png.len().div_ceil(3) * 4);
    for chunk in png.chunks(3) {
        let triple = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        b64.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        b64.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        b64.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        b64.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    format!("data:image/png;base64,{b64}")
}

fn decode_png_data_url_bytes(url: &str) -> Vec<u8> {
    let b64 = url.strip_prefix("data:image/png;base64,").expect("png data url");
    let val = |b: u8| match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("invalid base64"),
    };
    let mut out = Vec::new();
    for chunk in b64.as_bytes().as_chunks::<4>().0 {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]);
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]);
                out.push((c << 6) | d);
            }
        }
    }
    out
}

#[test]
fn shrink_design_picture_downscales_oversized_png_and_preserves_small_or_invalid() {
    let big = solid_png_data_url(320, 200);
    let shrunk = shrink_design_picture_default(&big);
    assert_ne!(shrunk, big, "oversized 320x200 PNG should be downscaled to 160x100");
    let shrunk_bytes = decode_png_data_url_bytes(&shrunk);
    let info = validate_studio_image(&shrunk_bytes, Some("image/png"), StudioImageDimensionLimits::default())
        .expect("shrunk output must be a valid PNG");
    assert_eq!((info.width, info.height), (DESIGN_TWEAK_PICTURE_SIDE, 100));

    let small = solid_png_data_url(120, 80);
    assert_eq!(shrink_design_picture(&small, DESIGN_TWEAK_PICTURE_SIDE), small, "small picture stays untouched");

    let garbage = "data:image/png;base64,not-a-real-png";
    assert_eq!(shrink_design_picture(garbage, DESIGN_TWEAK_PICTURE_SIDE), garbage, "undecodable falls back cleanly");
}
