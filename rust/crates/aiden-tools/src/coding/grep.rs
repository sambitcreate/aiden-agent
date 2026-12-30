//! The parent `grep` tool.
//!
//! A search stops itself at its budget and keeps what it found. If one filesystem call or regex
//! attempt outlives the budget, the caller still has the shared [`GrepProgress`] to answer from.

use std::sync::{Mutex, PoisonError};

use super::grep_options::{ContextLines, GrepOptions, parse_grep_pattern};
use super::literals::LiteralPrefilter;
use super::unsearched::{
    MAX_GREP_BYTES, MAX_GREP_FILE_BYTES, MAX_GREP_MATCHES, PendingItem, describe_unsearched, is_binary_sample,
    no_matches, searched_lines,
};
use super::*;

/// Backtracking work one regex attempt may spend before the matcher reports its budget spent and
/// retries, so a pathological pattern is still cancellable between chunks. The TS worker is
/// abandoned between operations instead; this is the same bound without a killable worker.
const GREP_BACKTRACK_LIMIT: usize = 2_000_000;
const UNREADABLE_SKIPPED: &str = "… [search incomplete: unreadable or changed paths skipped]";
const OVERSIZED_SKIPPED: &str = "… [search incomplete: oversized files skipped]";

/// What a search has so far. Locked only between filesystem calls and regex attempts.
#[derive(Default)]
struct GrepProgress {
    lines: Vec<String>,
    /// Matching lines among `lines`; the others are context.
    hits: usize,
    warnings: Vec<String>,
    /// A stack: the end is searched next, and whatever is left was never searched.
    pending: Vec<PendingItem>,
    /// The path being searched now.
    current: Option<PendingItem>,
    stopped: bool,
    match_limited: bool,
}

struct GrepSearch {
    ws: Workspace,
    root: PathBuf,
    start: PathBuf,
    matcher: fancy_regex::Regex,
    /// `None` for a search that ignores case, which literal bytes cannot rule out.
    prefilter: Option<LiteralPrefilter>,
    options: GrepOptions,
    progress: Arc<Mutex<GrepProgress>>,
}

pub(super) fn grep(ws: &Workspace, call: &ToolCall, run: &ForegroundRun) -> Result<ToolResult, ToolError> {
    let pattern = string_arg(&call.arguments, "pattern")?;
    let p = optional_string_arg(&call.arguments, "path")?.unwrap_or(".");
    run.check("File search cancelled.")?;
    validate_pattern(pattern)?;
    let options = GrepOptions::requested(call)?;
    let (source, flags) = parse_grep_pattern(pattern, options.ignore_case);
    let (root, start) = ws.resolve_existing(p)?;
    let flagged = if flags.is_empty() { source.to_owned() } else { format!("(?{flags}){source}") };
    let matcher = fancy_regex::RegexBuilder::new(&flagged)
        .backtrack_limit(GREP_BACKTRACK_LIMIT)
        .build()
        .map_err(|error| err(format!("Invalid regular expression: {error}")))?;
    let progress = Arc::new(Mutex::new(GrepProgress::default()));
    let search = GrepSearch {
        ws: ws.clone(),
        root: root.clone(),
        start: start.clone(),
        matcher,
        prefilter: (!flags.contains('i')).then(|| LiteralPrefilter::new(source)),
        options,
        progress: Arc::clone(&progress),
    };
    let salvage = ws.search_slots.deadline_in(SEARCH_SALVAGE);
    match ws.search_slots.run(Some(run.signal()), Some(salvage), move |inner| search.run(inner)) {
        Ok(()) => {}
        Err(SearchFailure::Timeout) => {
            let mut progress = lock(&progress);
            progress.stopped = true;
            let current = progress.current.take();
            progress.pending.extend(current);
            if !progress.warnings.iter().any(|warning| warning == SEARCH_STOPPED) {
                progress.warnings.push(SEARCH_STOPPED.to_owned());
            }
        }
        Err(SearchFailure::Busy) => return Err(err(crate::foreground::SEARCH_BUSY)),
        Err(SearchFailure::Tool(error)) => return Err(error),
    }
    let mut progress = std::mem::take(&mut *lock(&progress));
    if progress.stopped && !progress.match_limited {
        progress.warnings.push(describe_unsearched(&root, &start, &progress.pending));
    }
    Ok(ToolResult::text(format_bounded(&progress.lines, no_matches(progress.stopped), &progress.warnings)))
}

fn scan_stopped(byte_limit: usize) -> String {
    format!("… [scan stopped after {byte_limit} bytes]")
}

