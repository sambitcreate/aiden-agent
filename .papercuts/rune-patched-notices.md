# Rune patched-source notices

2026-11-06. The notices generator coupled Cargo/rustc acquisition to all notice rendering, so a path-source fixture could not exercise output without the full local dependency graph. Extracted `generate_notices` accepts resolved metadata and toolchain facts; the CLI keeps its locked/offline command path. Tests use disposable trees and cannot invoke commands.
