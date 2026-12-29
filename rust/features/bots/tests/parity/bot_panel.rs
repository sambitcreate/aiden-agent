//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! The Library's files state. The panel around it runs in the desktop's `bot_side_panel`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::let_underscore_must_use,
    clippy::bool_assert_comparison,
    reason = "tests fail loudly"
)]

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use aiden_feature_bots::bot_panel::{
    BotFilesHost, BotFilesState, BotLibraryFileKind, BotLibraryFilter, FilesReply, Load, WorkspaceFileDocument,
    WorkspaceFileEntry, WorkspaceFileIndex, WorkspaceImageDocument, build_library_sections, classify_library_file,
    library_visible_count,
};

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// The start of the UTC day of `now`: the tests' own time zone.
fn day_start(now: f64) -> f64 {
    now - now.rem_euclid(86_400_000.0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileCall {
    channel: String,
    args: Vec<String>,
}

impl FileCall {
    fn is(&self, channel: &str) -> bool {
        self.channel == channel
    }
}

type ListHandler = Box<dyn FnMut(&str) -> FilesReply<WorkspaceFileIndex>>;
type ReadHandler = Box<dyn FnMut(&str, &str) -> FilesReply<WorkspaceFileDocument>>;
type ImageHandler = Box<dyn FnMut(&str, &str) -> FilesReply<WorkspaceImageDocument>>;
type RevealHandler = Box<dyn FnMut(&str, &str) -> Result<String, String>>;

struct FilesHostState {
    list: Option<ListHandler>,
    read: Option<ReadHandler>,
    image: Option<ImageHandler>,
    reveal: Option<RevealHandler>,
    calls: Vec<FileCall>,
}

#[derive(Clone)]
struct TestFilesHost {
    state: Rc<RefCell<FilesHostState>>,
}

impl TestFilesHost {
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(FilesHostState {
                list: None,
                read: None,
                image: None,
                reveal: None,
                calls: Vec::new(),
            })),
        }
    }

    fn list(self, f: impl FnMut(&str) -> FilesReply<WorkspaceFileIndex> + 'static) -> Self {
        self.state.borrow_mut().list = Some(Box::new(f));
        self
    }

    fn read(self, f: impl FnMut(&str, &str) -> FilesReply<WorkspaceFileDocument> + 'static) -> Self {
        self.state.borrow_mut().read = Some(Box::new(f));
        self
    }

    fn image(self, f: impl FnMut(&str, &str) -> FilesReply<WorkspaceImageDocument> + 'static) -> Self {
        self.state.borrow_mut().image = Some(Box::new(f));
        self
    }

    fn reveal(self, f: impl FnMut(&str, &str) -> Result<String, String> + 'static) -> Self {
        self.state.borrow_mut().reveal = Some(Box::new(f));
        self
    }

    fn into_rc(self) -> Rc<RefCell<dyn BotFilesHost>> {
        Rc::new(RefCell::new(self))
    }

    fn count(&self, channel: &str) -> usize {
        self.state.borrow().calls.iter().filter(|call| call.is(channel)).count()
    }

    fn args_for(&self, channel: &str) -> Vec<Vec<String>> {
        self.state.borrow().calls.iter().filter(|call| call.is(channel)).map(|call| call.args.clone()).collect()
    }
}

impl BotFilesHost for TestFilesHost {
    fn files_list(&mut self, bot_id: &str) -> FilesReply<WorkspaceFileIndex> {
        let mut state = self.state.borrow_mut();
        state.calls.push(FileCall { channel: "bots:files:list".to_owned(), args: vec![bot_id.to_owned()] });
        match state.list.as_mut() {
            Some(handler) => handler(bot_id),
            None => FilesReply::Ready(Err("no list handler".to_owned())),
        }
    }

