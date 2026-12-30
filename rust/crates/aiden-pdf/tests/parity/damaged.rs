//! Files that are broken, by accident or on purpose: each gives an answer, in time.

use std::fmt::Write as _;
use std::time::Duration;

use aiden_pdf::{PdfText, PdfTextLimits, extract_pdf_text, pdf_encryption};
use aiden_testkit::pdf::{PdfWriter, pdf, permissions_only_pdf};
use aiden_testkit::{Clock as _, SystemClock};

use crate::{deflated, page, text};

/// Reads `file` and gives what came of it. Reading must end soon after its limit.
fn read(name: &str, file: &[u8]) -> PdfText {
    let limits = PdfTextLimits { time: Duration::from_millis(500), ..PdfTextLimits::default() };
    let clock = SystemClock::new();
    let text = extract_pdf_text(file, &limits);
    let took = clock.monotonic();
    assert!(took < Duration::from_secs(5), "{name} took {took:?}");
    text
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
        read(name, &file(body.as_bytes()));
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
