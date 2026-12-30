//! What PDFs of everyday programs do that a minimal one does not.

use std::fmt::Write as _;

use aiden_testkit::pdf::PdfWriter;
use pretty_assertions::assert_eq;

use crate::{deflated, page, text};

/// The words of a page that runs `content`.
fn words(content: &str) -> String {
    text(&page(content.as_bytes(), "", |_| {})).0.replace("--- Page 1 ---\n", "")
}

/// The words `content` shows with the font F1, whose codes `map` explains.
fn mapped(map: &str, content: &str) -> String {
    let pdf = page(content.as_bytes(), "/Font << /F1 5 0 R >>", |pdf| {
        pdf.object("<< /Type /Font /Subtype /Type0 /ToUnicode 6 0 R >>");
        pdf.stream("/Filter [/FlateDecode]", &deflated(map.as_bytes()));
    });
    text(&pdf).0.replace("--- Page 1 ---\n", "")
}

#[test]
fn operators_place_words_and_lines() {
    assert_eq!(
        words("BT (One) Tj 0 -14 Td (Two) Tj 30 0 Td (three) Tj T* (Four) Tj (Five) ' ET"),
        "One\nTwo three\nFour\nFive"
    );
    assert_eq!(words("BT [(Wor) 20 (king) -250 (day)] TJ ET BT 1 0 0 1 0 0 Tm (Next) Tj ET"), "Working day\nNext");
    assert_eq!(
        words(
            r"BT (a\(b\) (c) \101\12\\ d\
e) Tj ET (outside) Tj"
        ),
        "a(b) (c) A\n\\ de"
    );
    assert_eq!(words("BT <48 65 6C6c 6F> Tj % a remark (no)\n/Span << /ActualText (x) >> BDC (!) Tj EMC ET"), "Hello!");
    assert_eq!(words("BT (One  ) Tj T* T* T* T* (Two) Tj ET"), "One\n\nTwo");
}

/// The bytes of a picture inside the page can hold an open parenthesis, which would hide the rest.
#[test]
fn a_picture_inside_the_page_hides_nothing() {
    assert_eq!(words("BT (Above) Tj ET BI /W 2 /H 2 ID \u{1}(( <<EIx EI Q BT (below) Tj ET"), "Above\nbelow");
}

#[test]
fn a_font_says_what_its_codes_mean() {
    let content = "BT /F1 12 Tf <000100020003> Tj ET";
    assert_eq!(
        mapped(
            "2 beginbfchar <0001> <0048> <0002> <00660069> endbfchar 1 beginbfchar <0003><D83DDE00> endbfchar",
            content
        ),
        "Hfi\u{1f600}"
    );
    // Codes under 256 that still take two bytes, as a range and as a list.
    assert_eq!(mapped("1 beginbfrange <0001> <0003> <0061> endbfrange", content), "abc");
    assert_eq!(mapped("1 beginbfrange <0001> <0003> [<0078> <0079> <007A>] endbfrange", content), "xyz");
    // Characters outside the first plane, in a range.
    assert_eq!(mapped("1 beginbfrange <0001> <0003> <D83DDE00> endbfrange", content), "\u{1f600}\u{1f601}\u{1f602}");
    assert_eq!(mapped("1 beginbfchar <41> <005A> endbfchar", "BT /F1 1 Tf (ABA) Tj ET"), "ZBZ");
}

/// PDFs since version 1.5 keep pages and fonts in packed object streams.
#[test]
fn pages_in_object_streams_are_found() {
    let objects = [
        (1, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, "<< /Type /Pages /Kids 7 0 R /Count 2 /Resources << /Font << /F1 6 0 R >> >> >>"),
        (3, "<< /Type /Page /Parent 2 0 R /Contents [10 0 R 11 0 R] >>"),
        (4, "<< /Type /Page /Parent 2 0 R /Contents 8 0 R >>"),
        (6, "<< /Type /Font /ToUnicode 12 0 R >>"),
        (7, "[3 0 R 4 0 R]"),
        (8, "[11 0 R]"),
    ];
    let mut head = String::new();
    let mut body = String::new();
    for (number, object) in objects {
        write!(head, "{number} {} ", body.len()).unwrap();
        writeln!(body, "{object}").unwrap();
    }
    let mut pdf = PdfWriter::default();
    for _ in 0..8 {
        pdf.object("null");
    }
    let entries = format!("/Type /ObjStm /N {} /First {} /Filter /FlateDecode", objects.len(), head.len());
    pdf.stream(&entries, &deflated(format!("{head}{body}").as_bytes()));
    // The font is chosen in the first stream of the page and used in the second.
    pdf.stream("/Filter /FlateDecode", &deflated(b"BT /F1 9 Tf (a) Tj"));
    pdf.stream("/Filter /FlateDecode", &deflated(b"BT /F1 9 Tf (b) Tj ET"));
    pdf.stream("", b"1 beginbfrange <61> <62> <0041> endbfrange");
    assert_eq!(text(&pdf.finish()).0, "--- Page 1 ---\nA\nB\n\n--- Page 2 ---\nB");
}

/// A file that was edited has the older version of an object in front of the newer one.
#[test]
fn the_newest_version_of_an_object_counts() {
    let mut pdf = page(b"BT (Draft) Tj ET", "", |_| {});
    pdf.extend(b"\n4 0 obj << /Length 22 >> stream\r\nBT (Final) Tj ET\r\nendstream endobj\n");
    assert_eq!(text(&pdf).0, "--- Page 1 ---\nFinal");
}
