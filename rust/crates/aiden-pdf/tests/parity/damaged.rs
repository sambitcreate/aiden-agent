//! Files that are broken, by accident or on purpose: each gives an answer, in time.

use std::fmt::Write as _;
use std::time::Duration;

use aiden_pdf::{PdfEncryption, PdfText, PdfTextLimits, extract_pdf_text, pdf_encryption};
use aiden_testkit::pdf::{PdfWriter, pdf, permissions_only_pdf};
use aiden_testkit::{Clock as _, SystemClock};

use crate::{deflated, page, text};

/// Reads `file` and gives what came of it. Reading must end soon after its limit.
fn read(name: &str, file: &[u8]) -> PdfText {
    let limits = PdfTextLimits { time: Duration::from_millis(500), ..PdfTextLimits::default() };
    let clock = SystemClock::new();
    let text = extract_pdf_text(file, &limits);
    let took = clock.monotonic();
    assert!(took < Duration::from_secs(3), "{name} took {took:?}");
    text
}

/// Whether `file` opens without a password. Attaching asks this on the window's thread.
fn check(name: &str, file: &[u8]) -> PdfEncryption {
    let clock = SystemClock::new();
    let encryption = pdf_encryption(file);
    let took = clock.monotonic();
    assert!(took < Duration::from_secs(2), "the password check of {name} took {took:?}");
    encryption
}

/// A small generator, so a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn rich_pdf() -> Vec<u8> {
    let content =
        "BT /F1 12 Tf 10 20 Td [(A) -200 <0001>] TJ (x\\101\\(y) ' ET BI /W 1 ID abc EI BT /F1 1 Tf <0002> Tj ET";
    let mut file = page(content.as_bytes(), "/Font << /F1 5 0 R >>", |pdf| {
        pdf.object("<< /Type /Font /ToUnicode 6 0 R >>");
        pdf.stream(
            "",
            b"1 beginbfchar <0001> <0041> endbfchar 1 beginbfrange <0002> <0004> [<0042> <0043>] endbfrange",
        );
        pdf.stream("/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode", &deflated(b"9 0 << /Type /Page >>"));
    });
    file.extend(permissions_only_pdf(&["Second"]));
    file
}

#[test]
fn changed_bytes_and_cut_files_never_panic() {
    let whole = rich_pdf();
    let mut random = Random(0x5eed_cafe);
    for cut in 0..whole.len() {
        let _text = extract_pdf_text(&whole[..cut], &PdfTextLimits::default());
        let _encryption = pdf_encryption(&whole[..cut]);
    }
    const TRICKY: &[u8] = b"()<>[]/%{}\\ \n\r0159Robjstream\xff\0";
    for _ in 0..20_000 {
        let mut file = whole.clone();
        for _ in 0..=random.below(6) {
            let at = 8 + random.below(file.len() - 8);
            match random.below(3) {
                0 => file[at] = TRICKY[random.below(TRICKY.len())],
                1 => drop(file.remove(at)),
                _ => file.insert(at, TRICKY[random.below(TRICKY.len())]),
            }
        }
        let _text = extract_pdf_text(&file, &PdfTextLimits::default());
        let _encryption = pdf_encryption(&file);
    }
}

/// A stream that lost its end, or its checksum, still shows what it has.
#[test]
fn a_damaged_stream_gives_what_came_before_the_damage() {
    let lines: String = (0..4000).fold(String::from("BT "), |mut all, line| {
        write!(all, "(Line {line} of {}) ' ", line * 7919 % 1000).unwrap();
        all
    });
    let packed = deflated(lines.as_bytes());
    for (cut, last) in [(1, "Line 3999"), (4, "Line 3999"), (packed.len() / 2, "Line 1000")] {
        let mut pdf = PdfWriter::default();
        pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
        pdf.object("<< /Type /Pages /Kids [3 0 R] >>");
        pdf.object("<< /Type /Page /Contents 4 0 R >>");
        pdf.stream("/Filter /FlateDecode", &packed[..packed.len() - cut]);
        let (words, _) = text(&pdf.finish());
        assert!(words.contains("Line 0 of 0\n") && words.contains(last), "without {cut} bytes");
    }
}

