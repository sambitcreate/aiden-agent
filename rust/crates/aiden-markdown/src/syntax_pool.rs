//! Incremental, pooled syntax highlighting over `rune_kit::syntax::SyntaxSessionPool` with
//! compact 12-byte [`PackedSpan`] storage (`-70%` vs 40-byte `(Range<usize>, Paint)`).
//!
//! Shared by both chat Markdown code fences (`aiden_markdown::chat::aiden_highlighter`) and
//! Environment → Review diffs (`git_review_diff`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use rune_kit::syntax::{
    EditError, EditReport, Highlight, LineChange, LineStatus, Paint, StepBudget, StepResult, Syntax, SyntaxSessionPool,
};

use crate::highlight::{
    SyntaxToken, TokenSpan, highlight_ini_into, lexer_for_grammar, map_syntax_token, push_packed,
    resolve_highlight_language, trimmed_range,
};

/// Default LRU session cap for [`AidenSyntaxPool`].
pub const DEFAULT_SYNTAX_POOL_SESSIONS: usize = 16;
/// Default aggregate heap budget across pooled [`rune_kit::syntax::SyntaxSession`]s (12 MiB).
pub const DEFAULT_SYNTAX_POOL_BYTES: usize = 12 << 20;
/// Synchronous UI viewport catch-up line slice (`UI_STEP_BUDGET`).
pub const UI_STEP_BUDGET_LINES: usize = 256;
/// Synchronous UI viewport catch-up byte slice (`UI_STEP_BUDGET`).
pub const UI_STEP_BUDGET_BYTES: usize = 16 * 1024;
/// High bit on [`PackedSpan::paint`] selecting an index into an external `&[Paint]` palette.
pub const PACKED_SPAN_CUSTOM_FLAG: u32 = 1 << 31;

/// Synchronous viewport catch-up budget (`256` lines / `16 KiB`) for incremental stepping.
pub const fn ui_step_budget() -> StepBudget {
    StepBudget::new(UI_STEP_BUDGET_LINES, UI_STEP_BUDGET_BYTES)
}

/// Compact 12-byte highlighted byte span (`start`, `len`, `paint` tag).
///
/// Locked to 12 bytes at compile time (`-70%` vs a 40-byte `(Range<usize>, Paint)`). The high bit
/// of `paint` selects a custom color index in an external `&[Paint]` table; otherwise the low bits
/// store a [`SyntaxToken`] discriminant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PackedSpan {
    start: u32,
    len: u32,
    paint: u32,
}

const _: () = assert!(std::mem::size_of::<PackedSpan>() == 12);

impl PackedSpan {
    /// Encodes a standard [`SyntaxToken`] byte range, returning `None` if empty or out of `u32` bounds.
    pub fn new(range: Range<usize>, token: SyntaxToken) -> Option<Self> {
        let len = range.end.checked_sub(range.start)?;
        if len == 0 {
            return None;
        }
        Some(Self {
            start: u32::try_from(range.start).ok()?,
            len: u32::try_from(len).ok()?,
            paint: encode_token(token),
        })
    }

    /// Encodes a custom paint index into an external `&[Paint]` table (`index < (1 << 31)`).
    pub fn custom(range: Range<usize>, extra_index: u32) -> Option<Self> {
        if extra_index >= PACKED_SPAN_CUSTOM_FLAG {
            return None;
        }
        let len = range.end.checked_sub(range.start)?;
        if len == 0 {
            return None;
        }
        Some(Self {
            start: u32::try_from(range.start).ok()?,
            len: u32::try_from(len).ok()?,
            paint: PACKED_SPAN_CUSTOM_FLAG | extra_index,
        })
    }

    /// Start byte offset.
    #[inline]
    pub const fn start(self) -> usize {
        self.start as usize
    }

    /// Byte length of the span.
    #[inline]
    pub const fn len(self) -> usize {
        self.len as usize
    }

    /// Whether the span covers zero bytes.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Exclusive end byte offset.
    #[inline]
    pub const fn end(self) -> usize {
        (self.start as usize).saturating_add(self.len as usize)
    }

    /// Byte range `start..end`.
    #[inline]
    pub const fn range(self) -> Range<usize> {
        self.start()..self.end()
    }