    fn files_read(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(FileCall { channel: "bots:files:read".to_owned(), args: vec![bot_id.to_owned(), path.to_owned()] });
        match state.read.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => FilesReply::Ready(Err(format!("{path} is not a file."))),
        }
    }

    fn files_read_image(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument> {
        let mut state = self.state.borrow_mut();
        state.calls.push(FileCall {
            channel: "bots:files:readImage".to_owned(),
            args: vec![bot_id.to_owned(), path.to_owned()],
        });
        match state.image.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => FilesReply::Ready(Err(format!("{path} is not a supported image."))),
        }
    }

    fn files_reveal(&mut self, bot_id: &str, path: &str) -> Result<String, String> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(FileCall { channel: "bots:files:reveal".to_owned(), args: vec![bot_id.to_owned(), path.to_owned()] });
        match state.reveal.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => Ok(path.to_owned()),
        }
    }
}

fn groceries_index() -> WorkspaceFileIndex {
    WorkspaceFileIndex {
        entries: vec![
            WorkspaceFileEntry::directory("lists", "lists", "", 0),
            WorkspaceFileEntry::in_dir("lists/groceries.md", "groceries.md", "lists", 1, Some(1.0)),
        ],
        truncated: false,
        skipped_directories: 0,
        root_path: None,
    }
}

fn groceries_doc(path: &str) -> WorkspaceFileDocument {
    WorkspaceFileDocument {
        path: path.to_owned(),
        content: "eggs\nmilk".to_owned(),
        size: Some(9.0),
        modified_at: Some(1.0),
        version: Some("v1".to_owned()),
    }
}

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("aiden-bot-panel-{name}-{}-{n}", std::process::id()));
    let _ignored = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");
    root
}

fn base64_decode(input: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(index) = TABLE.iter().position(|c| *c == byte) else { continue };
        buffer = (buffer << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}

/// ts: buildLibrarySections handles NaN modifiedAt and NFD macOS filenames cleanly
#[test]
fn build_library_sections_handles_nan_modified_at_and_nfd_macos_filenames_cleanly() {
    let day_ms = 86_400_000.0;
    let now = 20_000.0 * day_ms + 12.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::file("a.md", "a.md", Some(f64::NAN)),
        WorkspaceFileEntry::file("Cafe\u{0301}.md", "Cafe\u{0301}.md", Some(now - 1000.0)),
        WorkspaceFileEntry::file("b.md", "b.md", Some(now - 2000.0)),
    ];
    let sections = build_library_sections(&entries, BotLibraryFilter::All, "", day_start(now));
    let shape: Vec<(String, Vec<String>)> = sections
        .iter()
        .map(|section| {
            (
                section.id.label().to_lowercase().replace(' ', "_"),
                section.items.iter().map(|item| item.entry.path.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("today".to_owned(), vec!["Cafe\u{0301}.md".to_owned(), "b.md".to_owned()]),
            ("older".to_owned(), vec!["a.md".to_owned()]),
        ]
    );
    let matched = build_library_sections(
        &[WorkspaceFileEntry::file("Cafe\u{0301}.md", "Cafe\u{0301}.md", Some(now - 1000.0))],
        BotLibraryFilter::All,
        "cafe",
        day_start(now),
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].items[0].display_name, "Café.md");
    assert_eq!(matched[0].items[0].ranges, vec![std::ops::Range { start: 0usize, end: 4 }]);
}

/// ts: coming back to Library keeps the list and the open file on screen while they are read again
#[test]
fn coming_back_to_library_keeps_the_list_and_the_open_file_on_screen_while_they_are_read_again() {
    let list_calls = Rc::new(Cell::new(0u32));
    let read_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let read_calls_host = Rc::clone(&read_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            if list_calls_host.get() == 1 { FilesReply::Ready(Ok(groceries_index())) } else { FilesReply::Pending }
        })
        .read(move |_, path| {
            read_calls_host.set(read_calls_host.get() + 1);
            if read_calls_host.get() == 1 { FilesReply::Ready(Ok(groceries_doc(path))) } else { FilesReply::Pending }
        });
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.clone().into_rc());
    files.set_active(true);
    assert!(matches!(files.index, Load::Ready { .. }));
    files.set_active(false);
    files.set_active(true);
    assert_eq!(list_calls.get(), 2);
    assert!(matches!(files.index, Load::Ready { .. }), "the list stays while it is read again");
    assert!(!matches!(files.index, Load::Loading));
    let list_token = files.pending_list_token().expect("pending list");
    assert!(files.resolve_list(list_token, Ok(groceries_index())));

    files.open_file("lists/groceries.md");
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    files.set_active(false);
    files.set_active(true);
    assert_eq!(read_calls.get(), 2);
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert!(!matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Loading)));
    let read_token = files.pending_read_token().expect("pending read");
    assert!(files.resolve_read(
        read_token,
        Ok(WorkspaceFileDocument {
            path: "lists/groceries.md".to_owned(),
            content: "eggs\nmilk\nbread".to_owned(),
            size: Some(15.0),
            modified_at: Some(2.0),
            version: Some("v2".to_owned()),
        })
    ));
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk\nbread"));
}

