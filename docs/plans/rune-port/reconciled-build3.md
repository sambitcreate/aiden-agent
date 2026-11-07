# Reconciled Mac prototype build 3

November 6, 2026. Aiden Rune version 0.2.0 build 3 is installed at `~/Applications/Aiden Rune.app` and left open at host selection with its local server stopped. Built source is clean commit `45534bc4fcf4afcc75a9b1e034b251ac5bbe2eab`, incorporating frozen Aiden main `f7dc35c01`, reviewed host adapters, fresh offline inventory handling and stored-certificate validation. This replaces the previous installed e917 build while preserving it as a backup.

The current prototype keeps its existing text-chat, model selection, streaming, basic approvals, Stop, workspace and provider setup scope. Questionnaire controls and their host/transport/controller integration are under development in isolated lanes and are excluded from this artifact.

## Artifact and validation

The [verification summary](evidence/reconciled-build3/verification-summary.json) records the ZIP, hashes, backup path, accepted tests and review. Full per-file receipt and extracted ZIP remain under `packages/rune-macos/dist/reconciled-45534bc4/`. The archive is `packages/rune-macos/dist/Aiden-Rune-0.2.0-build3-45534bc4-macos-arm64.zip`, 61,116,331 bytes, SHA-256 `305768cb03891d43a4846b3c73713b78a87cfabc36868112ec0449931b1b49a0`.

All 1,739 files match the staged, installed and extracted apps. Strict signatures and arm64 architecture pass; the app is ad hoc signed and retains Node's original vendor signature and entitlements. Offline notices cover 336 Rust and 191 npm packages.

The exact packaged binary passed six HTTPS fixture scenarios and 16 headless renders. Its relocated bundled host passed offline readiness, strict TLS, credential checks, loopback-only listeners and parent-EOF shutdown. CUA observed the installed app's Start, Running, Stop and Stopped states, then returned it to host selection. No credentials or provider inference were used. Source acceptance includes canonical CLI 260 passed, zero failed, three macOS PTY skips; integrated Rust/policy/Python tests, typechecks and transport checks also passed.

Fresh independent GPT-6.1 Sol high artifact review found no actionable issues. It independently verified all 1,739 app files and ZIP app-file entries, 748 directory modes, signatures, 17 native Mach-O sections, 319 packaged host files, lock/pin provenance and 820 package notice hashes. The review checked every archive path for safety and uniqueness, and compared app-file bytes and modes. It excluded `__MACOSX` metadata content from that comparison. It checked retained execution receipts and did not rerun the app or independently reproduce the build.

## Remaining acceptance

Earlier intermittent fresh-profile TLS failures remain retained, and their cause is unproven. The deterministic stored wrong-issuer correction and richer failure diagnostics are separately verified. Hosted CI, notarization, real provider/device acceptance, all backend outcomes and 95% UI fidelity remain open. This local prototype acceptance does not close those gates.
