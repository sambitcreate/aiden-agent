# Rune focus delivery preparation

- Rune's unit/integration sources embed23 external test inputs despite its self-contained production assets. Preserved only those immutable fixtures, not the whole SDK workspace.
- The 834-file projection count excludes its361,710-byte provenance record; actual output has835 files. Keep payload and total counts distinct.
- First Python suite attempt hit read-only permissions on a private Git loose-object corruption fixture. Changed only that fixture object's mode, then verified real content/OID mismatch rejection; final20/20 passed.
- A locally generated lock cannot be assumed to preserve type identity. Offline baseline/patched/final-locked metadata proved one Rune/one Git781Motion and identical339 normalized feature/edge nodes; only Rune's lock source line changed.
- No empty `[workspace]` was needed for either ordinary consumer metadata or direct standalone Rune no-deps metadata. Kept the manifest transform smaller.

- Fresh review found `.git` source spelling could publish inside the real checkout. Reproduced3 cases/4 failures, including separate-metadata linked worktrees. Restricted input to canonical non-bare worktree roots and protected actual Git metadata/common dirs. Source snapshots unchanged on rejection; finalauthor23/23 and independent23/23 passed. Canonical output pins unchanged.