/// ts: a list that fails to refresh stays on screen with the failure above it, and Try again reads only the list
#[test]
fn a_list_that_fails_to_refresh_stays_on_screen_with_the_failure_above_it_and_try_again_reads_only_the_list() {
    let list_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            if list_calls_host.get() == 2 {
                FilesReply::Ready(Err("disk went away".to_owned()))
            } else {
                FilesReply::Ready(Ok(groceries_index()))
            }
        })
        .read(|_, path| FilesReply::Ready(Ok(groceries_doc(path))));
    let host_handle = host.clone();
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    files.set_active(true);
    assert!(matches!(files.index, Load::Ready { .. }));
    files.set_active(false);
    files.set_active(true);
    match &files.index {
        Load::Ready { value, refresh_error } => {
            assert_eq!(refresh_error.as_deref(), Some("disk went away"));
            assert!(!value.entries.is_empty());
        }
        other => panic!("expected ready with refresh error, got {other:?}"),
    }
    assert!(files.all_entries().iter().any(|e| e.path == "lists/groceries.md"));
    files.retry_list();
    assert_eq!(list_calls.get(), 3);
    assert!(matches!(&files.index, Load::Ready { refresh_error: None, .. }));
    assert_eq!(host_handle.count("bots:files:read"), 0, "Try again read nothing else");
}

/// ts: a Bot's turn ending re-reads the open Library list, so a file it just wrote shows without Refresh
#[test]
fn a_bots_turn_ending_rereads_the_open_library_list_so_a_file_it_just_wrote_shows_without_refresh() {
    let written = Rc::new(Cell::new(false));
    let written_host = Rc::clone(&written);
    let host = TestFilesHost::new().list(move |_| {
        let mut index = groceries_index();
        if written_host.get() {
            index.entries.push(WorkspaceFileEntry::in_dir("lists/todo.md", "todo.md", "lists", 1, Some(2.0)));
        }
        FilesReply::Ready(Ok(index))
    });
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    files.set_active(true);
    assert!(!files.sections(0.0).iter().any(|s| s.items.iter().any(|i| i.entry.name == "todo.md")));
    written.set(true);
    files.on_bot_changed("bot-1", true);
    assert!(files.sections(0.0).iter().any(|s| s.items.iter().any(|i| i.entry.name == "todo.md")));
}

/// ts: a chip whose file can't be read shows why, Try again reads only that file, and All files still works
#[test]
fn a_chip_whose_file_cant_be_read_shows_why_try_again_reads_only_that_file_and_all_files_still_works() {
    let list_calls = Rc::new(Cell::new(0u32));
    let read_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let read_calls_host = Rc::clone(&read_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            FilesReply::Ready(Ok(groceries_index()))
        })
        .read(move |_, path| {
            read_calls_host.set(read_calls_host.get() + 1);
            if read_calls_host.get() == 1 {
                FilesReply::Ready(Err("permission denied".to_owned()))
            } else {
                FilesReply::Ready(Ok(groceries_doc(path)))
            }
        });
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    files.open_file("lists/groceries.md");
    files.set_active(true);
    match &files.viewer {
        Some(aiden_feature_bots::bot_panel::FileViewerState::Failed { message }) => {
            assert_eq!(message, "permission denied");
        }
        other => panic!("expected failed viewer, got {other:?}"),
    }
    assert_eq!(list_calls.get(), 1);
    files.retry_document();
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert_eq!(read_calls.get(), 2);
    assert_eq!(list_calls.get(), 1, "the list was not read again");
    files.show_all_files();
    assert!(matches!(files.index, Load::Ready { .. }));
}