#[test]
fn a_page_tree_that_leads_in_circles_ends() {
    let mut pdf = PdfWriter::default();
    pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
    pdf.object("<< /Type /Pages /Kids [2 0 R 3 0 R 4 0 R 3 0 R 1 0 R 99 0 R] >>");
    pdf.object("<< /Type /Pages /Kids [2 0 R 3 0 R] /Resources 3 0 R >>");
    pdf.object("<< /Type /Page /Contents 5 0 R /Resources 6 0 R >>");
    pdf.stream("", b"BT /F1 1 Tf (Once) Tj ET");
    pdf.object("6 0 R");
    assert_eq!(text(&pdf.finish()).0, "--- Page 1 ---\nOnce");
}

/// Shapes that make a careless reader take forever, run out of stack or fill the memory.
#[test]
fn shapes_made_to_exhaust_the_reader_end_in_time() {
    const MB: usize = 1024 * 1024;
    let file = |body: &[u8]| [b"%PDF-1.7\n", body].concat();
    let nested = |open: &str| open.repeat(4 * MB / open.len());
    for (name, body) in [
        ("dictionaries without an end", nested("<<")),
        ("objects without an end", nested("1 0 obj << ")),
        ("streams without an end", nested("1 0 obj << >> stream\n")),
        ("strings without an end", nested("1 0 obj (")),
        ("arrays in arrays", format!("1 0 obj {}", nested("["))),
        ("headers without an object", nested("obj ")),
        ("encryption without a dictionary", nested("/Encrypt 1 0 R ")),
        ("file ids", format!("{} /Encrypt << /R 3 /U () >>", nested("/ID ["))),
        ("only digits", nested("1")),
    ] {
        let file = file(body.as_bytes());
        check(name, &file);
        read(name, &file);
    }

    for (name, content) in [
        ("arrays in a page", nested("[ / ")),
        ("strings in a page", nested("BT (")),
        ("half hex strings", nested("BT <41 ")),
        ("pictures without an end", nested("BI ID ")),
        ("operands without an operator", nested("0 ")),
        ("fonts chosen again and again", nested("/F1 1 Tf ")),
    ] {
        read(name, &page(content.as_bytes(), "/Font << /F1 9 0 R >>", |_| {}));
    }

    // One code that stands for a very long text, shown very often.
    let long = format!("1 beginbfchar <41> <{}> endbfchar", "0042".repeat(MB / 2));
    let many = format!("BT /F1 1 Tf ({}) Tj ET", "A".repeat(MB));
    let resources = "/Font << /F1 5 0 R >>";
    let with_font = |map: &str, content: &str| {
        page(content.as_bytes(), resources, |pdf| {
            pdf.object("<< /ToUnicode 6 0 R >>");
            pdf.stream("/Filter /FlateDecode", &deflated(map.as_bytes()));
        })
    };
    assert!(matches!(read("a long character", &with_font(&long, &many)), PdfText::Text { truncated: true, .. }));
    // Every range names every code.
    let ranges = format!("1 beginbfrange {} endbfrange", "<0000> <FFFF> <0041>".repeat(100_000));
    read("many ranges", &with_font(&ranges, "BT /F1 1 Tf (A) Tj ET"));

    // One stream, used by every page as often as it can be named.
    let mut again = PdfWriter::default();
    again.object("<< /Type /Catalog /Pages 2 0 R >>");
    again.object(format!("<< /Type /Pages /Kids [{}] >>", "3 0 R 4 0 R ".repeat(MB / 12)));
    for _ in 0..2 {
        again.object(format!("<< /Type /Page /Contents [{}] >>", "5 0 R ".repeat(MB / 6)));
    }
    again.stream("/Filter /FlateDecode", &deflated(&vec![b' '; 8 * MB]));
    read("one stream again and again", &again.finish());

    // Packed objects that all begin at the same place, each as long as the rest of the stream.
    let packed = format!("{}<< /Type /Pages /Kids [{}] >>", "7 0 ".repeat(99_999), "1 0 R ".repeat(MB / 6));
    let mut same = PdfWriter::default();
    same.stream(&format!("/Type /ObjStm /First {} /Filter /FlateDecode", 99_999 * 4), &deflated(packed.as_bytes()));
    read("packed objects in one place", &same.finish());
}

