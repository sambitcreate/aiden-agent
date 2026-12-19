//! `main/services/scratch-workspace.ts`: a private folder with a readable three-word name, for a
//! scratch project (`~/aiden`) or a No workspace chat (`<userData>/chat-folders`).

use std::path::{Path, PathBuf};

const LEADS: [&str; 12] =
    ["day", "calm", "kind", "blue", "fair", "keen", "mild", "neat", "bold", "cozy", "warm", "cool"];
const NOUNS: [&str; 12] =
    ["game", "code", "bird", "dune", "fern", "moon", "star", "tree", "wave", "path", "pond", "rain"];
const VERBS: [&str; 12] =
    ["run", "make", "grow", "roam", "sail", "spin", "jump", "play", "read", "draw", "hike", "glow"];
const MAX_ATTEMPTS: usize = 64;

/// A created folder and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchDirectory {
    pub name: String,
    pub folder_path: PathBuf,
}

/// A name whose words are each three or four letters. `random_index(n)` picks one of `n`.
pub fn generate_scratch_workspace_name(random_index: &mut dyn FnMut(usize) -> usize) -> String {
    let mut pick = |words: &[&'static str]| words[random_index(words.len()) % words.len()];
    format!("{}-{}-{}", pick(&LEADS), pick(&NOUNS), pick(&VERBS))
}

/// Picks words from fresh ids.
pub fn random_index_from(ids: &dyn aiden_core::IdSource) -> impl FnMut(usize) -> usize {
    let seed = ids.uuid();
    let mut turn = 0_u64;
    move |max| {
        turn += 1;
        let bytes = aiden_fs::sha256::sha256(format!("{seed}:{turn}").as_bytes());
        usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) % max.max(1)
    }
}

fn private_directory(path: &Path, recursive: bool) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Makes a new private folder under `root` without reusing an existing name.
pub fn create_scratch_workspace_directory(
    root: &Path,
    random_index: &mut dyn FnMut(usize) -> usize,
) -> Result<ScratchDirectory, String> {
    private_directory(root, true).map_err(|error| error.to_string())?;
    for _ in 0..MAX_ATTEMPTS {
        let name = generate_scratch_workspace_name(random_index);
        let folder_path = root.join(&name);
        match private_directory(&folder_path, false) {
            Ok(()) => return Ok(ScratchDirectory { name, folder_path }),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not create a unique scratch workspace. Try again.".to_owned())
}