    /// Whether this span points into an external `&[Paint]` table.
    #[inline]
    pub const fn is_custom(self) -> bool {
        (self.paint & PACKED_SPAN_CUSTOM_FLAG) != 0
    }

    /// External `&[Paint]` index when [`Self::is_custom`] is true.
    #[inline]
    pub const fn extra_index(self) -> Option<usize> {
        if self.is_custom() { Some((self.paint & !PACKED_SPAN_CUSTOM_FLAG) as usize) } else { None }
    }

    /// Decoded [`SyntaxToken`], or `None` for custom-paint spans.
    #[inline]
    pub const fn token(self) -> Option<SyntaxToken> {
        if self.is_custom() { None } else { decode_token(self.paint) }
    }

    /// Resolves this span to a `rune_kit::syntax::Paint`, consulting `extra` for custom indices.
    pub fn paint(self, extra: &[Paint]) -> Option<Paint> {
        if let Some(idx) = self.extra_index() {
            extra.get(idx).copied()
        } else {
            self.token().map(|t| Paint::Kind(t.kind()))
        }
    }

    /// Expands to a [`TokenSpan`] when backed by a standard [`SyntaxToken`].
    #[inline]
    pub const fn to_token_span(self) -> Option<TokenSpan> {
        match self.token() {
            Some(tok) => Some((self.range(), tok)),
            None => None,
        }
    }

    /// Extends this span's end offset in place (used when merging touching identical spans).
    #[inline]
    pub(crate) fn extend_end(&mut self, new_end: usize) -> bool {
        let Some(new_len) = new_end.checked_sub(self.start as usize) else { return false };
        let Ok(len) = u32::try_from(new_len) else { return false };
        self.len = len;
        true
    }
}

const fn encode_token(token: SyntaxToken) -> u32 {
    match token {
        SyntaxToken::Comment => 0,
        SyntaxToken::Keyword => 1,
        SyntaxToken::String => 2,
        SyntaxToken::Number => 3,
        SyntaxToken::Title => 4,
        SyntaxToken::Variable => 5,
        SyntaxToken::Deletion => 6,
    }
}

const fn decode_token(bits: u32) -> Option<SyntaxToken> {
    Some(match bits {
        0 => SyntaxToken::Comment,
        1 => SyntaxToken::Keyword,
        2 => SyntaxToken::String,
        3 => SyntaxToken::Number,
        4 => SyntaxToken::Title,
        5 => SyntaxToken::Variable,
        6 => SyntaxToken::Deletion,
        _ => return None,
    })
}

/// Packs [`TokenSpan`]s into 12-byte [`PackedSpan`]s.
pub fn pack_spans(spans: &[TokenSpan]) -> Vec<PackedSpan> {
    spans.iter().filter_map(|(r, t)| PackedSpan::new(r.clone(), *t)).collect()
}

/// Expands [`PackedSpan`]s back into [`TokenSpan`]s.
pub fn unpack_spans(spans: &[PackedSpan]) -> Vec<TokenSpan> {
    spans.iter().filter_map(|s| s.to_token_span()).collect()
}

/// Outcome of [`AidenSyntaxPool::update`], indicating whether existing session state was reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    /// Identical language and source: reused cached spans with zero lexing.
    Unchanged,
    /// Same language with changed text: applied a minimal incremental byte edit to the live session.
    IncrementalEdit,
    /// New key, changed language, or non-lexer fallback (`ini`/plain): initialized fresh state.
    Reset,
}

#[derive(Debug)]
struct DocMeta {
    grammar: Option<&'static str>,
    source: String,
    revision: u64,
    line_cache: BTreeMap<usize, (u64, LineStatus, Vec<PackedSpan>)>,
    doc_cache: Option<(u64, Vec<PackedSpan>)>,
}

impl DocMeta {
    fn new(grammar: Option<&'static str>, source: String, revision: u64) -> Self {
        Self { grammar, source, revision, line_cache: BTreeMap::new(), doc_cache: None }
    }

    fn invalidate(&mut self, revision: u64) {
        self.revision = revision;
        self.line_cache.clear();
        self.doc_cache = None;
    }
}

