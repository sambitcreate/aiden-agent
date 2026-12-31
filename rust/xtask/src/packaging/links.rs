//! The libraries every program of a macOS bundle loads: each must be in the bundle or part of
//! macOS. A library found only on the Mac that built the app (Homebrew, a cargo folder, Xcode)
//! starts there and nowhere else.
//!
//! The load commands are read here and not with `otool`, which takes a file name that ends in
//! `(GPU)`, as the browser engine's helpers do, for a member of an archive.

use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

const LC_LOAD_DYLIB: u32 = 0xc;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;
const LC_RPATH: u32 = 0x8000_001c;
const MACHO_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
/// The load commands of one program are far smaller; anything larger is not a program.
const MAX_COMMAND_BYTES: usize = 4 * 1024 * 1024;

/// What one Mach-O file asks the loader for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachoLinks {
    /// Libraries, as written (`@rpath/…`, `/usr/lib/…`).
    pub libraries: Vec<String>,
    /// Where `@rpath` is looked up, as written.
    pub rpaths: Vec<String>,
}

fn u32_at(bytes: &[u8], at: usize, big: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big { u32::from_be_bytes(raw) } else { u32::from_le_bytes(raw) })
}

fn read_slice(bytes: &[u8], start: usize, links: &mut MachoLinks) -> Option<()> {
    let slice = bytes.get(start..)?;
    if u32_at(slice, 0, false)? != MACHO_64 {
        return None;
    }
    let (count, size) = (u32_at(slice, 16, false)?, u32_at(slice, 20, false)? as usize);
    let commands = slice.get(32..32 + size.min(MAX_COMMAND_BYTES))?;
    let mut at = 0;
    for _ in 0..count {
        let (kind, length) = (u32_at(commands, at, false)?, u32_at(commands, at + 4, false)? as usize);
        let command = commands.get(at..at.checked_add(length.max(8))?)?;
        let list = match kind {
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LOAD_UPWARD_DYLIB | LC_LAZY_LOAD_DYLIB => {
                Some(&mut links.libraries)
            }
            LC_RPATH => Some(&mut links.rpaths),
            _ => None,
        };
        if let Some(list) = list {
            let text = command.get(u32_at(command, 8, false)? as usize..)?;
            let end = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
            let name = String::from_utf8_lossy(&text[..end]).into_owned();
            if !list.contains(&name) {
                list.push(name);
            }
        }
        at += command.len();
    }
    Some(())
}

/// The links of a program or library, over all its architectures; `None` for any other file.
pub fn read_macho_links(bytes: &[u8]) -> Option<MachoLinks> {
    let mut links = MachoLinks::default();
    let magic = u32_at(bytes, 0, true)?;
    if magic == FAT_MAGIC || magic == FAT_MAGIC_64 {
        let entry = if magic == FAT_MAGIC_64 { 32 } else { 20 };
        // A Java class file has the same first bytes; its next number is never this small.
        let count = usize::try_from(u32_at(bytes, 4, true)?).ok().filter(|count| *count <= 16)?;
        for index in 0..count {
            // A 64-bit entry keeps its offset in eight bytes; the high half is zero in any real app.
            let at = 8 + index * entry + if magic == FAT_MAGIC_64 { 12 } else { 8 };
            read_slice(bytes, u32_at(bytes, at, true)? as usize, &mut links)?;
        }
    } else {
        read_slice(bytes, 0, &mut links)?;
    }
    Some(links)
}

fn is_part_of_macos(path: &str) -> bool {
    path.starts_with("/usr/lib/") || path.starts_with("/System/")
}

/// `path` without `.` and `..`, by its text alone.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            other => out.push(other),
        }
    }
    out
}

/// The program folder `@executable_path` means for `file`: the `Contents/MacOS` of the innermost
/// app around it.
fn program_folder(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|dir| dir.extension().is_some_and(|e| e == "app"))
        .map(|app| app.join("Contents/MacOS"))
}

/// Whether the loader finds `library`, asked for by `file`, in `bundle` or in macOS.
fn is_found(bundle: &Path, file: &Path, library: &str, rpaths: &[String]) -> bool {
    if is_part_of_macos(library) {
        return true;
    }
    let place = |text: &str| -> Option<PathBuf> {
        if let Some(rest) = text.strip_prefix("@loader_path") {
            return Some(tidy(&file.parent()?.join(rest.trim_start_matches('/'))));
        }
        let rest = text.strip_prefix("@executable_path")?;
        Some(tidy(&program_folder(file)?.join(rest.trim_start_matches('/'))))
    };
    let inside = |path: PathBuf| path.starts_with(bundle) && path.is_file();
    match library.strip_prefix("@rpath/") {
        Some(name) => rpaths.iter().any(|rpath| {
            // Libraries of macOS itself have no file: they are in the loader's shared cache.
            is_part_of_macos(rpath) || place(rpath).is_some_and(|dir| inside(tidy(&dir.join(name))))
        }),
        None => place(library).is_some_and(inside),
    }
}