/// The largest files that can be attached, made to keep the password check busy.
#[test]
fn the_password_check_goes_through_a_file_only_a_few_times() {
    const SIZE: usize = 8 * 1024 * 1024;
    let old = "/Encrypt << /Filter /Standard /V 2 /R 3 /Length 128 /P -4 /U () /O () >>\n";
    for (name, start, again) in [
        ("ids before a comment", old, "/ID%"),
        ("ids before a string without an end", old, "/ID("),
        ("ids with a string without an end", old, "/ID[("),
        ("ids with a comment", old, "/ID[%"),
        ("ids of names", old, "/ID ["),
        ("missing objects", "", "/Encrypt 1 0 R 2 0 obj "),
        ("objects behind a comment", "", "/Encrypt 1 0 R 1 0 obj %"),
        ("blanks", "/Encrypt 1 0 R /ID", " "),
    ] {
        let file = format!("%PDF-1.7\n{start}{}", again.repeat((SIZE - 100) / again.len()));
        assert_eq!(check(name, file.as_bytes()), PdfEncryption { encrypted: true, needs_password: true }, "{name}");
        assert_eq!(read(name, file.as_bytes()), PdfText::Locked, "{name}");
    }
}

/// Of several `/Encrypt` entries the last one with a dictionary counts, wherever the objects are.
#[test]
fn the_last_encryption_entry_with_a_dictionary_counts() {
    let open = permissions_only_pdf(&["Words"]);
    let locked = "<< /Filter /Standard /V 2 /R 3 /P -4 /U () /O () >>";
    let needs_password = |more: &str| pdf_encryption(&[&open[..], b"\n", more.as_bytes()].concat()).needs_password;
    assert!(!needs_password("/Encrypt 98 0 R"), "an entry without its object is passed over");
    assert!(needs_password(&format!("/Encrypt {locked}")));
    assert!(needs_password(&format!("98 0 obj {locked} endobj /Encrypt 98 0 R /Encrypt 99 0 R")));
    assert!(needs_password(&format!("/Encrypt {locked} /Encrypt 99 0 R")));
    assert!(needs_password(&format!("/Encrypt 98 0 R /Encrypt {locked} /Encrypt 99 0 R 98 0 obj << >>")));
}

