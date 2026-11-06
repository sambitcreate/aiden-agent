# Rune integration

- Explicitly naming the tracked `.memory/rune-port.md` in `git add` emitted the parent ignore warning, although the tracked change was staged and committed. Verify with `git show --stat` and `git ls-files`; use `git add -u` for future tracked memory updates.
- Rune has an explicit local test command, but the frozen baseline hosted workflow/CI registry does not invoke it. Keep local results separate from CI coverage; add the hosted gate during coordinated baseline reconciliation before PR readiness.
- Platform inventory regeneration spawns Git per source file and was slow enough to delay integrated review. The lane already verified reproducibility; batch Git blob reads in a future focused change before repeating broad inventories.

- Fresh UI integration review found `.max_h(180)` overriding Rune auto_grow's seven-line147px cap. Existing green long-draft tests asserted Send reachability but omitted editor-height bounds. UI owns correction and an independent height assertion; staged artifact withheld until reviewed fix.

- Native AX read immediately after successful Cmd-Q reports procNotFound; verify process absence rather than treating it as a failed quit. No aiden-rune process remained before installation.
- Full artifact receipt contains1726hashes and truncates tool output. Summarize selected fields and compare hashes programmatically; retain the complete manifest on disk.
