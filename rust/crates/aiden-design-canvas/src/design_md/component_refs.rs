//! Confined O(n) `DESIGN.md` `@*.canvas.tsx` component link extractor & live 3-state
//! status checker (`main/services/design-canvas/design-md/component-refs.ts`).

use std::collections::HashSet;
use std::path::Path;

use aiden_design_core::component_card_id::{is_component_canvas_file, is_component_export_name};
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use serde::{Deserialize, Serialize};

use crate::design_md::sections::canonical_section;
use crate::design_md::support::{is_path_inside, posix_dirname, posix_normalize, relative_posix};

/// Maximum resolved component refs returned per `DESIGN.md`.
pub const DESIGN_MD_COMPONENT_REF_LIMIT: usize = 40;
/// Maximum byte size of a referenced `.canvas.tsx` file (256 KiB).
pub const DESIGN_MD_COMPONENT_REF_MAX_BYTES: u64 = 256 * 1024;
const MAX_COMPONENT_NAME_CHARS: usize = 200;

/// Live existence/readability state of a component ref (`ok`, `missing`, `unreadable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignMdComponentRefStatus {
    /// Regular confined file within the size cap.
    Ok,
    /// File or intermediate folder does not exist.
    Missing,
    /// Symlink, oversized, non-regular, outside workspace, or credential-protected.
    Unreadable,
}

/// Extracted (unverified) component reference with ordered confined candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDesignMdComponentRef {
    /// Primary candidate (`DESIGN.md`-relative when confined, else `app_root`-relative).
    pub file: String,
    /// Ordered confined candidates checked during status resolution.
    pub candidates: Vec<String>,
    /// Optional named PascalCase export (`#Primary`).
    pub export_name: Option<String>,
    /// Optional component name from YAML key or prose subheading.
    pub component_name: Option<String>,
    /// Raw path token after `@` (and before `#`).
    pub raw_path: String,
}

/// Resolved component ref with live 3-state status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdComponentRef {
    /// App-root-relative POSIX path to the `.canvas.{tsx,jsx}` file.
    pub file: String,
    /// Optional named export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_name: Option<String>,
    /// Optional component heading/YAML key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_name: Option<String>,
    /// Live 3-state status.
    pub status: DesignMdComponentRefStatus,
}

/// Workspace-relative `{ folder, name }` watch target for a component ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentRefWatchTarget {
    /// Workspace-relative POSIX folder to watch.
    pub folder: String,
    /// File or missing-directory segment name to watch for.
    pub name: String,
}

fn is_blank(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

fn is_allowed_before_at(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => matches!(c, ' ' | '\t' | '"' | '\'' | '`' | '(' | '[' | ':'),
    }
}

fn is_token_stop(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n' | '"' | '\'' | '`' | ')' | ']' | ',' | ';' | '>' | '<')
}

fn parse_atx_heading(line: &str) -> Option<(usize, String)> {
    let mut chars = line.char_indices().peekable();
    let mut spaces = 0usize;
    while let Some(&(_, ch)) = chars.peek() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            chars.next();
        } else {
            break;
        }
    }
    let &(_, first) = chars.peek()?;
    if first != '#' {
        return None;
    }
    let mut level = 0usize;
    let mut rest_idx = line.len();
    while let Some(&(idx, ch)) = chars.peek() {
        if ch == '#' && level < 7 {
            level += 1;
            rest_idx = idx + 1;
            chars.next();
        } else {
            rest_idx = idx;
            break;
        }
    }
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &line[rest_idx..];
    if !rest.is_empty() && !rest.chars().next().is_some_and(is_blank) {
        return None;
    }
    let mut text = rest.trim_matches([' ', '\t']);
    let without_hashes = text.trim_end_matches('#');
    if without_hashes.len() < text.len()
        && (without_hashes.is_empty() || without_hashes.chars().next_back().is_some_and(is_blank))
    {
        text = without_hashes.trim_end_matches([' ', '\t']);
    }
    Some((level, text.to_owned()))
}

fn parse_fence(line: &str) -> Option<(char, usize, &str)> {
    let mut chars = line.char_indices().peekable();
    let mut spaces = 0usize;
    while let Some(&(_, ch)) = chars.peek() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            chars.next();
        } else {
            break;
        }
    }
    let &(_, ch) = chars.peek()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let mut len = 0usize;
    let mut rest_idx = line.len();
    while let Some(&(idx, c)) = chars.peek() {
        if c == ch {
            len += 1;
            rest_idx = idx + c.len_utf8();
            chars.next();
        } else {
            rest_idx = idx;
            break;
        }
    }
    if len < 3 {
        return None;
    }
    Some((ch, len, &line[rest_idx..]))
}