fn lock(progress: &Mutex<GrepProgress>) -> std::sync::MutexGuard<'_, GrepProgress> {
    progress.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GrepSearch {
    fn run(&self, run: &ForegroundRun) -> Result<(), ToolError> {
        let mut budget = ParentScanBudget::new(run);
        let start_is_file = fs::symlink_metadata(&self.start).is_ok_and(|stat| stat.is_file());
        if !start_is_file || self.options.wants(&relative(&self.root, &self.start)) {
            lock(&self.progress).pending.push(PendingItem { full: self.start.clone(), is_file: start_is_file });
        }
        let byte_limit = self.ws.observer.max_grep_bytes.unwrap_or(MAX_GREP_BYTES);
        while !lock(&self.progress).pending.is_empty() && !budget.stopped(run)? {
            // A read asks for one byte past its limit, so the search never passes its own.
            let remaining = byte_limit.saturating_sub(budget.bytes);
            if remaining <= 1 {
                budget.stopped = true;
                budget.warn(&scan_stopped(byte_limit));
                break;
            }
            let Some((full, is_file)) = self.next() else { break };
            let candidate = if is_file {
                self.read_candidate(&full, byte_limit, &mut budget, run)
            } else {
                self.expand(&full, &mut budget, run).map(|()| None)
            };
            match candidate {
                Ok(Some(text)) => self.search_text(&full, &text, &mut budget, run)?,
                Ok(None) => {}
                Err(error) if error.aborted => return Err(error),
                Err(_) => {
                    // A path that cannot be read is skipped, but only while the root is unchanged.
                    run.check("File search cancelled.")?;
                    self.ws.real_root()?;
                    budget.warn(UNREADABLE_SKIPPED);
                }
            }
            let mut progress = lock(&self.progress);
            let current = progress.current.take();
            if budget.stopped {
                progress.pending.extend(current);
            }
            progress.warnings.clone_from(&budget.warnings);
        }
        let mut progress = lock(&self.progress);
        progress.stopped = budget.stopped;
        progress.warnings = budget.warnings;
        drop(progress);
        self.ws.real_root()?;
        Ok(())
    }

    fn next(&self) -> Option<(PathBuf, bool)> {
        let mut progress = lock(&self.progress);
        let item = progress.pending.pop()?;
        let next = (item.full.clone(), item.is_file);
        progress.current = Some(item);
        Some(next)
    }

    /// Replaces a folder with what it holds. One that does not fit the entry limit stops the search.
    fn expand(&self, full: &Path, budget: &mut ParentScanBudget, run: &ForegroundRun) -> Result<(), ToolError> {
        let entries = parent_directory_entries(&self.ws, full, budget, run)?;
        if budget.stopped {
            // Only part of it was listed, so the folder itself stays unsearched.
            return Ok(());
        }
        let mut progress = lock(&self.progress);
        // Reverse push preserves the sorted depth-first order.
        for entry in entries.iter().rev() {
            let ignored = entry.name.starts_with('.')
                || entry.link
                || (entry.directory && SKIP_DIRS.contains(&entry.name.as_str()));
            if ignored || !(entry.directory || entry.file) {
                continue;
            }
            let full = full.join(&entry.name);
            if entry.directory || self.options.wants(&relative(&self.root, &full)) {
                progress.pending.push(PendingItem { full, is_file: entry.file });
            }
        }
        Ok(())
    }

    /// The file's text when it can hold a match; `None` when there is nothing to test.
    fn read_candidate(
        &self,
        full: &Path,
        byte_limit: usize,
        budget: &mut ParentScanBudget,
        run: &ForegroundRun,
    ) -> Result<Option<String>, ToolError> {
        let stat = fs::symlink_metadata(full).map_err(|e| io_err(&e))?;
        if !stat.is_file() {
            return Ok(None);
        }
        if stat.len() > MAX_GREP_FILE_BYTES as u64 {
            budget.warn(OVERSIZED_SKIPPED);
            return Ok(None);
        }
        let limit = MAX_GREP_FILE_BYTES.min(byte_limit.saturating_sub(budget.bytes).saturating_sub(1));
        let (bytes, truncated, bytes_read) = read_parent_file(&self.ws, &self.root, full, limit, run)?;
        budget.bytes += bytes_read;
        if truncated && limit < MAX_GREP_FILE_BYTES {
            budget.stopped = true;
            budget.warn(&scan_stopped(byte_limit));
        } else if truncated {
            budget.warn(OVERSIZED_SKIPPED);
        } else if !is_binary_sample(&bytes) && self.prefilter.as_ref().is_none_or(|filter| filter.may_match(&bytes)) {
            return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
        }
        Ok(None)
    }

    fn search_text(
        &self,
        full: &Path,
        text: &str,
        budget: &mut ParentScanBudget,
        run: &ForegroundRun,
    ) -> Result<(), ToolError> {
        let path = relative(&self.root, full);
        let mut shown = ContextLines::new(&path, self.options.context);
        for (index, line) in searched_lines(text).enumerate() {
            if index % 128 == 0 && budget.stopped(run)? {
                return Ok(());
            }
            let number = index + 1;
            if !self.line_matches(line, budget, run)? {
                shown.other(number, line, &mut lock(&self.progress).lines);
                continue;
            }
            let mut progress = lock(&self.progress);
            if progress.hits == MAX_GREP_MATCHES {
                progress.match_limited = true;
                budget.stopped = true;
                budget.warn(&format!("… [truncated at {MAX_GREP_MATCHES} matches]"));
                // The last match shown keeps the lines after it.
                for (index, line) in searched_lines(text).enumerate().skip(index).take(shown.after) {
                    shown.other(index + 1, line, &mut progress.lines);
                }
                return Ok(());
            }
            progress.hits += 1;
            shown.hit(number, line, &mut progress.lines);
        }
        Ok(())
    }

    /// JS-style matching with a bounded work budget per attempt. A pattern that spends the whole
    /// budget keeps retrying until the search stops or is cancelled, which is the Rust form of the
    /// TS worker being abandoned on its deadline.
    fn line_matches(&self, line: &str, budget: &mut ParentScanBudget, run: &ForegroundRun) -> Result<bool, ToolError> {
        loop {
            run.check("File search cancelled.")?;
            match self.matcher.is_match(line) {
                Ok(matched) => return Ok(matched),
                Err(fancy_regex::Error::RuntimeError(fancy_regex::RuntimeError::BacktrackLimitExceeded)) => {
                    if budget.stopped(run)? {
                        return Ok(false);
                    }
                }
                Err(error) => return Err(err(format!("Invalid regular expression: {error}"))),
            }
        }
    }
}
