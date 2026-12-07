//! `main/services/chat-attach-workspace.ts`: bounded inspection and collision-safe carry-over of
//! a No workspace or temporary chat's private scratch folder into a real workspace.
//!
//! The protected-destination check (`assertAgentMayWriteConfigPath`) lives with the file tools
//! (`aiden_tools::coding::is_protected_agent_config_path`), which depend on this crate, so callers
//! pass it in as `is_protected(relative_posix, full_destination)`.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use aiden_json::{Object, Value};

const MAX_INSPECT_ENTRIES: usize = 100;
const MAX_WALK_DEPTH: usize = 6;
const MAX_COPY_FILES: usize = 200;
const MAX_COPY_TOTAL_BYTES: u64 = 250 * 1024 * 1024;

/// `isProtectedDestination(relativePosixPath, fullDestPath)`.
pub type ProtectedDestination<'a> = &'a dyn Fn(&str, &Path) -> bool;

/// `AttachScratchFileEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachScratchFileEntry {
    /// POSIX path relative to the scratch folder.
    pub relative_path: String,
    /// File size.
    pub size_bytes: u64,
}

/// `InspectAttachFilesResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InspectAttachFilesResult {
    /// Whether any carryable file exists.
    pub has_files: bool,
    /// Bytes across every carryable file, listed or not.
    pub total_bytes: u64,
    /// Whether the listing or the walk stopped early.
    pub truncated: bool,
    /// At most 100 entries.
    pub entries: Vec<AttachScratchFileEntry>,
}

impl InspectAttachFilesResult {
    /// The renderer shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("hasFiles", self.has_files.into());
        out.insert("totalBytes", (self.total_bytes as f64).into());
        out.insert("truncated", self.truncated.into());
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                let mut row = Object::new();
                row.insert("relativePath", entry.relative_path.clone().into());
                row.insert("sizeBytes", (entry.size_bytes as f64).into());
                row.insert("isDirectory", false.into());
                Value::Object(row)
            })
            .collect();
        out.insert("entries", Value::Array(entries));
        Value::Object(out)
    }
}

fn to_posix(relative: &Path) -> String {
    relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

fn has_forbidden_segment(relative: &Path) -> bool {
    relative.components().any(|component| match component {
        Component::Normal(name) => {
            let folded = name.to_string_lossy().to_lowercase();
            folded == ".git" || folded == ".aiden" || folded == ".." || folded == "."
        }
        _ => true,
    })
}

/// `localeCompare` order, close enough for file names: case-folded first, then exact.
fn sorted_entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by(|a, b| {
        let (a, b) = (a.file_name().to_string_lossy().into_owned(), b.file_name().to_string_lossy().into_owned());
        a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(&b))
    });
    Ok(entries)
}

/// `inspectScratchFolderFiles(folderPath)`: never follows symlinks; a missing folder has no files.
pub fn inspect_scratch_folder_files(
    folder: &Path,
    is_protected: ProtectedDestination<'_>,
) -> io::Result<InspectAttachFilesResult> {
    fn walk(
        dir: &Path,
        rel_base: &Path,
        depth: usize,
        is_protected: ProtectedDestination<'_>,
        out: &mut InspectAttachFilesResult,
    ) -> io::Result<()> {
        if depth > MAX_WALK_DEPTH {
            out.truncated = true;
            return Ok(());
        }
        let entries = match sorted_entries(dir) {
            Ok(entries) => entries,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        for entry in entries {
            let name = entry.file_name();
            if name == ".DS_Store" {
                continue;
            }
            let full = dir.join(&name);
            let rel = rel_base.join(&name);
            if has_forbidden_segment(&rel) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&full) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(&full, &rel, depth + 1, is_protected, out)?;
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel_posix = to_posix(&rel);
            if is_protected(&rel_posix, &full) {
                continue;
            }
            out.total_bytes += meta.len();
            if out.entries.len() < MAX_INSPECT_ENTRIES {
                out.entries.push(AttachScratchFileEntry { relative_path: rel_posix, size_bytes: meta.len() });
            } else {
                out.truncated = true;
            }
        }
        Ok(())
    }

    let mut out = InspectAttachFilesResult::default();
    walk(folder, Path::new(""), 0, is_protected, &mut out)?;
    out.has_files = !out.entries.is_empty();
    Ok(out)
}

/// `ScratchCopyTransaction`.
#[derive(Debug, Default)]
pub struct ScratchCopyTransaction {
    /// POSIX workspace-relative paths of the copied files.
    pub copied_paths: Vec<String>,
    /// `(from, to)`, both relative and POSIX.
    pub copied: Vec<(String, String)>,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
}

impl ScratchCopyTransaction {
    /// `rollback()`: best-effort undo of the files and empty directories this copy created.
    pub fn rollback(&self) {
        for file in self.created_files.iter().rev() {
            fs::remove_file(file).ok();
        }
        for dir in self.created_dirs.iter().rev() {
            fs::remove_dir(dir).ok();
        }
    }
}