fn normalize_app_root(app_root: &str) -> String {
    let replaced = app_root.replace('\\', "/");
    let clean = replaced.trim_matches('/');
    if clean.is_empty() || clean == "." { ".".to_owned() } else { posix_normalize(clean) }
}

fn has_hidden_raw_segment(raw_path: &str) -> bool {
    raw_path.split('/').any(|seg| !seg.is_empty() && seg != "." && seg != ".." && seg.starts_with('.'))
}

fn validate_candidate(app_rel: &str, app_root_norm: &str) -> Option<String> {
    if !is_component_canvas_file(app_rel) {
        return None;
    }
    let ws_rel = if app_root_norm == "." { app_rel.to_owned() } else { format!("{app_root_norm}/{app_rel}") };
    if is_protected_credential_path(&ws_rel, ProtectedPathFinalKind::File) {
        return None;
    }
    Some(app_rel.to_owned())
}

fn resolve_ref_candidates(raw_path: &str, design_md_dir: &str, app_root_norm: &str) -> Vec<String> {
    if raw_path.is_empty() || raw_path.starts_with('/') || raw_path.contains('\\') || raw_path.contains('\0') {
        return Vec::new();
    }
    if has_hidden_raw_segment(raw_path) {
        return Vec::new();
    }

    let mut candidates = Vec::new();

    // Candidate 1: relative to DESIGN.md's directory, re-expressed relative to appRoot.
    let ws_joined = posix_normalize(&if design_md_dir == "." {
        raw_path.to_owned()
    } else {
        format!("{design_md_dir}/{raw_path}")
    });
    if !ws_joined.is_empty() && !ws_joined.starts_with("..") && !ws_joined.starts_with('/') {
        let app_rel1 = if app_root_norm == "." {
            Some(ws_joined.as_str())
        } else {
            ws_joined.strip_prefix(&format!("{app_root_norm}/"))
        };
        if let Some(rel) = app_rel1
            && let Some(valid) = validate_candidate(rel, app_root_norm)
        {
            candidates.push(valid);
        }
    }

    // Candidate 2: directly relative to appRoot (when distinct and not targeting a sibling app).
    let skip_fallback = if app_root_norm == "." {
        false
    } else if raw_path.starts_with(&format!("{app_root_norm}/")) {
        true
    } else if let Some(slash) = app_root_norm.find('/') {
        slash > 0 && raw_path.starts_with(&app_root_norm[..=slash])
    } else {
        false
    };

    if !skip_fallback {
        let app_joined = posix_normalize(raw_path);
        if let Some(valid2) = validate_candidate(&app_joined, app_root_norm)
            && !candidates.contains(&valid2)
        {
            candidates.push(valid2);
        }
    }

    candidates
}

fn cut_name(name: Option<&str>) -> Option<String> {
    let trimmed = name?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_COMPONENT_NAME_CHARS).collect())
}