/// Bounded LRU incremental syntax pool combining [`SyntaxSessionPool`] with 12-byte [`PackedSpan`]
/// caches and Aiden's hljs token mapping (`ini`, `xml`, `diff`, and all 39 supported grammars).
#[derive(Debug)]
pub struct AidenSyntaxPool<K> {
    pool: SyntaxSessionPool<K>,
    meta: Vec<(K, DocMeta)>,
    max_sessions: usize,
    raw_scratch: Vec<Highlight>,
}

impl<K: Eq + Clone> Default for AidenSyntaxPool<K> {
    fn default() -> Self {
        Self::new(DEFAULT_SYNTAX_POOL_SESSIONS, DEFAULT_SYNTAX_POOL_BYTES)
    }
}

impl<K: Eq + Clone> AidenSyntaxPool<K> {
    /// Creates a bounded pool keeping at most `max_sessions` sessions and `max_bytes` of lexer heap.
    pub fn new(max_sessions: usize, max_bytes: usize) -> Self {
        let cap = max_sessions.max(1);
        Self {
            pool: SyntaxSessionPool::new(cap, max_bytes),
            meta: Vec::new(),
            max_sessions: cap,
            raw_scratch: Vec::new(),
        }
    }

    /// Number of tracked documents (including `ini`/plain entries).
    pub fn len(&self) -> usize {
        self.meta.len()
    }

    /// Whether no documents are currently tracked.
    pub fn is_empty(&self) -> bool {
        self.meta.is_empty()
    }

    /// Number of active lexer sessions inside the underlying [`SyntaxSessionPool`].
    pub fn session_count(&self) -> usize {
        self.pool.len()
    }

    /// Aggregate heap bytes across all pooled [`rune_kit::syntax::SyntaxSession`]s.
    pub fn total_bytes(&self) -> usize {
        self.pool.total_bytes()
    }

    /// Whether `key` has a live or compact lexer session in the underlying [`SyntaxSessionPool`].
    pub fn contains_session(&self, key: &K) -> bool {
        self.pool.contains(key)
    }

    /// Whether `key`'s pooled session is currently frozen in compact read-only storage.
    pub fn is_compact(&self, key: &K) -> bool {
        self.pool.peek(key).is_some_and(|s| s.is_compact())
    }