fn path_exists(candidate: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(candidate) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn other(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn assert_inside(root: &Path, candidate: &Path, message: &str) -> io::Result<()> {
    if candidate.starts_with(root) && candidate != root { Ok(()) } else { Err(other(message)) }
}

fn pick_scratch_subfolder(target_root: &Path) -> io::Result<String> {
    for suffix in 1..=999 {
        let name = if suffix == 1 { "aiden-scratch".to_owned() } else { format!("aiden-scratch-{suffix}") };
        let candidate = target_root.join(&name);
        assert_inside(target_root, &candidate, "Scratch destination resolves outside the workspace folder.")?;
        if !path_exists(&candidate)? {
            return Ok(name);
        }
    }
    Err(other("Could not allocate a collision-free folder inside the target workspace."))
}

fn ensure_dir_tracking_created(dir: &Path, stop_at: &Path, created: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut cursor = dir.to_path_buf();
    while cursor != stop_at && cursor.starts_with(stop_at) {
        if path_exists(&cursor)? {
            break;
        }
        missing.push(cursor.clone());
        let Some(parent) = cursor.parent() else { break };
        cursor = parent.to_path_buf();
    }
    for dir in missing.into_iter().rev() {
        fs::create_dir(&dir)?;
        created.push(dir);
    }
    Ok(())
}

/// `copyScratchFilesToWorkspaceWithRollback(sourceFolderPath, targetWorkspaceRoot)`: copies
/// regular files without overwriting or following symlinks, into `aiden-scratch[-n]/` when a
/// top-level name already exists, returning a rollback handle for a later failed commit.
pub fn copy_scratch_files_to_workspace_with_rollback(
    source: &Path,
    target_root: &Path,
    is_protected: ProtectedDestination<'_>,
) -> io::Result<ScratchCopyTransaction> {
    let canonical_source = match fs::canonicalize(source) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ScratchCopyTransaction::default()),
        Err(error) => return Err(error),
    };
    let canonical_target = fs::canonicalize(target_root)?;
    if canonical_source == canonical_target {
        return Ok(ScratchCopyTransaction::default());
    }

    struct Item {
        source: PathBuf,
        rel: PathBuf,
    }
    fn collect(
        dir: &Path,
        rel_base: &Path,
        depth: usize,
        target: &Path,
        is_protected: ProtectedDestination<'_>,
        collected: &mut Vec<Item>,
        total: &mut u64,
    ) -> io::Result<()> {
        if depth > MAX_WALK_DEPTH {
            return Err(other("Scratch folder nesting is too deep to copy automatically."));
        }
        for entry in sorted_entries(dir)? {
            let name = entry.file_name();
            if name == ".DS_Store" {
                continue;
            }
            let full = dir.join(&name);
            let rel = rel_base.join(&name);
            if has_forbidden_segment(&rel) {
                continue;
            }
            let meta = fs::symlink_metadata(&full)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                collect(&full, &rel, depth + 1, target, is_protected, collected, total)?;
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if is_protected(&to_posix(&rel), &target.join(&rel)) {
                continue;
            }
            if collected.len() >= MAX_COPY_FILES {
                return Err(other(format!(
                    "Scratch folder contains more than {MAX_COPY_FILES} files to copy automatically."
                )));
            }
            *total += meta.len();
            if *total > MAX_COPY_TOTAL_BYTES {
                return Err(other("Scratch folder files exceed the automatic copy size limit."));
            }
            collected.push(Item { source: full, rel });
        }
        Ok(())
    }

    let mut collected = Vec::new();
    let mut total = 0;
    collect(&canonical_source, Path::new(""), 0, &canonical_target, is_protected, &mut collected, &mut total)?;
    if collected.is_empty() {
        return Ok(ScratchCopyTransaction::default());
    }

    let mut needs_subfolder = false;
    for item in &collected {
        if let Some(Component::Normal(top)) = item.rel.components().next()
            && path_exists(&canonical_target.join(top))?
        {
            needs_subfolder = true;
            break;
        }
    }
    let prefix = if needs_subfolder { Some(pick_scratch_subfolder(&canonical_target)?) } else { None };

    let mut tx = ScratchCopyTransaction::default();
    let result = (|| -> io::Result<()> {
        for item in &collected {
            let dest_rel = prefix.as_ref().map_or_else(|| item.rel.clone(), |prefix| Path::new(prefix).join(&item.rel));
            let dest_posix = to_posix(&dest_rel);
            let dest_full = canonical_target.join(&dest_rel);
            assert_inside(
                &canonical_target,
                &dest_full,
                &format!("Destination \"{dest_posix}\" resolves outside the workspace folder."),
            )?;
            if is_protected(&dest_posix, &dest_full) {
                continue;
            }
            if let Some(parent) = dest_full.parent() {
                ensure_dir_tracking_created(parent, &canonical_target, &mut tx.created_dirs)?;
            }
            // COPYFILE_EXCL: never overwrite an existing file, even under a race.
            let mut from = fs::File::open(&item.source)?;
            let mut to = fs::OpenOptions::new().write(true).create_new(true).open(&dest_full)?;
            tx.created_files.push(dest_full.clone());
            io::copy(&mut from, &mut to)?;
            tx.copied_paths.push(dest_posix.clone());
            tx.copied.push((to_posix(&item.rel), dest_posix));
        }
        Ok(())
    })();
    if let Err(error) = result {
        tx.rollback();
        return Err(error);
    }
    Ok(tx)
}
