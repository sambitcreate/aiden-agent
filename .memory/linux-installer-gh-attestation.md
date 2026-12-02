# Linux installer: gh attestation preflight and identity flags (2026-10-04)

A first real install of v0.52.0 on Ubuntu 26.04 failed with `unknown command "attestation" for "gh"`. Two separate defects in `install.sh`:

- Ubuntu's archive `gh` is 2.46.0. `gh attestation` arrived in 2.49 and the `--source-ref`, `--source-digest`, and `--signer-digest` flags in 2.68. The installer now probes `gh attestation verify --help` for `--signer-digest` and fails with an upgrade message instead of leaking gh's usage text.
- Real gh treats `--cert-identity`, `--cert-identity-regex`, `--signer-repo`, and `--signer-workflow` as mutually exclusive, so the previous command could not pass on any gh version. The installer and `docs/releasing.md` keep only the exact `--cert-identity` SAN (`release.yml@refs/heads/main`), which is stricter than the two dropped flags.

The fake `gh` in `scripts/install.test.mjs` never enforced either rule, which is why CI stayed green. It now models an outdated gh (`ghVersion: "2.46.0"`) and rejects combined identity flags. Accepted against the real v0.52.0 amd64 `.deb` with gh 2.102.0: verification passes, and a wrong `--expected-commit` is rejected.

## AppImage updater (2026-10-29)

An in-app gh attestation check for AppImage updates was built in PR #614 and dropped by the owner (most AppImage users lack gh and would stop updating). In-app AppImage updates keep the feed SHA-512 check; publisher verification stays in install.sh and the manual command. See docs/distribution-hardening.md.

## Full 16-deliverable SLSA provenance and macOS installer enforcement (2026-11-28)

- `release.yml` now sets top-level `contents: read`; `jobs.release` (`macos-26`) attests `*.dmg`, `*.zip`, and `latest-mac.yml`, `jobs.linux-release` attests the 8 Linux packages and feeds, and `jobs.publish` (the only job with `contents: write`) splits `scripts/publish-github-release.sh` into `--prepare` and `--publish` so `install.sh` and `SHA256SUMS` are attested before `gh release create`. `Aiden-Agent-Beta-arm64.dmg` is asserted byte-identical to `Aiden-Agent-Beta-<version>-arm64.dmg` in `--prepare` and shares its `macos-26` attestation by SHA-256 digest (14/14 release assets covered).
- `server-bundle.yml` (`jobs.bundle`) generates `SHA256SUMS` for `*.tgz`, attests both on `refs/heads/main`, and uploads both in `aiden-server-keyed-linux-x64-<sha>-<run_id>-<run_attempt>`; `ci.yml` (`jobs.android`) generates basename-relative `app-debug.apk.sha256` from inside `app/build/outputs/apk/debug`, attests `app-debug.apk` and `app-debug.apk.sha256` on `push` to `refs/heads/main`, and uploads `aiden-on-the-go-debug-apk-<sha>-<run_id>-<run_attempt>` so `sha256sum --check app-debug.apk.sha256` works directly at the extracted artifact root (16/16 deliverables covered).
- `install.sh` enforces full SLSA v1 provenance (`gh` 2.68+ with OS-specific install/upgrade hints, verifying both `SHA256SUMS` and the selected archive before mounting any DMG or installing a package) for all releases strictly after `v0.70.0` (`0.70.1+` / `0.71.0+`). For pre-provenance releases through `v0.70.0` (including while `v0.70.0` remains `latest` on GitHub), Linux still requires `gh` 2.68+ and verifies package provenance (skipping unattested `SHA256SUMS`), while macOS verifies `SHA256SUMS` checksums plus Apple `codesign`/Gatekeeper and fails closed if `--expected-commit` is passed.