    /// Resolved grammar currently associated with `key`, if tracked.
    pub fn grammar(&self, key: &K) -> Option<&'static str> {
        self.find_meta(key).and_then(|m| m.grammar)
    }

    /// Current revision of `key`'s document state.
    pub fn revision(&self, key: &K) -> Option<u64> {
        self.find_meta(key).map(|m| m.revision)
    }

    /// Opens or replaces `key` with fresh state for `language` and `code`.
    pub fn open(&mut self, key: K, language: Option<&str>, code: &str) {
        let grammar = resolve_highlight_language(language);
        self.open_grammar(key, grammar, code);
    }

    /// Opens or replaces `key` with an already-resolved Aiden `grammar`.
    pub fn open_grammar(&mut self, key: K, grammar: Option<&'static str>, code: &str) {
        let revision = match grammar.and_then(lexer_for_grammar) {
            Some(lex) => {
                let session = self.pool.open(key.clone(), Some(lex), code);
                session.revision()
            }
            None => {
                // Switching a key from a lexer-backed language to `ini`/`plaintext`/unknown must
                // drop its prior `SyntaxSession` so no stale session state survives.
                let _ = self.pool.remove(&key);
                self.find_meta(&key).map_or(1, |m| m.revision.saturating_add(1))
            }
        };
        self.upsert_meta(key, DocMeta::new(grammar, code.to_owned(), revision));
        self.prune_evicted_meta();
    }

    /// Updates `key` with `language` and `code`, reusing the existing [`rune_kit::syntax::SyntaxSession`]
    /// via a minimal incremental byte edit whenever `key` already holds the same language.
    pub fn update(&mut self, key: K, language: Option<&str>, code: &str) -> UpdateKind {
        let grammar = resolve_highlight_language(language);
        self.update_grammar(key, grammar, code)
    }

    /// Like [`Self::update`] for an already-resolved Aiden `grammar`.
    pub fn update_grammar(&mut self, key: K, grammar: Option<&'static str>, code: &str) -> UpdateKind {
        if let Some(pos) = self.meta.iter().position(|(k, _)| *k == key)
            && self.meta[pos].1.grammar == grammar
        {
            if self.meta[pos].1.source == code {
                // Promote session LRU if backed by a lexer.
                let _ = self.pool.get_mut(&key);
                self.promote_meta(pos);
                return UpdateKind::Unchanged;
            }
            if grammar.and_then(lexer_for_grammar).is_some() && self.pool.contains(&key) {
                let (range, replacement) = minimal_byte_edit(&self.meta[pos].1.source, code);
                let mut evicted = Vec::new();
                let edit_res = self.pool.with_session_into(&key, &mut evicted, |session| {
                    session.apply_byte_edit(range, replacement).map(|_| session.revision())
                });
                drop_evicted_sessions(evicted);
                if let Some(Ok(new_rev)) = edit_res {
                    let meta = &mut self.meta[pos].1;
                    meta.source.clear();
                    meta.source.push_str(code);
                    meta.invalidate(new_rev);
                    self.promote_meta(pos);
                    self.prune_evicted_meta();
                    return UpdateKind::IncrementalEdit;
                }
            }
        }
        self.open_grammar(key, grammar, code);
        UpdateKind::Reset
    }

    /// Applies an explicit UTF-8 byte edit to an open document, updating both source and lexer state
    /// incrementally and clearing any cached spans for that document.
    pub fn apply_byte_edit(&mut self, key: &K, range: Range<usize>, new_text: &str) -> Result<EditReport, EditError> {
        let Some(pos) = self.meta.iter().position(|(k, _)| k == key) else {
            return Err(EditError::Evicted);
        };
        let prev_source = &self.meta[pos].1.source;
        if range.start > range.end {
            return Err(EditError::InvertedRange);
        }
        if range.end > prev_source.len() {
            return Err(EditError::ByteOutOfBounds { offset: range.end, len: prev_source.len() });
        }
        if !prev_source.is_char_boundary(range.start) {
            return Err(EditError::InvalidCharBoundary { offset: range.start });
        }
        if !prev_source.is_char_boundary(range.end) {
            return Err(EditError::InvalidCharBoundary { offset: range.end });
        }
        let mut evicted = Vec::new();
        let res = self.pool.with_session_into(key, &mut evicted, |session| {
            let report = session.apply_byte_edit(range.clone(), new_text)?;
            Ok((report, session.revision()))
        });
        drop_evicted_sessions(evicted);
        match res {
            Some(Ok((report, new_rev))) => {
                let meta = &mut self.meta[pos].1;
                meta.source.replace_range(range, new_text);
                meta.invalidate(new_rev);
                self.promote_meta(pos);
                self.prune_evicted_meta();
                Ok(report)
            }
            Some(Err(err)) => Err(err),
            None => {
                // `ini` / plaintext entry: update source + bump revision locally.
                let meta = &mut self.meta[pos].1;
                let previous_line_count = meta.source.lines().count().max(1);
                let start_line = meta.source[..range.start].bytes().filter(|&b| b == b'\n').count();
                let old_end_line = meta.source[..range.end].bytes().filter(|&b| b == b'\n').count() + 1;
                let changed = &meta.source[range.clone()] != new_text;
                meta.source.replace_range(range.clone(), new_text);
                let new_end_line = start_line + new_text.bytes().filter(|&b| b == b'\n').count() + 1;
                let line_count = meta.source.lines().count().max(1);
                let next_rev = if changed { meta.revision.saturating_add(1) } else { meta.revision };
                if changed {
                    meta.invalidate(next_rev);
                }
                self.promote_meta(pos);
                Ok(EditReport {
                    revision: next_rev,
                    changed,
                    previous_line_count,
                    line_count,
                    pending: false,
                    next_pending_line: None,
                    line_changes: if changed {
                        vec![LineChange { old_lines: start_line..old_end_line, new_lines: start_line..new_end_line }]
                    } else {
                        Vec::new()
                    },
                })
            }
        }
    }

    /// Advances incremental tokenization for `key` within `budget`, prioritizing `viewport_lines`.
    pub fn step_viewport(&mut self, key: &K, viewport_lines: Range<usize>, budget: StepBudget) -> Option<StepResult> {
        let mut evicted = Vec::new();
        let result = self.pool.with_session_into(key, &mut evicted, |session| session.step(viewport_lines, budget));
        drop_evicted_sessions(evicted);
        if let Some(meta) = self.find_meta_mut(key) {
            // Drop any previously cached Pending lines so newly tokenized lines re-map cleanly.
            meta.line_cache.retain(|_, (_, status, _)| *status == LineStatus::Ready);
        }
        self.prune_evicted_meta();
        result
    }

    /// Synchronously flushes all pending lines for `key`.
    pub fn flush(&mut self, key: &K) -> Option<StepResult> {
        let mut evicted = Vec::new();
        let result = self.pool.with_session_into(key, &mut evicted, |session| session.flush());
        drop_evicted_sessions(evicted);
        if let Some(meta) = self.find_meta_mut(key) {
            meta.line_cache.retain(|_, (_, status, _)| *status == LineStatus::Ready);
        }
        self.prune_evicted_meta();
        result
    }

    /// Returns line-relative 12-byte [`PackedSpan`]s and [`LineStatus`] for `line` of `key`.
    pub fn line_packed_spans(&mut self, key: &K, line: usize) -> Option<(LineStatus, Vec<PackedSpan>)> {
        let pos = self.meta.iter().position(|(k, _)| k == key)?;
        let revision = self.meta[pos].1.revision;
        if let Some((cached_rev, status, spans)) = self.meta[pos].1.line_cache.get(&line)
            && *cached_rev == revision
            && *status == LineStatus::Ready
        {
            return Some((*status, spans.clone()));
        }
        let grammar = self.meta[pos].1.grammar;
        if grammar == Some("ini") {
            let line_str = self.meta[pos].1.source.split_inclusive('\n').nth(line)?;
            let mut spans = Vec::new();
            highlight_ini_into(line_str, 0, &mut spans);
            self.meta[pos].1.line_cache.insert(line, (revision, LineStatus::Ready, spans.clone()));
            return Some((LineStatus::Ready, spans));
        }
        let Some(grammar) = grammar.filter(|g| lexer_for_grammar(g).is_some()) else {
            let _ = self.meta[pos].1.source.split_inclusive('\n').nth(line)?;
            return Some((LineStatus::Plain, Vec::new()));
        };
        let mut scratch = std::mem::take(&mut self.raw_scratch);
        let mapped = self.pool.peek_mut(key).and_then(|session| {
            let status = session.line_highlights_into(line, &mut scratch)?;
            let line_text = session.line_text(line).unwrap_or_default().to_owned();
            let mut out = Vec::new();
            map_line_highlights(grammar, &line_text, 0, &line_text, &scratch, &mut out);
            if grammar == "diff" {
                merge_diff_packed(&line_text, &mut out);
            }
            Some((status, out))
        });
        self.raw_scratch = scratch;
        if let Some((status, spans)) = mapped {
            if status == LineStatus::Ready {
                self.meta[pos].1.line_cache.insert(line, (revision, status, spans.clone()));
            }
            return Some((status, spans));
        }
        None
    }

    /// Returns whole-document 12-byte [`PackedSpan`]s for `key`, flushing any pending lines first
    /// and caching the packed result by document revision.
    pub fn document_packed_spans(&mut self, key: &K) -> Vec<PackedSpan> {
        let Some(pos) = self.meta.iter().position(|(k, _)| k == key) else {
            return Vec::new();
        };
        let revision = self.meta[pos].1.revision;
        if let Some((cached_rev, spans)) = &self.meta[pos].1.doc_cache
            && *cached_rev == revision
        {
            return spans.clone();
        }
        let grammar = self.meta[pos].1.grammar;
        let source = self.meta[pos].1.source.clone();
        if source.is_empty() {
            self.meta[pos].1.doc_cache = Some((revision, Vec::new()));
            return Vec::new();
        }
        let out = if grammar == Some("ini") {
            let mut spans = Vec::new();
            highlight_ini_into(&source, 0, &mut spans);
            spans
        } else if let Some(grammar) = grammar.filter(|g| lexer_for_grammar(g).is_some()) {
            let mut scratch = std::mem::take(&mut self.raw_scratch);
            let mut evicted = Vec::new();
            let spans = self
                .pool
                .with_session_into(key, &mut evicted, |session| {
                    if session.is_pending() {
                        let _ = session.flush();
                    }
                    let mut out = Vec::new();
                    let lines = session.line_count();
                    for line in 0..lines {
                        let Some(offset) = session.line_byte_offset(line) else { continue };
                        let Some(status) = session.line_highlights_into(line, &mut scratch) else { continue };
                        if !matches!(status, LineStatus::Ready | LineStatus::Pending) || scratch.is_empty() {
                            continue;
                        }
                        map_line_highlights(grammar, &source, offset, &source[offset..], &scratch, &mut out);
                    }
                    if grammar == "diff" {
                        merge_diff_packed(&source, &mut out);
                    }
                    out
                })
                .unwrap_or_default();
            drop_evicted_sessions(evicted);
            self.raw_scratch = scratch;
            spans
        } else {
            Vec::new()
        };
        if let Some(meta) = self.find_meta_mut(key) {
            meta.doc_cache = Some((revision, out.clone()));
        }
        self.prune_evicted_meta();
        out
    }

    /// Removes `key` from both the session pool and metadata sidecar, dropping any heavy lexer
    /// session off the UI thread.
    pub fn remove(&mut self, key: &K) {
        if let Some(session) = self.pool.remove(key) {
            aiden_ui::bg_drop::drop_off_ui(session);
        }
        self.meta.retain(|(k, _)| k != key);
    }

    /// Soft-trims scratch buffers and freezes settled non-MRU sessions into compact read-only form.
    pub fn trim_unused(&mut self) {
        self.pool.trim_unused();
        self.raw_scratch = Vec::new();
        for (_, meta) in &mut self.meta {
            meta.line_cache.clear();
        }
    }

    /// Drops every pooled session off the UI thread and clears all cached spans.
    pub fn clear(&mut self) {
        let mut evicted = Vec::new();
        let _ = self.pool.clear_into(&mut evicted);
        drop_evicted_sessions(evicted);
        self.meta.clear();
        self.meta.shrink_to_fit();
        self.raw_scratch = Vec::new();
    }

    fn find_meta(&self, key: &K) -> Option<&DocMeta> {
        self.meta.iter().find_map(|(k, m)| (k == key).then_some(m))
    }

    fn find_meta_mut(&mut self, key: &K) -> Option<&mut DocMeta> {
        self.meta.iter_mut().find_map(|(k, m)| (k == key).then_some(m))
    }

    fn promote_meta(&mut self, pos: usize) {
        let last = self.meta.len().saturating_sub(1);
        if pos < last {
            let entry = self.meta.remove(pos);
            self.meta.push(entry);
        }
    }

    fn upsert_meta(&mut self, key: K, meta: DocMeta) {
        if let Some(pos) = self.meta.iter().position(|(k, _)| *k == key) {
            self.meta.remove(pos);
        }
        self.meta.push((key, meta));
        while self.meta.len() > self.max_sessions {
            self.meta.remove(0);
        }
    }

    fn prune_evicted_meta(&mut self) {
        self.meta.retain(|(k, m)| {
            let backed = m.grammar.and_then(lexer_for_grammar).is_some();
            !backed || self.pool.contains(k)
        });
    }
}