/// Every library of the bundle's programs that neither the bundle nor macOS has.
///
/// # Errors
/// One line for each of them, or for a file that cannot be read.
pub fn audit_macos_bundle_links(bundle: &Path) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    for entry in WalkDir::new(bundle).follow_links(false).sort_by_file_name() {
        let Ok(entry) = entry else {
            problems.push(format!("failed walking {}", bundle.display()));
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let file = entry.path();
        let shown = file.strip_prefix(bundle).unwrap_or(file).display();
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                problems.push(format!("read {shown}: {error}"));
                continue;
            }
        };
        let Some(links) = read_macho_links(&bytes) else { continue };
        for library in links.libraries.iter().filter(|name| !is_found(bundle, file, name, &links.rpaths)) {
            problems.push(format!("{shown} loads {library}, which is neither in the bundle nor part of macOS"));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{LC_LOAD_DYLIB, LC_RPATH, MACHO_64, audit_macos_bundle_links, read_macho_links};

    fn program(commands: &[(u32, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (kind, text) in commands {
            let name_at: u32 = if *kind == LC_RPATH { 12 } else { 24 };
            let length = (name_at as usize + text.len() + 1).next_multiple_of(8);
            let mut command = Vec::new();
            command.extend(kind.to_le_bytes());
            command.extend(u32::try_from(length).unwrap().to_le_bytes());
            command.extend(name_at.to_le_bytes());
            command.resize(name_at as usize, 0);
            command.extend(text.as_bytes());
            command.resize(length, 0);
            body.extend(command);
        }
        let mut out = MACHO_64.to_le_bytes().to_vec();
        out.extend(0x0100_000cu32.to_le_bytes());
        out.extend([0; 8]);
        out.extend(u32::try_from(commands.len()).unwrap().to_le_bytes());
        out.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
        out.extend([0; 8]);
        out.extend(body);
        out
    }

    fn put(bundle: &Path, name: &str, bytes: &[u8]) {
        let file = bundle.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }

    #[test]
    fn a_library_only_the_build_mac_has_is_named_with_the_program_that_loads_it() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Aiden Agent.app");
        put(
            &app,
            "Contents/MacOS/aiden-desktop",
            &program(&[
                (LC_LOAD_DYLIB, "/usr/lib/libSystem.B.dylib"),
                (LC_LOAD_DYLIB, "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit"),
                (LC_LOAD_DYLIB, "@executable_path/../Resources/speech/libone.dylib"),
            ]),
        );
        put(
            &app,
            "Contents/Resources/speech/libone.dylib",
            &program(&[(LC_LOAD_DYLIB, "@rpath/libtwo.dylib"), (LC_RPATH, "@loader_path")]),
        );
        put(&app, "Contents/Resources/speech/libtwo.dylib", &program(&[(LC_LOAD_DYLIB, "@loader_path/libone.dylib")]));
        put(&app, "Contents/Resources/readme.txt", b"no program");
        audit_macos_bundle_links(&app).unwrap();

        let engine = "Contents/Frameworks/Engine.app/Contents/MacOS/engine Helper (GPU)";
        put(
            &app,
            engine,
            &program(&[
                (LC_LOAD_DYLIB, "/opt/homebrew/lib/libssl.3.dylib"),
                (LC_LOAD_DYLIB, "@rpath/libtwo.dylib"),
                (LC_RPATH, "/opt/builder/target/release"),
            ]),
        );
        let problems = audit_macos_bundle_links(&app).unwrap_err();
        let missing = "which is neither in the bundle nor part of macOS";
        assert_eq!(
            problems,
            [
                format!("{engine} loads /opt/homebrew/lib/libssl.3.dylib, {missing}"),
                format!("{engine} loads @rpath/libtwo.dylib, {missing}"),
            ]
        );
    }

    #[test]
    fn both_halves_of_a_universal_program_are_read() {
        let arm = program(&[(LC_LOAD_DYLIB, "/usr/lib/a.dylib")]);
        let intel = program(&[(LC_LOAD_DYLIB, "/opt/homebrew/b.dylib")]);
        let mut fat = 0xcafe_babeu32.to_be_bytes().to_vec();
        fat.extend(2u32.to_be_bytes());
        let first = 8 + 2 * 20;
        for (at, half) in [(first, &arm), (first + arm.len(), &intel)] {
            fat.extend([0; 8]);
            fat.extend(u32::try_from(at).unwrap().to_be_bytes());
            fat.extend(u32::try_from(half.len()).unwrap().to_be_bytes());
            fat.extend([0; 4]);
        }
        fat.extend(&arm);
        fat.extend(&intel);
        assert_eq!(read_macho_links(&fat).unwrap().libraries, ["/usr/lib/a.dylib", "/opt/homebrew/b.dylib"]);
        assert_eq!(read_macho_links(b"\x7fELF not a Mach-O file"), None);
    }
}