/// ts: Library filters by All/Media/Files, searches, and folds long groups behind Show more
#[test]
fn library_filters_by_all_media_files_searches_and_folds_long_groups_behind_show_more() {
    let day = 86_400_000.0;
    let now = 20_000.0 * day + 15.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::in_dir("media/shot-1.png", "shot-1.png", "media", 1, Some(now - 1000.0)),
        WorkspaceFileEntry::file("claims.csv", "claims.csv", Some(now - 30.0 * day)),
        WorkspaceFileEntry::file("roadster.zip", "roadster.zip", Some(now - 31.0 * day)),
        WorkspaceFileEntry::file("notes-1.md", "notes-1.md", Some(now - 32.0 * day)),
        WorkspaceFileEntry::file("notes-2.md", "notes-2.md", Some(now - 33.0 * day)),
        WorkspaceFileEntry::file("notes-3.md", "notes-3.md", Some(now - 34.0 * day)),
        WorkspaceFileEntry::file("notes-4.md", "notes-4.md", Some(now - 35.0 * day)),
    ];
    assert_eq!(classify_library_file("shot-1.png"), BotLibraryFileKind::Media);
    assert_eq!(classify_library_file("claims.csv"), BotLibraryFileKind::Spreadsheet);
    assert_eq!(classify_library_file("roadster.zip"), BotLibraryFileKind::Archive);
    let media = build_library_sections(&entries, BotLibraryFilter::Media, "", day_start(now));
    let media_shape: Vec<(&str, Vec<String>)> =
        media.iter().map(|s| (s.label, s.items.iter().map(|i| i.entry.name.clone()).collect())).collect();
    assert_eq!(media_shape, [("Today", vec!["shot-1.png".to_owned()])]);
    let file_sections = build_library_sections(&entries, BotLibraryFilter::Files, "", day_start(now));
    assert_eq!(file_sections.iter().map(|s| s.label).collect::<Vec<_>>(), ["Older"]);
    assert_eq!(file_sections[0].items.len(), 6);

    let host = TestFilesHost::new().list({
        let entries = entries.clone();
        move |_| {
            FilesReply::Ready(Ok(WorkspaceFileIndex {
                entries: entries.clone(),
                truncated: false,
                skipped_directories: 0,
                root_path: None,
            }))
        }
    });
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    files.set_active(true);
    let sections = files.sections(day_start(now));
    let older = sections.iter().find(|s| s.id.label() == "Older").expect("Older");
    let visible = library_visible_count(older.items.len(), files.expanded_buckets.contains(&older.id), false);
    assert_eq!(visible, 5);
    assert!(!older.items.iter().take(visible).any(|i| i.entry.name == "notes-4.md"), "sixth older file starts folded");
    files.toggle_bucket(older.id);
    let visible = library_visible_count(older.items.len(), files.expanded_buckets.contains(&older.id), false);
    assert!(older.items.iter().take(visible).any(|i| i.entry.name == "notes-4.md"));

    files.set_filter(BotLibraryFilter::Media);
    let media_sections = files.sections(day_start(now));
    assert!(media_sections.iter().any(|s| s.items.iter().any(|i| i.entry.name == "shot-1.png")));
    assert!(!media_sections.iter().any(|s| s.items.iter().any(|i| i.entry.name == "claims.csv")));

    files.set_filter(BotLibraryFilter::All);
    files.set_query("roadster");
    let searched = files.sections(day_start(now));
    assert!(searched.iter().any(|s| s.items.iter().any(|i| i.entry.name == "roadster.zip")));
    assert!(!searched.iter().any(|s| s.items.iter().any(|i| i.entry.name == "claims.csv")));

    // Search box Escape clears the query; a second closes search and returns focus.
    files.set_search_open(true);
    files.set_query("roadster");
    assert!(files.on_search_escape());
    assert_eq!(files.query(), "", "first Escape clears query");
    assert!(files.search_open);
    assert!(files.on_search_escape());
    assert!(!files.search_open);
    assert_eq!(files.focus_target.as_deref(), Some("library-search-button"));
}

