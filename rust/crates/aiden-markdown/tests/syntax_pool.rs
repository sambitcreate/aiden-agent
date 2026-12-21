//! Behavioral tests for `aiden_markdown::syntax_pool` (`PackedSpan` 12 B layout +
//! incremental `SyntaxSessionPool` reuse across streaming appends, mid-file edits, language
//! switches, LRU eviction, and viewport step budgets).

#![allow(clippy::expect_used, reason = "tests fail loudly")]

use aiden_markdown::highlight::{
    AidenSyntaxPool, PACKED_SPAN_CUSTOM_FLAG, PackedSpan, SyntaxToken, UpdateKind, highlight_grammar, spans_to_html,
    ui_step_budget, unpack_spans,
};
use rune_kit::syntax::{LineStatus, Paint};

#[test]
fn packed_span_is_12_bytes_and_roundtrips_builtin_and_custom_paints() {
    assert_eq!(std::mem::size_of::<PackedSpan>(), 12);
    for token in [
        SyntaxToken::Comment,
        SyntaxToken::Keyword,
        SyntaxToken::String,
        SyntaxToken::Number,
        SyntaxToken::Title,
        SyntaxToken::Variable,
        SyntaxToken::Deletion,
    ] {
        let span = PackedSpan::new(10..24, token).expect("valid span");
        assert!(!span.is_custom());
        assert_eq!(span.extra_index(), None);
        assert_eq!(span.range(), 10..24);
        assert_eq!(span.token(), Some(token));
        assert_eq!(span.paint(&[]), Some(Paint::Kind(token.kind())));
        assert_eq!(span.to_token_span(), Some((10..24, token)));
    }

    let extra = [Paint::Color(rune::Color::srgb(0x3366cc))];
    let custom = PackedSpan::custom(3..9, 0).expect("valid custom span");
    assert!(custom.is_custom());
    assert_eq!(custom.token(), None);
    assert_eq!(custom.extra_index(), Some(0));
    assert_eq!(custom.paint(&extra), Some(extra[0]));
    assert_eq!(PackedSpan::new(5..5, SyntaxToken::Keyword), None);
    assert_eq!(PackedSpan::custom(0..1, PACKED_SPAN_CUSTOM_FLAG), None);
}

#[test]
fn pool_reuses_incremental_session_across_streaming_appends_and_edits_without_stale_spans() {
    let mut pool = AidenSyntaxPool::<String>::new(4, 8 << 20);
    let key = "src/main.rs".to_owned();

    // Initial open + incremental append reuses the live SyntaxSession.
    let v1 = "fn main() {\n    let count = 1;\n";
    assert_eq!(pool.update(key.clone(), Some("rust"), v1), UpdateKind::Reset);
    let rev1 = pool.revision(&key).expect("revision 1");
    let s1 = pool.document_packed_spans(&key);
    assert!(s1.iter().any(|s| s.token() == Some(SyntaxToken::Keyword) && &v1[s.range()] == "fn"));

    // Exact repeat is a zero-lex cache hit.
    assert_eq!(pool.update(key.clone(), Some("rust"), v1), UpdateKind::Unchanged);
    assert_eq!(pool.revision(&key), Some(rev1));

    // Streaming append uses incremental byte edit rather than Reset.
    let v2 = "fn main() {\n    let count = 1;\n    let label = \"ready\";\n}\n";
    assert_eq!(pool.update(key.clone(), Some("rust"), v2), UpdateKind::IncrementalEdit);
    let rev2 = pool.revision(&key).expect("revision 2");
    assert!(rev2 > rev1);
    let s2 = pool.document_packed_spans(&key);
    assert_eq!(unpack_spans(&s2), highlight_grammar("rust", v2));

    // Mid-file edit introducing a block comment must immediately re-colour downstream lines
    // with zero stale spans from the earlier revision.
    let comment_open = "/* ";
    let edit_at = v2.find("let count").expect("let count");
    let _ = pool.apply_byte_edit(&key, edit_at..edit_at, comment_open).expect("apply edit");
    let commented = format!("{}/* {}", &v2[..edit_at], &v2[edit_at..]);
    let s3 = pool.document_packed_spans(&key);
    let count_pos = commented.find("count").expect("count");
    assert!(
        s3.iter().any(|s| s.token() == Some(SyntaxToken::Comment) && s.start() <= count_pos && s.end() > count_pos),
        "edited comment must re-highlight downstream code without stale tokens: {s3:?}"
    );
    assert!(
        !s3.iter().any(|s| s.token() == Some(SyntaxToken::String) && &commented[s.range()] == "\"ready\""),
        "stale string token must not survive inside an unclosed block comment: {s3:?}"
    );

    // Closing the block comment restores downstream string highlighting cleanly.
    let close_at = commented.find("let label").expect("let label");
    let _ = pool.apply_byte_edit(&key, close_at..close_at, "*/ ").expect("close comment");
    let restored = format!("{}*/ {}", &commented[..close_at], &commented[close_at..]);
    let s4 = pool.document_packed_spans(&key);
    assert!(
        s4.iter().any(|s| s.token() == Some(SyntaxToken::String) && &restored[s.range()] == "\"ready\""),
        "closing comment must restore string highlighting: {s4:?}"
    );
}