/// Pure, strictly O(n) extractor of `@*.canvas.{tsx,jsx}[#Export]` links from
/// `DESIGN.md` YAML frontmatter (`components:`) and prose `## Components` sections.
pub fn extract_design_md_component_refs(
    content: &str,
    design_md_path: &str,
    app_root: &str,
) -> Vec<ParsedDesignMdComponentRef> {
    let clean_md = design_md_path.replace('\\', "/");
    let clean_md = clean_md.trim_start_matches('/');
    let design_md_dir = posix_dirname(clean_md);
    let app_root_norm = normalize_app_root(app_root);

    let mut out: Vec<ParsedDesignMdComponentRef> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let max_parsed = DESIGN_MD_COMPONENT_REF_LIMIT * 2;

    let mut scan_text = |text: &str, component_name: Option<&str>| -> bool {
        if out.len() >= max_parsed {
            return true;
        }
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut idx = 0usize;
        while idx < chars.len() {
            let (_, ch) = chars[idx];
            if ch != '@' {
                idx += 1;
                continue;
            }
            let prev = idx.checked_sub(1).map(|p| chars[p].1);
            if !is_allowed_before_at(prev) {
                idx += 1;
                continue;
            }
            let token_start_byte = chars[idx].0 + 1;
            let mut end_idx = idx + 1;
            while end_idx < chars.len() && !is_token_stop(chars[end_idx].1) {
                end_idx += 1;
            }
            let token_end_byte = if end_idx < chars.len() { chars[end_idx].0 } else { text.len() };
            idx = end_idx;

            let mut token = &text[token_start_byte..token_end_byte];
            while let Some(stripped) = token.strip_suffix('.') {
                token = stripped;
            }
            if token.is_empty() {
                continue;
            }

            let (raw_path, export_name) = if let Some(hash_idx) = token.find('#') {
                let path_part = &token[..hash_idx];
                let exp_part = &token[hash_idx + 1..];
                if !is_component_export_name(exp_part) {
                    continue;
                }
                (path_part, Some(exp_part.to_owned()))
            } else {
                (token, None)
            };

            let candidates = resolve_ref_candidates(raw_path, &design_md_dir, &app_root_norm);
            if candidates.is_empty() {
                continue;
            }

            let dedupe_key = format!("{}\u{0001}{}", candidates.join("\0"), export_name.as_deref().unwrap_or(""));
            if !seen.insert(dedupe_key) {
                continue;
            }

            out.push(ParsedDesignMdComponentRef {
                file: candidates[0].clone(),
                candidates,
                export_name,
                component_name: component_name.map(str::to_owned),
                raw_path: raw_path.to_owned(),
            });
            if out.len() >= max_parsed {
                return true;
            }
        }
        false
    };

    let lines: Vec<&str> = content.split('\n').collect();
    let mut line_index = 0usize;

    // Region 1: YAML frontmatter (opening `---` on line 0).
    let first_raw = lines.first().copied().unwrap_or("");
    let first_line = first_raw.strip_suffix('\r').unwrap_or(first_raw);
    if first_line.trim() == "---" {
        line_index = 1;
        let mut in_yaml_components = false;
        let mut yaml_child_indent: Option<usize> = None;
        let mut current_yaml_component: Option<String> = None;

        while line_index < lines.len() {
            let raw_line = lines[line_index].strip_suffix('\r').unwrap_or(lines[line_index]);
            line_index += 1;
            let trimmed = raw_line.trim();
            if trimmed == "---" || trimmed == "..." {
                break;
            }
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            let indent = raw_line.bytes().take_while(|&b| b == b' ').count();
            if indent == 0 {
                let colon = raw_line.find(':');
                let key = colon.map_or("", |c| raw_line[..c].trim());
                if key == "components" {
                    in_yaml_components = true;
                    yaml_child_indent = None;
                    current_yaml_component = None;
                    if let Some(c) = colon {
                        scan_text(&raw_line[c + 1..], None);
                    }
                } else {
                    in_yaml_components = false;
                    yaml_child_indent = None;
                    current_yaml_component = None;
                }
                continue;
            }

            if !in_yaml_components {
                continue;
            }

            let child_indent = *yaml_child_indent.get_or_insert(indent);
            if indent == child_indent
                && let Some(rel_colon) = raw_line[indent..].find(':')
            {
                let colon = indent + rel_colon;
                if colon > indent {
                    let raw_key = raw_line[indent..colon].trim();
                    if !raw_key.is_empty() && !raw_key.starts_with('-') {
                        let unquoted = raw_key.trim_matches(|c| c == '"' || c == '\'');
                        current_yaml_component = cut_name(Some(unquoted));
                        scan_text(&raw_line[colon + 1..], current_yaml_component.as_deref());
                        continue;
                    }
                }
            }

            let value_slice = match raw_line[indent..].find(':') {
                Some(rel_colon) => &raw_line[indent + rel_colon + 1..],
                None => &raw_line[indent..],
            };
            scan_text(value_slice, current_yaml_component.as_deref());
        }
    }

    // Region 2: Prose `## Components` / `### Components` sections.
    let mut open_fence: Option<(char, usize)> = None;
    let mut in_components_section = false;
    let mut components_heading_level = 0usize;
    let mut current_prose_component: Option<String> = None;

    while line_index < lines.len() {
        let raw_line = lines[line_index].strip_suffix('\r').unwrap_or(lines[line_index]);
        line_index += 1;

        let fence = parse_fence(raw_line);
        if let Some((fch, flen)) = open_fence {
            if let Some((cch, clen, rest)) = fence
                && cch == fch
                && clen >= flen
                && rest.trim().is_empty()
            {
                open_fence = None;
            }
            continue;
        }
        if let Some((och, olen, rest)) = fence
            && (och == '~' || !rest.contains('`'))
        {
            open_fence = Some((och, olen));
            continue;
        }

        if let Some((level, text)) = parse_atx_heading(raw_line) {
            if in_components_section && level > components_heading_level {
                current_prose_component = cut_name(Some(&text));
            } else if canonical_section(&text) == "Components" {
                in_components_section = true;
                components_heading_level = level;
                current_prose_component = None;
            } else if in_components_section && level <= components_heading_level {
                in_components_section = false;
                components_heading_level = 0;
                current_prose_component = None;
            }
            continue;
        }

        if in_components_section && raw_line.contains('@') && scan_text(raw_line, current_prose_component.as_deref()) {
            break;
        }
    }

    out
}

