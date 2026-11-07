# Native question transport

- 2026-11-06: Initial broad source read truncated useful contracts. Switched to bounded symbol/line reads.
- 2026-11-06: zsh rejects unmatched guessed source globs before ripgrep runs. Use `rg --files` to discover paths first.
- 2026-11-06: Run questions have no GET question route. They come from run SSE payloads; use a local run-bound parser instead of inventing a wire endpoint.
- 2026-11-06: Initial narrow compile caught Rust slice-versus-array comparisons in date guards before tests ran. Compare byte slices explicitly and rerun only the focused question tests.
- 2026-11-06: reqwest defines a default protocol-NACK retry policy. The locked build omits HTTP/2, so this was not reproduced as a runtime bug. Explicitly disable retries in the shared HTTPS builder to make the one-attempt contract independent of future feature changes.