/// What a page needs again and again is large, but named by a few bytes.
#[test]
fn large_values_behind_short_references_count_against_the_time() {
    const MB: usize = 1024 * 1024;
    let blanks = " ".repeat(7 * MB);
    let referred = |page_entries: &str, content: &str, more: &[String]| {
        let mut pdf = PdfWriter::default();
        pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
        pdf.object("<< /Type /Pages /Kids [3 0 R] >>");
        pdf.object(format!("<< /Type /Page {page_entries} >>"));
        pdf.stream("/Filter /FlateDecode", &deflated(content.as_bytes()));
        for object in more {
            pdf.object(object);
        }
        pdf.finish()
    };
    // Another name each time, so remembering the names does not help.
    let fonts = (0..100_000).fold(String::new(), |mut all, name| {
        write!(all, "/F{name} 1 Tf ").unwrap();
        all
    });
    let resources = [format!("<< /A [{blanks}] /Font << /F1 9 0 R >> >>")];
    let late = PdfText::Failed("PDF text extraction timed out.".to_owned());
    let file = referred("/Contents 4 0 R /Resources 5 0 R", &fonts, &resources);
    assert_eq!(read("many fonts in large resources", &file), late);
    // The same one costs nothing after the first time.
    let again = format!("BT {} (Words) Tj ET", "/F1 1 Tf ".repeat(100_000));
    let file = referred("/Contents 4 0 R /Resources 5 0 R", &again, &resources);
    let limits = PdfTextLimits { time: Duration::from_secs(60), ..PdfTextLimits::default() };
    assert!(matches!(extract_pdf_text(&file, &limits), PdfText::Text { text, .. } if text.ends_with("Words")));

    let mut streams = PdfWriter::default();
    streams.object("<< /Type /Catalog /Pages 2 0 R >>");
    streams.object("<< /Type /Pages /Kids [3 0 R] >>");
    streams.object(format!("<< /Type /Page /Contents [{}] >>", "4 0 R ".repeat(100_000)));
    streams.stream(&format!("/A [{blanks}]"), b"");
    assert_eq!(read("an empty stream with a large dictionary", &streams.finish()), late);

    let mut pages = PdfWriter::default();
    pages.object("<< /Type /Catalog /Pages 2 0 R >>");
    let kids = (4..204).fold(String::new(), |mut all, id| {
        write!(all, "{id} 0 R ").unwrap();
        all
    });
    pages.object(format!("<< /Type /Pages /Kids [{kids}] >>"));
    pages.object(format!("[{}]", "999 0 R ".repeat(7 * MB / 8)));
    for _ in 0..200 {
        pages.object("<< /Type /Page /Contents 3 0 R >>");
    }
    assert_eq!(read("pages that share a long list of streams", &pages.finish()), late);
}

/// Packed objects that begin with the same blanks, each up to the end of the stream.
#[test]
fn packed_objects_behind_the_same_blanks_end_in_time() {
    let packed = format!("{}{}<<>>", "7 0 ".repeat(99_999), " ".repeat(3 * 1024 * 1024));
    let mut same = PdfWriter::default();
    same.stream(&format!("/Type /ObjStm /First {} /Filter /FlateDecode", 99_999 * 4), &deflated(packed.as_bytes()));
    assert_eq!(
        read("packed objects behind blanks", &same.finish()),
        PdfText::Failed("PDF text extraction timed out.".to_owned())
    );
}

/// A range names 65,536 codes in a few bytes, and each stands for the whole text behind it.
#[test]
fn a_range_of_long_texts_does_not_fill_the_memory() {
    let shown = |length: usize, code: &str| {
        let map = format!("1 beginbfrange <0000> <FFFF> <{}> endbfrange", "0041".repeat(length));
        let content = format!("BT /F1 1 Tf <{code}> Tj ET");
        let file = page(content.as_bytes(), "/Font << /F1 5 0 R >>", |pdf| {
            pdf.object("<< /ToUnicode 6 0 R >>");
            pdf.stream("/Filter /FlateDecode", &deflated(map.as_bytes()));
        });
        match extract_pdf_text(&file, &PdfTextLimits::default()) {
            PdfText::Text { text, .. } => text.trim_start_matches("--- Page 1 ---\n").to_owned(),
            other => panic!("{other:?}"),
        }
    };
    // A million characters are kept for a file: a thousand codes of a thousand each.
    assert_eq!(shown(1_000, "0000"), "A".repeat(1_000));
    assert_eq!(shown(1_000, "4E2D"), "\u{4e2d}", "a code behind them stands for itself");
    assert_eq!(shown(1_000_000, "4E2D"), "\u{4e2d}");
}

#[test]
fn a_file_with_twenty_thousand_objects_stops_there() {
    let mut writer = PdfWriter::default();
    for _ in 0..20_000 {
        writer.object("null");
    }
    let mut file = writer.finish();
    file.extend(&pdf(&["Behind them"])[9..]);
    assert_eq!(extract_pdf_text(&file, &PdfTextLimits::default()), PdfText::NoText { page_count: 0 });
}