fn drop_evicted_sessions<K>(evicted: Vec<(K, rune_kit::syntax::SyntaxSession)>) {
    if evicted.is_empty() {
        return;
    }
    let sessions: Vec<rune_kit::syntax::SyntaxSession> = evicted.into_iter().map(|(_, s)| s).collect();
    aiden_ui::bg_drop::drop_if_nonempty_off_ui(sessions);
}

fn map_line_highlights(
    grammar: &'static str,
    full_code: &str,
    line_offset: usize,
    _line_tail: &str,
    runs: &[Highlight],
    out: &mut Vec<PackedSpan>,
) {
    for (rel_range, paint) in runs {
        let Paint::Kind(kind) = *paint else { continue };
        let abs = (line_offset + rel_range.start)..(line_offset + rel_range.end);
        let range = trimmed_range(full_code, abs);
        if range.is_empty() {
            continue;
        }
        let text = full_code.get(range.clone()).unwrap_or_default();
        let token = if grammar == "diff" && kind == Syntax::Keyword {
            match text {
                "+" => Some(SyntaxToken::String),
                "-" => Some(SyntaxToken::Deletion),
                _ => None,
            }
        } else {
            let before = full_code.get(..range.start).unwrap_or_default().trim_end();
            let tag = grammar == "xml" && (before.ends_with('<') || before.ends_with("</"));
            map_syntax_token(grammar, kind, text, tag)
        };
        if let Some(token) = token {
            push_packed(out, range, token);
        }
    }
}