/// ts: Library search ranks prefix and word-start matches ahead of scattered-letter matches within a bucket
#[test]
fn library_search_ranks_prefix_and_word_start_matches_ahead_of_scattered_letter_matches_within_a_bucket() {
    let day = 86_400_000.0;
    let now = 20_000.0 * day + 15.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::file("p_l_a_n_draft.md", "p_l_a_n_draft.md", Some(now - 1000.0)),
        WorkspaceFileEntry::file("myplan.md", "myplan.md", Some(now - 2000.0)),
        WorkspaceFileEntry::file("weekly-plan.md", "weekly-plan.md", Some(now - 3000.0)),
        WorkspaceFileEntry::file("plan.md", "plan.md", Some(now - 4000.0)),
    ];
    let sections = build_library_sections(&entries, BotLibraryFilter::All, "plan", day_start(now));
    let shape: Vec<(&str, Vec<String>)> =
        sections.iter().map(|s| (s.label, s.items.iter().map(|i| i.entry.name.clone()).collect())).collect();
    assert_eq!(
        shape,
        [(
            "Today",
            vec![
                "plan.md".to_owned(),
                "weekly-plan.md".to_owned(),
                "myplan.md".to_owned(),
                "p_l_a_n_draft.md".to_owned(),
            ]
        )]
    );
}