#[test]
fn switching_language_or_evicting_lru_leaves_no_stale_highlighting() {
    let mut pool = AidenSyntaxPool::<&'static str>::new(2, 8 << 20);
    let rs = "fn demo() -> usize { 42 }\n";
    let ini = "[server]\nport = 8080\n";
    let py = "def demo():\n    return 42\n";

    pool.open("doc", Some("rust"), rs);
    let rs_spans = pool.document_packed_spans(&"doc");
    assert!(rs_spans.iter().any(|s| s.token() == Some(SyntaxToken::Keyword) && &rs[s.range()] == "fn"));

    // Switching the same key from Rust to INI drops the Rust session and uses INI spans.
    assert_eq!(pool.update("doc", Some("toml"), ini), UpdateKind::Reset);
    assert!(!pool.contains_session(&"doc"), "ini must not retain stale rust SyntaxSession");
    let ini_spans = pool.document_packed_spans(&"doc");
    assert!(ini_spans.iter().any(|s| s.token() == Some(SyntaxToken::Title) && &ini[s.range()] == "[server]"));

    // Switching to plaintext produces zero spans.
    assert_eq!(pool.update("doc", Some("plaintext"), rs), UpdateKind::Reset);
    assert!(pool.document_packed_spans(&"doc").is_empty());

    // Multi-file LRU freezes settled non-MRU sessions and enforces max_sessions == 2.
    pool.open("a.rs", Some("rust"), rs);
    let _ = pool.document_packed_spans(&"a.rs");
    pool.open("b.py", Some("python"), py);
    assert!(pool.is_compact(&"a.rs"), "settled non-MRU session should compact on next open");
    let _ = pool.document_packed_spans(&"b.py");

    // Opening a third file evicts LRU `a.rs`.
    pool.open("c.ts", Some("ts"), "const x: number = 7;\n");
    assert_eq!(pool.session_count(), 2);
    assert!(!pool.contains_session(&"a.rs"));
    assert!(pool.contains_session(&"b.py"));
    assert!(pool.contains_session(&"c.ts"));
    let ts_html = spans_to_html("const x: number = 7;\n", &unpack_spans(&pool.document_packed_spans(&"c.ts")));
    assert!(ts_html.contains("hljs-keyword"));
    assert!(ts_html.contains("hljs-number"));
}

#[test]
fn viewport_step_budget_progressively_highlights_large_documents() {
    let mut big = String::new();
    for i in 0..400 {
        big.push_str(&format!("pub fn item_{i}(v: usize) -> usize {{ v + {i} }}\n"));
    }
    let mut pool = AidenSyntaxPool::<&'static str>::new(2, 8 << 20);
    pool.open("big.rs", Some("rust"), &big);
    let step = pool.step_viewport(&"big.rs", 0..32, ui_step_budget()).expect("step result");
    assert!(step.lines_processed > 0);
    let (status, line0) = pool.line_packed_spans(&"big.rs", 0).expect("line 0");
    assert_eq!(status, LineStatus::Ready);
    assert!(line0.iter().any(|s| s.token() == Some(SyntaxToken::Keyword)));
}