fn check_single_ref_status(
    workspace_real: &Path,
    app_real: &Path,
    app_root_norm: &str,
    app_rel: &str,
) -> DesignMdComponentRefStatus {
    if !is_component_canvas_file(app_rel) {
        return DesignMdComponentRefStatus::Unreadable;
    }
    let ws_rel = if app_root_norm == "." { app_rel.to_owned() } else { format!("{app_root_norm}/{app_rel}") };
    if is_protected_credential_path(&ws_rel, ProtectedPathFinalKind::File) {
        return DesignMdComponentRefStatus::Unreadable;
    }

    let segments: Vec<&str> = app_rel.split('/').collect();
    let mut current = app_real.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let info = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) => {
                let code = aiden_fs::io_code(&err);
                return if err.kind() == std::io::ErrorKind::NotFound || matches!(code, Some("ENOENT" | "ENOTDIR")) {
                    DesignMdComponentRefStatus::Missing
                } else {
                    DesignMdComponentRefStatus::Unreadable
                };
            }
        };
        if info.file_type().is_symlink() {
            return DesignMdComponentRefStatus::Unreadable;
        }
        let is_last = idx + 1 == segments.len();
        if !is_last {
            if !info.is_dir() {
                return DesignMdComponentRefStatus::Unreadable;
            }
        } else if !info.is_file() || info.len() > DESIGN_MD_COMPONENT_REF_MAX_BYTES {
            return DesignMdComponentRefStatus::Unreadable;
        }
    }

    let Ok(file_real) = std::fs::canonicalize(&current) else {
        return DesignMdComponentRefStatus::Unreadable;
    };
    if !is_path_inside(app_real, &file_real) || !is_path_inside(workspace_real, &file_real) {
        return DesignMdComponentRefStatus::Unreadable;
    }
    let Some(real_ws_rel) = relative_posix(workspace_real, &file_real) else {
        return DesignMdComponentRefStatus::Unreadable;
    };
    if is_protected_credential_path(&real_ws_rel, ProtectedPathFinalKind::File) {
        return DesignMdComponentRefStatus::Unreadable;
    }
    DesignMdComponentRefStatus::Ok
}

/// Live confined 3-state existence & readability check for extracted refs.
pub async fn resolve_design_md_component_ref_status(
    workspace_root: &Path,
    app_root: &str,
    refs: &[ParsedDesignMdComponentRef],
) -> Vec<DesignMdComponentRef> {
    if refs.is_empty() {
        return Vec::new();
    }
    let ws = workspace_root.to_path_buf();
    let app = app_root.to_owned();
    let refs_owned = refs.to_vec();
    tokio::task::spawn_blocking(move || resolve_design_md_component_ref_status_sync(&ws, &app, &refs_owned))
        .await
        .unwrap_or_default()
}

