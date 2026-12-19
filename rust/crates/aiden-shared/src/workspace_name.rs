//! `workspaceDisplayName` (`renderer/lib/workspace-path-display.ts`).

/// A stable, path-free name for the workspace `id`: its own name, with the tail of its id when
/// another of `workspaces` (`(id, name)` pairs) has the same one. Search and order never change it.
#[must_use]
pub fn workspace_display_name<'a>(
    id: &str,
    name: &str,
    workspaces: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> String {
    let lower = name.to_lowercase();
    let peers: Vec<&str> = workspaces
        .into_iter()
        .filter(|(peer, named)| *peer != id && named.to_lowercase() == lower)
        .map(|p| p.0)
        .collect();
    if peers.is_empty() {
        return name.to_owned();
    }
    let mut length = id.chars().count().min(4);
    while length < id.chars().count() && peers.iter().any(|peer| tail(peer, length) == tail(id, length)) {
        length += 1;
    }
    format!("{name} · {}", tail(id, length))
}

fn tail(id: &str, length: usize) -> &str {
    let skip = id.chars().count().saturating_sub(length);
    id.char_indices().nth(skip).map_or("", |(at, _)| &id[at..])
}
