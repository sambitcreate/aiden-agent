//! port-of: main/services/pdf-extract.test.ts
//!
//! `read_file` on PDFs, for the agent and its helpers; a Bot's is in `aiden-bots`.

use std::fs;
use std::sync::Arc;

use aiden_core::SystemClock;
use aiden_json::json;
use aiden_testkit::pdf::{locked_pdf, pdf};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use aiden_tools::foreground::ReadScope;
use aiden_tools::seam::{ToolCall, ToolSpec};
use aiden_tools::subagent_coding::{SubagentCodingObserver, SubagentToolName, build_subagent_coding_tools};
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;

struct Folder {
    dir: TempDir,
    /// The agent's `read_file`, then a helper's.
    readers: [ToolSpec; 2],
}

impl Folder {
    fn new() -> Self {
        let dir = TempDir::new().expect("a folder");
        let root = dir.path().canonicalize().expect("its real path");
        let agent = build_coding_tools(&root, CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new())));
        let helper = build_subagent_coding_tools(
            &root,
            &[SubagentToolName::ReadFile],
            SubagentCodingObserver::default(),
            ReadScope::default(),
        )
        .expect("a helper's tools");
        let readers =
            [agent, helper].map(|tools| tools.into_iter().find(|tool| tool.name == "read_file").expect("read_file"));
        Self { dir, readers }
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.dir.path().join(name), bytes).expect("write a file");
    }

    /// What both read; an error's words after "error: ".
    fn read(&self, args: aiden_json::Value) -> [String; 2] {
        self.readers.each_ref().map(|tool| match tool.call(&ToolCall::new("call", args.clone()), None) {
            Ok(result) => result.first_text().unwrap_or_default().to_owned(),
            Err(error) => format!("error: {error}"),
        })
    }
}

fn both(text: &str) -> [String; 2] {
    [text.to_owned(), text.to_owned()]
}

/// ts: workspace read_file extracts bounded page-delimited text from PDFs for parent and subagent tools
#[test]
fn workspace_read_file_extracts_bounded_page_delimited_text_from_pdfs_for_parent_and_subagent_tools() {
    let folder = Folder::new();
    folder.write("spec.pdf", pdf(&["Workspace PDF page one.", "Workspace PDF page two."]));
    for text in folder.read(json!({ "path": "spec.pdf" })) {
        for part in ["--- Page 1 ---", "Workspace PDF page one.", "--- Page 2 ---", "Workspace PDF page two."] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
}

#[test]
fn a_pdf_is_known_by_its_first_bytes_and_read_whole_whatever_lines_are_asked_for() {
    let folder = Folder::new();
    let report = pdf(&["First words", "Last words"]);
    folder.write("report.PDF", &report);
    folder.write("renamed.txt", &report);
    let whole = |name: &str| {
        format!(
            "Attached PDF (extracted text): {name}\n```\n--- Page 1 ---\nFirst words\n\n--- Page 2 ---\nLast words\n```"
        )
    };
    assert_eq!(folder.read(json!({ "path": "report.PDF" })), both(&whole("report.PDF")));
    assert_eq!(folder.read(json!({ "path": "renamed.txt" })), both(&whole("renamed.txt")));
    assert_eq!(folder.read(json!({ "path": "report.PDF", "offset": 2, "limit": 1 })), both(&whole("report.PDF")));

    // Longer than a text file is read at once, so the first read stops in the middle.
    let mut long = report;
    long.resize(3 * MIB, b' ');
    folder.write("long.txt", &long);
    assert_eq!(folder.read(json!({ "path": "long.txt" })), both(&whole("long.txt")));
}

#[test]
fn a_pdf_over_8_mb_is_refused_by_name_and_by_its_first_bytes() {
    let folder = Folder::new();
    let mut huge = pdf(&["Long"]);
    huge.resize(8 * MIB, b' ');
    folder.write("limit.pdf", &huge);
    assert!(folder.read(json!({ "path": "limit.pdf" })).iter().all(|text| text.contains("Long")), "8 MB still reads");
    huge.push(b' ');
    folder.write("huge.pdf", &huge);
    folder.write("huge.bin", &huge);
    for (args, name) in [
        (json!({ "path": "huge.pdf" }), "huge.pdf"),
        (json!({ "path": "huge.bin" }), "huge.bin"),
        // Asking for lines reads up to 16 MB of an ordinary file.
        (json!({ "path": "huge.bin", "offset": 1 }), "huge.bin"),
    ] {
        assert_eq!(folder.read(args), both(&format!("error: {name} is too large to read as a PDF (max 8 MB).")));
    }
}

#[test]
fn a_pdf_without_readable_text_says_why() {
    let folder = Folder::new();
    folder.write("scan.pdf", pdf(&[""]));
    folder.write("locked.pdf", locked_pdf(&["Pay"]));
    folder.write("fake.pdf", "just words");
    for (name, says) in [
        ("scan.pdf", "contains no selectable text"),
        ("locked.pdf", "is password-protected and cannot be read"),
        ("fake.pdf", "Aiden could not extract text from"),
    ] {
        for text in folder.read(json!({ "path": name })) {
            assert!(text.starts_with("[PDF attachment notice: ") && text.contains(says), "{name}: {text}");
        }
    }
}

/// Rust-only: main answers with the notice about a PDF it could not read.
#[test]
fn source_code_that_mentions_the_first_bytes_of_a_pdf_is_read_as_text() {
    let folder = Folder::new();
    let code = "const MAGIC = \"%PDF-\";\nexport { MAGIC };\n";
    folder.write("magic.ts", code);
    assert_eq!(folder.read(json!({ "path": "magic.ts" })), both(code));
    assert_eq!(folder.read(json!({ "path": "magic.ts", "offset": 2 })), both("2\texport { MAGIC };"));
    let long = format!("{code}{}", "more words\n".repeat(30_000));
    folder.write("long.ts", &long);
    for text in folder.read(json!({ "path": "long.ts" })) {
        assert!(text.starts_with(code) && text.contains("[truncated after line "), "{}", text.len());
    }
    folder.write("huge.log", format!("{code}{}", "more words\n".repeat(800_000)));
    for text in folder.read(json!({ "path": "huge.log" })) {
        assert!(text.starts_with(code) && text.contains("[truncated after line "), "{}", &text[..text.len().min(200)]);
    }
}

/// Rust-only: main shows a helper the text of a PDF without looking for keys in it.
#[test]
fn a_helper_does_not_read_a_private_key_out_of_a_pdf() {
    let folder = Folder::new();
    folder.write("key.pdf", pdf(&["-----BEGIN RSA PRIVATE KEY-----"]));
    let [agent, helper] = folder.read(json!({ "path": "key.pdf" }));
    assert!(agent.contains("BEGIN RSA PRIVATE KEY"), "the agent reads it, as it reads the same words in a text file");
    assert!(helper.starts_with("error: "), "{helper}");
    assert!(!helper.contains("BEGIN"), "{helper}");
}