fn merge_diff_packed(code: &str, spans: &mut Vec<PackedSpan>) {
    let mut merged: Vec<PackedSpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = merged.last_mut()
            && last.token() == span.token()
            && code.get(last.end()..span.start()).is_some_and(|gap| !gap.contains('\n'))
            && last.extend_end(span.end())
        {
            continue;
        }
        merged.push(span);
    }
    *spans = merged;
}

/// Computes a minimal UTF-8 char-boundary byte edit transforming `old` into `new`.
fn minimal_byte_edit<'a>(old: &str, new: &'a str) -> (Range<usize>, &'a str) {
    if let Some(tail) = new.strip_prefix(old) {
        return (old.len()..old.len(), tail);
    }
    let old_b = old.as_bytes();
    let new_b = new.as_bytes();
    let min_len = old_b.len().min(new_b.len());
    let mut prefix = 0;
    while prefix < min_len && old_b[prefix] == new_b[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut old_end = old_b.len();
    let mut new_end = new_b.len();
    while old_end > prefix && new_end > prefix && old_b[old_end - 1] == new_b[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    while old_end < old.len() && !old.is_char_boundary(old_end) {
        old_end += 1;
    }
    while new_end < new.len() && !new.is_char_boundary(new_end) {
        new_end += 1;
    }
    while (old_end < old.len() || new_end < new.len()) && old[old_end..] != new[new_end..] {
        if old_end < old.len() {
            old_end += old[old_end..].chars().next().map_or(1, char::len_utf8);
        }
        if new_end < new.len() {
            new_end += new[new_end..].chars().next().map_or(1, char::len_utf8);
        }
    }
    (prefix..old_end, &new[prefix..new_end])
}

/// Streaming-friendly slot key for synchronous `highlight_grammar` / `aiden_highlighter` callers:
/// hashes the grammar + leading non-empty line so monotonic appends reuse the same live session.
fn shared_slot_key(grammar: &'static str, code: &str) -> (&'static str, u64) {
    let lead = code.lines().next().unwrap_or("");
    let prefix = &lead[..lead.floor_char_boundary(lead.len().min(64))];
    let mut h = DefaultHasher::new();
    prefix.hash(&mut h);
    (grammar, h.finish())
}

thread_local! {
    static SHARED_POOL: RefCell<AidenSyntaxPool<(&'static str, u64)>> = {
        rune::register_thread_trim_hook(trim_syntax_pool);
        rune::register_thread_rest_hook(clear_syntax_pool);
        RefCell::new(AidenSyntaxPool::default())
    };
}

/// Highlights `code` in `grammar` through the shared thread-local [`AidenSyntaxPool`], returning
/// 12-byte [`PackedSpan`]s and reusing incremental session state across streaming appends and edits.
pub fn highlight_grammar_packed(grammar: &'static str, code: &str) -> Vec<PackedSpan> {
    if code.is_empty() || grammar == "plaintext" {
        return Vec::new();
    }
    let key = shared_slot_key(grammar, code);
    SHARED_POOL.with_borrow_mut(|pool| {
        let _ = pool.update_grammar(key, Some(grammar), code);
        pool.document_packed_spans(&key)
    })
}

/// Highlights a fenced code block (language as written) into 12-byte [`PackedSpan`]s.
pub fn highlight_fence_packed(language: Option<&str>, code: &str) -> Vec<PackedSpan> {
    resolve_highlight_language(language).map(|g| highlight_grammar_packed(g, code)).unwrap_or_default()
}

/// Soft-trims the thread-local syntax pool (freezing settled non-MRU sessions into compact storage).
pub fn trim_syntax_pool() {
    SHARED_POOL
        .try_with(|p| {
            if let Ok(mut pool) = p.try_borrow_mut() {
                pool.trim_unused();
            }
        })
        .ok();
}

/// Drops all sessions in the thread-local syntax pool (off the UI thread).
pub fn clear_syntax_pool() {
    SHARED_POOL
        .try_with(|p| {
            if let Ok(mut pool) = p.try_borrow_mut() {
                pool.clear();
            }
        })
        .ok();
}