fn resolve_design_md_component_ref_status_sync(
    workspace_root: &Path,
    app_root: &str,
    refs: &[ParsedDesignMdComponentRef],
) -> Vec<DesignMdComponentRef> {
    if refs.is_empty() {
        return Vec::new();
    }
    let app_root_norm = normalize_app_root(app_root);
    let unreadable_all = || {
        refs.iter()
            .take(DESIGN_MD_COMPONENT_REF_LIMIT)
            .map(|r| DesignMdComponentRef {
                file: r.file.clone(),
                export_name: r.export_name.clone(),
                component_name: r.component_name.clone(),
                status: DesignMdComponentRefStatus::Unreadable,
            })
            .collect::<Vec<_>>()
    };

    let Ok(workspace_real) = std::fs::canonicalize(workspace_root) else {
        return unreadable_all();
    };
    let app_path = if app_root_norm == "." {
        workspace_real.clone()
    } else {
        let mut p = workspace_real.clone();
        for seg in app_root_norm.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(app_real) = std::fs::canonicalize(&app_path) else {
        return unreadable_all();
    };
    if !is_path_inside(&workspace_real, &app_real) {
        return unreadable_all();
    }

    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for r in refs {
        if out.len() >= DESIGN_MD_COMPONENT_REF_LIMIT {
            break;
        }
        let candidates: Vec<&str> = if r.candidates.is_empty() {
            vec![r.file.as_str()]
        } else {
            r.candidates.iter().map(String::as_str).collect()
        };
        let mut chosen_file = candidates[0];
        let mut chosen_status = check_single_ref_status(&workspace_real, &app_real, &app_root_norm, chosen_file);

        if chosen_status != DesignMdComponentRefStatus::Ok && candidates.len() > 1 {
            for &alt in &candidates[1..] {
                if check_single_ref_status(&workspace_real, &app_real, &app_root_norm, alt)
                    == DesignMdComponentRefStatus::Ok
                {
                    chosen_file = alt;
                    chosen_status = DesignMdComponentRefStatus::Ok;
                    break;
                }
            }
        }

        let key = format!("{chosen_file}\0{}", r.export_name.as_deref().unwrap_or(""));
        if !seen.insert(key) {
            continue;
        }

        out.push(DesignMdComponentRef {
            file: chosen_file.to_owned(),
            export_name: r.export_name.clone(),
            component_name: r.component_name.clone(),
            status: chosen_status,
        });
    }

    out
}

/// Resolve workspace-relative `{ folder, name }` watch targets for a set of component ref files.
pub async fn resolve_component_ref_watch_targets(
    workspace_real: &Path,
    app_root: &str,
    files: &[&str],
) -> Vec<ComponentRefWatchTarget> {
    if files.is_empty() {
        return Vec::new();
    }
    let ws = workspace_real.to_path_buf();
    let app = app_root.to_owned();
    let files_owned: Vec<String> = files.iter().map(|s| (*s).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = files_owned.iter().map(String::as_str).collect();
        resolve_component_ref_watch_targets_sync(&ws, &app, &refs)
    })
    .await
    .unwrap_or_default()
}

fn resolve_component_ref_watch_targets_sync(
    workspace_real: &Path,
    app_root: &str,
    files: &[&str],
) -> Vec<ComponentRefWatchTarget> {
    if files.is_empty() {
        return Vec::new();
    }
    let app_root_norm = normalize_app_root(app_root);
    let mut targets = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut add = |folder: String, name: String| {
        let key = format!("{folder}\0{name}");
        if seen.insert(key) {
            targets.push(ComponentRefWatchTarget { folder, name });
        }
    };

    for &file in files {
        if !is_component_canvas_file(file) {
            continue;
        }
        let segments: Vec<&str> = file.split('/').collect();
        let mut cur_rel = app_root_norm.clone();
        let mut cur_abs = if app_root_norm == "." {
            workspace_real.to_path_buf()
        } else {
            let mut p = workspace_real.to_path_buf();
            for seg in app_root_norm.split('/') {
                p.push(seg);
            }
            p
        };

        let Ok(app_stat) = std::fs::symlink_metadata(&cur_abs) else {
            continue;
        };
        if !app_stat.is_dir() || app_stat.file_type().is_symlink() {
            continue;
        }

        let mut watched = false;
        for &seg in &segments[..segments.len().saturating_sub(1)] {
            let next_abs = cur_abs.join(seg);
            match std::fs::symlink_metadata(&next_abs) {
                Ok(st) => {
                    if st.file_type().is_symlink() || !st.is_dir() {
                        watched = true;
                        break;
                    }
                    cur_abs = next_abs;
                    cur_rel = if cur_rel == "." { seg.to_owned() } else { format!("{cur_rel}/{seg}") };
                }
                Err(err) => {
                    let code = aiden_fs::io_code(&err);
                    if err.kind() == std::io::ErrorKind::NotFound || matches!(code, Some("ENOENT" | "ENOTDIR")) {
                        add(cur_rel.clone(), seg.to_owned());
                    }
                    watched = true;
                    break;
                }
            }
        }
        if !watched && let Some(&last) = segments.last() {
            add(cur_rel, last.to_owned());
        }
    }

    targets
}