/// ts: Library previews real binary PNGs via readImage and opens binary videos, archives, and unknown binary files without text-read errors
#[test]
fn library_previews_real_binary_pngs_via_read_image_and_opens_binary_videos_archives_and_unknown_binary_files_without_text_read_errors()
 {
    let root = temp_root("media");
    let png_bytes = base64_decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
    );
    let mp4_bytes: Vec<u8> = vec![0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0x00, 0xff];
    let zip_bytes: Vec<u8> = vec![0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0xff, 0x00, 0x08, 0x00];
    let raw_binary_bytes: Vec<u8> = vec![0x00, 0xfe, 0xff, 0x01, 0x02, 0x00];
    std::fs::create_dir_all(root.join("media")).unwrap();
    std::fs::create_dir_all(root.join("archives")).unwrap();
    std::fs::write(root.join("media/shot-1.png"), &png_bytes).unwrap();
    std::fs::write(root.join("media/clip.mp4"), &mp4_bytes).unwrap();
    std::fs::write(root.join("archives/roadster.zip"), &zip_bytes).unwrap();
    std::fs::write(root.join("dump.dat"), &raw_binary_bytes).unwrap();

    let entries = vec![
        WorkspaceFileEntry::in_dir("media/shot-1.png", "shot-1.png", "media", 1, Some(1000.0)),
        WorkspaceFileEntry::in_dir("media/clip.mp4", "clip.mp4", "media", 1, Some(900.0)),
        WorkspaceFileEntry::in_dir("archives/roadster.zip", "roadster.zip", "archives", 1, Some(800.0)),
        WorkspaceFileEntry::file("dump.dat", "dump.dat", Some(700.0)),
    ];
    let root_for_list = root.clone();
    let root_for_read = root.clone();
    let root_for_image = root.clone();
    let root_for_reveal = root.clone();
    let revealed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let revealed_host = Rc::clone(&revealed);
    let host = TestFilesHost::new()
        .list(move |_| {
            FilesReply::Ready(Ok(WorkspaceFileIndex {
                entries: entries.clone(),
                truncated: false,
                skipped_directories: 0,
                root_path: Some(root_for_list.to_string_lossy().to_string()),
            }))
        })
        .read(move |_, path| {
            let bytes = std::fs::read(root_for_read.join(path)).unwrap_or_default();
            if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
                let name = path.rsplit('/').next().unwrap_or(path);
                return FilesReply::Ready(Err(format!("{name} is binary and cannot be edited as text.")));
            }
            FilesReply::Ready(Ok(WorkspaceFileDocument {
                path: path.to_owned(),
                content: String::from_utf8_lossy(&bytes).to_string(),
                size: Some(bytes.len() as f64),
                modified_at: Some(1.0),
                version: None,
            }))
        })
        .image(move |_, path| {
            let bytes = std::fs::read(root_for_image.join(path)).unwrap_or_default();
            FilesReply::Ready(Ok(WorkspaceImageDocument {
                path: path.to_owned(),
                mime_type: "image/png".to_owned(),
                size: bytes.len() as f64,
                data: bytes,
                modified_at: 1.0,
            }))
        })
        .reveal(move |_, path| {
            let resolved = std::fs::canonicalize(root_for_reveal.join(path)).map_err(|e| e.to_string())?;
            let text = resolved.to_string_lossy().to_string();
            revealed_host.borrow_mut().push(text.clone());
            Ok(text)
        });
    let host_handle = host.clone();
    let mut files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    files.set_active(true);
    files.set_filter(BotLibraryFilter::Media);
    files.open_file("media/shot-1.png");
    let preview = files.viewer.as_ref().and_then(|v| v.image_preview()).expect("PNG preview");
    assert_eq!(preview.url, "blob:bot-image-1");
    let created = files.urls.borrow().created.clone();
    assert_eq!(created[0].mime_type, "image/png");
    assert_eq!(created[0].size, png_bytes.len());
    assert_eq!(host_handle.count("bots:files:read"), 0, "PNG never calls text reader");
    assert_eq!(
        host_handle.args_for("bots:files:readImage"),
        vec![vec!["bot-1".to_owned(), "media/shot-1.png".to_owned()]]
    );
    files.reveal("media/shot-1.png");
    assert_eq!(revealed.borrow().len(), 1);
    assert_eq!(revealed.borrow()[0], std::fs::canonicalize(root.join("media/shot-1.png")).unwrap().to_string_lossy());

    // Returning to All files revokes the object URL.
    files.show_all_files();
    assert_eq!(files.urls.borrow().revoked, ["blob:bot-image-1"]);

    // Media filter: open a real binary MP4 — never invokes bots:files:read or readImage, offers reveal.
    files.set_filter(BotLibraryFilter::Media);
    files.open_file("media/clip.mp4");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Video preview isn’t available here.")
    );
    assert!(
        matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Unavailable { .. })),
        "no Try again"
    );
    assert_eq!(host_handle.count("bots:files:read"), 0, "MP4 never calls text reader");
    assert_eq!(host_handle.count("bots:files:readImage"), 1, "MP4 never calls image reader");
    files.reveal("media/clip.mp4");
    assert_eq!(revealed.borrow().len(), 2);
    assert_eq!(revealed.borrow()[1], std::fs::canonicalize(root.join("media/clip.mp4")).unwrap().to_string_lossy());

    // Files filter: open a real binary ZIP archive — never invokes bots:files:read, offers reveal.
    files.show_all_files();
    files.set_filter(BotLibraryFilter::Files);
    files.open_file("archives/roadster.zip");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Archive preview isn’t available here.")
    );
    assert_eq!(host_handle.count("bots:files:read"), 0, "ZIP never calls text reader");
    files.reveal("archives/roadster.zip");
    assert_eq!(revealed.borrow().len(), 3);
    assert_eq!(
        revealed.borrow()[2],
        std::fs::canonicalize(root.join("archives/roadster.zip")).unwrap().to_string_lossy()
    );

    // Unknown-extension binary file: real text reader rejects binary bytes, UI shows honest non-retryable fallback.
    files.show_all_files();
    files.set_filter(BotLibraryFilter::All);
    files.open_file("dump.dat");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Preview isn’t available for binary files.")
    );
    assert!(
        matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Unavailable { .. })),
        "no Try again"
    );
    files.reveal("dump.dat");
    assert_eq!(revealed.borrow().len(), 4);
    assert_eq!(revealed.borrow()[3], std::fs::canonicalize(root.join("dump.dat")).unwrap().to_string_lossy());
    let _ignored = std::fs::remove_dir_all(&root);
}
