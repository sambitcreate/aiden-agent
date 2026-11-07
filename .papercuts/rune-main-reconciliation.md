# Frozen main reconciliation

- Seven expected conflicts cover docs, test registries, Bot initialization and serve startup. Preserve both runtime ownership barriers and private-channel isolation; a textual union alone is insufficient for serve.ts.
- Root npm11.20 installed1053locked packages but warned about unapproved dependency install scripts. Root postinstall completed. Verify native/helper build outputs explicitly; do not change global npm security settings or share another worktree's node_modules.
- Rust1.99.1 is the locally verified toolchain and its official manifest resolves successfully; hosted native checks are pinned to that version. Hosted execution remains pending until publication.
- The first new CI classification test assumed a nested areas object; the public classifier returns the flat decision map. Corrected the test call shape without changing the expected gate-selection invariant.
- Initial direct CLI suite invocation used repository-root cwd; one existing service fixture resolves tests/fixtures relative to package cwd and failed MODULE_NOT_FOUND. Repeat the canonical package-directory suite once; this is a command-scope error, not a flaky test or production fix.

- Canonical CLI run found two additional failures: Bot reply deadline and startup CERT_SIGNATURE_FAILURE. Earlier wrong-cwd run passed both. Investigate causes before acceptance; no raised timeouts or weakened TLS.
- Frozen upstream includes a trailing blank line in schedule-consent.test.mjs, reported by cached diff-check. Kept upstream bytes; root changes pass diff-check.

- One focused rerun passed both CLI failures; they remain intermittent failures. Retained synthetic Bot SQLite state shows reply preparation exceeded the existing budget. TLS fixture cleanup discarded certificates needed for diagnosis.
- Broad merge-status/source output truncated during review; bounded reads resolved it. A review rg glob needed shell quoting and one guessed path did not exist; narrowed file discovery corrected both.

- Combining accepted UI audit documentation with the platform candidate produced two documentation conflicts. Preserved both status histories and the complete upstream plan inventory; no production files conflicted.

- Two guessed evidence-script/document filenames did not exist. Used tracked file discovery and commit file lists to locate the actual receipts; no files were changed by those reads.
