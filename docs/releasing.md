# Releases and automatic updates

Aiden publishes its source, signed release binaries, and updater metadata from
the public `sambitcreate/aiden-agent` repository so website visitors and
installed apps can download GitHub Release assets without a GitHub credential.

The locked electron-builder 26.15.3 signing implementation receives a guarded
postinstall backport of [upstream #10101](https://github.com/electron-userland/electron-builder/pull/10101).
It uses the temporary keychain password for partition access while retaining
each certificate password for import. The stable v26 packages inspected during
the 0.38.1 release still lacked this fix. Remove the backport only after an
explicit builder upgrade includes it; the branding suite checks both password
paths, idempotence, and rejection of unexpected source/version changes.

## Model catalog refreshes

`resources/model-capabilities.json` is the packaged, immutable models.dev snapshot used for
runtime limits and request admission. `npm run dist`, `npm run dist:linux`, `release.yml`,
`linux-installers.yml`, and `server-bundle.yml` validate and package this committed snapshot
offline without contacting models.dev, so every attested desktop and server deliverable built from
the same `main` commit embeds the exact same compact catalog digest. There is no post-merge catalog
workflow: the bot that refreshed the tracked snapshot after every push to `main` was removed on
2026-10-27, so the checked-in file changes only when someone runs `npm run models:refresh` (which
retries transient errors and preserves curated overrides) and commits the result through a normal
pull request. A failed fetch leaves the known-good snapshot untouched.

The live app contacts models.dev only when a user chooses **Update model catalogs** in Settings →
Providers → Advanced. That foreground request uses the fixed anonymous endpoint and writes a validated,
same-app-version, device-local display cache. It cannot add selectable models or alter routing,
context windows, output limits, or active turns. Provider inventory remains a separate Pi/provider
authority. Ordinary model reads and application startup remain offline.

### Built-in model lists

The models each built-in provider offers come from the pinned Pi catalog, plus a live overlay the app
reads from pi.dev (`https://pi.dev/api/models/providers/<id>`, no credentials). The app revalidates
that overlay at launch and then checks hourly while the main window stays open, refreshing only
lists older than 4 hours (a check with every list fresh stays local). A model a provider releases between Aiden releases therefore appears without
a restart, and it starts shown even after an earlier **Hide all** for that provider.

`npm run models:check` compares each provider's pinned list with pi.dev's live list and prints the
models missing from Aiden (and, folded away, built-in models pi.dev no longer lists). The release
workflow runs it before building, puts the table in the job summary and raises one warning per
provider that is behind. It is advisory and never blocks a release: the fix is a Pi upgrade, which
goes through its own pull request and replay evaluation. It contacts only pi.dev, never models.dev.

## Release behavior

- `.github/workflows/ci.yml` verifies pull requests and pushes on GitHub-hosted `macos-26` and `ubuntu-24.04` runners (see [continuous integration](ci.md)).
- `.github/workflows/release.yml` is considered enabled only when the source repository variable
  `RELEASES_ENABLED` is exactly `true`.
- A release uses the complete stable SemVer (`MAJOR.MINOR.PATCH`) declared in `package.json`
  exactly. For example, `0.35.0` publishes only as `v0.35.0`; workflow run numbers never become
  application versions. Prerelease-suffixed versions are rejected at preflight because the
  updater and installer channels consume `releases/latest` and the Linux packages support only
  stable versions; the publisher also never grants such a version the `latest` pointer.
- If the exact declared tag already exists, an enabled push to `main` completes the release job as
  a green no-op. Publishing another build requires an explicit reviewed version change in both
  `package.json` and `package-lock.json`.
- The release workflow runs the full TypeScript, E2E TypeScript, formatting, lint, diagnostics,
  release-consumer, and model-catalog checks once on `ubuntu-24.04` (`release-static`, with
  cached `.tsbuildinfo` and `.eslintcache`) in parallel with `macos-build`, unit tests, Swift
  tests, and `linux-release`, while keeping macOS-only `test:branding` on `macos-26`
  (`macos-e2e-diagnostics`). All of those gates must pass before `release` prepares signing
  material.
- GitHub-hosted macOS VMs do not enforce Aiden's live kernel launch constraint. CI still verifies
  its exact pinned requirement bytes and the other 39 broker tests; the two live enforcement
  checks remain mandatory on a physical Mac during packaged acceptance.
- `npm run dist` vendors pinned helpers and Generative UI libraries concurrently, packages the
  committed model catalog snapshot offline, builds the app and native helpers (or reuses the
  verified `macos-build` renderer and native outputs when invoked with `--reuse-build` /
  `AIDEN_REUSE_DESKTOP_BUILD=1`, always rebuilding the keyed Electron main/preload production
  bundles), signs with Developer ID, notarizes, staples, and verifies the app, DMG, and ZIP
  concurrently.
- Before publication, the signed app must launch from a disposable profile whose committed
  V1-to-V2 subagent migration has identical source bytes but a deliberately stale native file
  generation. This covers the APFS device-identifier churn observed after a reboot.
- Automatic-update builds also generate `latest-mac.yml`. macOS archive names are restricted to
  stable GitHub-safe characters, and release verification requires the manifest URL and path to
  equal the exact ZIP basename. Verification also recomputes the ZIP's SHA-512 digest and requires
  both the current file entry and legacy top-level manifest field to match it. The workflow
  publishes that file and the exact verified versioned DMG/ZIP pair together, plus `SHA256SUMS`,
  in one public GitHub release in this repository. The workflow also uploads a byte-identical
  `Aiden-Agent-Beta-arm64.dmg` alias so the website can use GitHub's stable
  `releases/latest/download` URL without a per-release source edit. Each release includes
  GitHub-generated notes for changes since the previous release. When the version-bump pull
  request adds `docs/release-notes/v<version>.md`, the publisher places that reviewed text
  between the Beta line and the generated notes (see [release notes](release-notes/README.md)). The DMGs are website and
  Homebrew downloads; the ZIP and YAML are the updater payload.
- Release-related pull requests run the separate release-consumer contract workflow. It verifies
  the versioned DMG name against `sambitcreate/homebrew-tap`, verifies the deployed website points
  at the stable alias, confirms that alias resolves to a non-empty public DMG, and requires the
  historical `download.chatwithaiden.com/Aiden-Agent-Beta.dmg` URL to return a non-cacheable HTTP
  307 redirect to the same alias. The redirect Worker lives in `website/cloudflare/download-redirect/`; its
  underlying R2 object is a manual rollback fallback if the Worker route is disabled. The release job repeats this check before spending
  signing/notarization resources. If the artifact contract must change, update and deploy the
  consumers first, then change Aiden's release configuration.
- Aiden checks shortly after launch and every six hours. It owns and observes one full-package
  download of a newer signed update rather than using differential updates because the release
  set does not publish separate blockmaps; macOS workflow staging likewise uploads only the
  published `*.dmg`, `*.zip`, and `latest-mac.yml` files (excluding `*.zip.blockmap` and the
  unpacked `.app` bundle), and archives crash-symbolication source maps
  (`symbols-macos-<run_id>-<run_attempt>`) only after both signed packaged acceptance checks pass.
  Settings → About and the chat sidebar expose bounded progress, failure,
  retry, and ready states. A two-minute no-progress stall is cancelled and retried with bounded
  backoff. Installation starts only after the package and macOS updater handoff are ready, and
  never interrupts an open workspace or bypasses the existing quit barriers.
- A failed or rerun job refuses to overwrite an existing published tag or a draft targeting
  another commit. Preflight checks both Git tags and GitHub Release drafts before spending builder
  runners: a published tag completes as a green no-op, a draft targeting another commit fails
  preflight immediately, and an unpublished draft owned by the same commit is recovered
  automatically on rerun (`--prepare` tolerates an owned draft; `--publish` re-uploads the verified
  assets with `--clobber` without manual draft deletion). A same-commit draft is adopted wholesale:
  its existing title and notes are preserved and any extra assets it carries are not removed.
  Staged workflow artifacts
  (`release-macos-<run_id>-<run_attempt>` and `release-linux-<arch>-<run_id>-<run_attempt>`) and
  symbol maps are scoped to the workflow run and attempt, and `publish` binds the macOS producer's
  `artifact-name` output and stages each Linux architecture's newest attempt so partial and full
  reruns never collide on immutable v4 artifact names. Publication promotes a release to GitHub's
  `latest` pointer only when no prior stable release exists, or when its SemVer is greater than or
  equal to the current `latest` release (falling back to the highest published stable release when
  no latest pointer is set); older maintenance releases publish with `--latest=false` so
  `releases/latest` is not downgraded (and the publisher never grants a prerelease-suffixed
  version the pointer). If the current `latest` release tag is not SemVer, publication fails closed
  after draft verification until that release is corrected or replaced, after which the owned draft
  can be published on rerun. Pushing workflow hotfixes to `.github/workflows/release.yml` on `main`
  triggers the release workflow (staying a green no-op when the declared tag already exists); a
  same-version draft pinning an earlier commit turns any subsequent `main` push, including a
  workflow hotfix, into a red preflight until the draft is removed or the version is bumped. Never
  manufacture a version from a workflow run number.

Local `npm run dist` builds do not embed a feed or perform automatic update checks. The release
workflow opts in with `AIDEN_ENABLE_AUTO_UPDATES=1`.

<a id="linux-package-provenance"></a>

## Release artifact provenance

Every release build and publication job attests its verified artifacts using the
pinned official [`actions/attest`](https://github.com/actions/attest) action
(`1e69f48acb82d1966a394da916b4c1698aa569d6`). Attestation runs only for a new
declared release from `refs/heads/main`, after platform build, signing,
notarization, migration, diagnostics, or GUI smoke gates pass, and before staging
or release creation. Manual dispatches from other refs are skipped; the dependent
publication job cannot publish a release through that path. The action generates
SLSA v1 build provenance using GitHub's OIDC identity and uploads it to the
repository's attestation API with `create-storage-record: false` and
`push-to-registry: false`, adding no separately managed signing key.

Across the three packaging and publishing `release.yml` jobs (`release`, `linux-release`, and `publish`), all 14 GitHub Release assets carry SLSA v1
provenance:

- **`release` (`macos-26`)**: attests `Aiden-Agent-Beta-<version>-arm64.dmg`,
  `Aiden-Agent-<version>-arm64-mac.zip`, and `latest-mac.yml` after packaged
  diagnostics pass, and stages only those three globs. During publication prep,
  `scripts/publish-github-release.sh --prepare` copies the versioned DMG to
  `Aiden-Agent-Beta-arm64.dmg` and asserts identical SHA-256 digests; because
  GitHub Attestations index subjects by SHA-256 digest, both DMGs authenticate
  against the `macos-26` builder attestation.
- **`linux-release` (`ubuntu-24.04` and `ubuntu-24.04-arm`)**: attests
  `Aiden-Agent-<version>-{x86_64,arm64}-linux.AppImage`,
  `Aiden-Agent-<version>-{amd64,arm64}-linux.deb`,
  `Aiden-Agent-<version>-{x86_64,aarch64}-linux.rpm`, `latest-linux.yml`, and
  `latest-linux-arm64.yml` after package and GUI smoke checks, and stages those
  exact globs.
- **`publish` (`ubuntu-24.04`)**: runs `publish-github-release.sh --prepare` to
  stage the reviewed repository-root `install.sh` and `SHA256SUMS` (covering the
  other 13 release files), attests `install.sh` and `SHA256SUMS`, and only then
  invokes `publish-github-release.sh --publish` to create or recover the draft and publish it.

`install.sh` selects exact versioned GitHub Release artifacts (never Actions
artifacts from the standalone manual `linux-installers.yml` workflow, which is
for testing unpromoted builds and has no release-publication permission). For
releases after `v0.70.0` (`0.70.1+` / `0.71.0+`), `install.sh` requires `gh`
2.68 or newer on both macOS and Linux and fails closed unless both `SHA256SUMS`
and the selected archive pass SLSA v1 provenance verification before mounting
any DMG (`diskutil image attach`, followed by `codesign` and `spctl`) or
installing a Linux package. Releases through `v0.70.0` predate macOS DMG and
`SHA256SUMS` attestations: when installing `v0.70.0` or earlier (whether
resolved from `latest` during rollout or requested via `--version`), Linux
still requires `gh` 2.68+ and verifies the package's SLSA provenance (skipping
only the unattested `SHA256SUMS`), while macOS verifies `SHA256SUMS` checksums
plus Apple `codesign`, Gatekeeper (`spctl`), bundle metadata, and architecture
and fails closed if `--expected-commit` is requested. Non-release workflow
deliverables use the same pinned action under their own workflow identities:
`aiden-server-keyed-{linux-x64,linux-arm64,darwin-arm64}-<sha>-<run_id>-<run_attempt>`
(`aiden-cli-<version>.tgz` with bundled runtime dependencies and `SHA256SUMS`,
built on manual dispatch and main-branch release version pushes and verified in
isolation before attestation) against `server-bundle.yml@refs/heads/main` (see
[`packages/cli/README.md`](../packages/cli/README.md)) and main-branch
`aiden-on-the-go-debug-apk-<sha>-<run_id>-<run_attempt>` (`app-debug.apk` and
`app-debug.apk.sha256`) against `ci.yml@refs/heads/main` (see
[`docs/development.md`](development.md)), covering all 16 distribution
deliverables.

For a release produced by this workflow, independently select the approved
40-character source commit from the reviewed release record. Verify `SHA256SUMS`
and each downloaded release asset (`*.dmg`, `*.zip`, `latest-mac.yml`,
`*.AppImage`, `*.deb`, `*.rpm`, `latest-linux*.yml`, or `install.sh`) with a
trusted, current GitHub CLI (`2.68+`). Use absolute paths and substitute the
approved commit for the placeholder; do not take the expected commit from the
unverified bundle or package:

```sh
approved_commit=REPLACE_WITH_APPROVED_40_CHARACTER_COMMIT
checksums=/absolute/path/to/SHA256SUMS
artifact=/absolute/path/to/Aiden-Agent-Beta-arm64.dmg
for subject in "$checksums" "$artifact"; do
  gh attestation verify "$subject" \
    --hostname github.com \
    --repo sambitcreate/aiden-agent \
    --cert-identity https://github.com/sambitcreate/aiden-agent/.github/workflows/release.yml@refs/heads/main \
    --cert-oidc-issuer https://token.actions.githubusercontent.com \
    --source-ref refs/heads/main \
    --source-digest "$approved_commit" \
    --signer-digest "$approved_commit" \
    --deny-self-hosted-runners \
    --predicate-type https://slsa.dev/provenance/v1 \
    --format json
done
```

Require successful verification before trusting the downloaded bytes. A checksum
alone is not publisher authentication. Existing releases without these attestations
will not pass this policy. Verification may access GitHub and Sigstore trust data;
this is an explicit operator action, not app startup or background traffic. See
[GitHub CLI verification policy](https://cli.github.com/manual/gh_attestation_verify).

This authenticates a build's artifact digest and workflow identity. It does not
establish a root-managed immutable installation, authenticate a live process, prevent
rollback to an otherwise approved old build, or enable Linux Computer Use. Positive
release acceptance still requires a future approved main release: verify the exact
packages and feeds, then confirm that modified bytes, a wrong source commit, and
an attestation from a different workflow or ref are rejected. Local workflow tests
cannot substitute for that hosted signing acceptance.

In-app AppImage, `.deb` and `.rpm` updates check only the feed's SHA-512 digest
(plus, for packages, the package name and version); they do not run this
verification (owner decision, October 29, 2026).

## Production renderer CSP and macOS entitlements

- **Production renderer CSP:** Vite's build-only HTML transform strips localhost and `127.0.0.1` script/style origins from every emitted HTML entrypoint. `npm run build` and the macOS/Linux package verifiers (`scripts/verify-renderer-csp.mjs`) verify all 5 shipped entrypoints inside `app.asar`: `main-window.html`, `pill.html`, `quick-chat.html`, `bot-bubbles.html`, and `visual-snapshot.html`. Renderer `file://` loading and `GrantFileProtocolExtraPrivileges` remain unchanged pending [the custom-protocol compatibility plan](plans/renderer-protocol-compatibility-plan.md).
- **macOS entitlements:** The package verifier asserts exact entitlement sets for every executable: main Electron binary (`resources/entitlements.mac.plist`: Apple events, microphone, `allow-jit`, `allow-unsigned-executable-memory`, `disable-library-validation`), the four Electron helpers + CUA-S1 Forms helper (`resources/entitlements.mac.inherit.plist`), the minimal Rust/C helpers, Aiden CUA broker, and bundled `opencode-pty` daemon (`resources/entitlements.computer-use.plist`, empty dictionary), plus upstream byte-pinned `cua-driver` (Apple events + screen capture) and `lume` (virtualization + VM networking). Inspect any bundle with `codesign -d --entitlements :-`.
- **Bundled `opencode-pty` helper (`terminal:vendor`):** macOS (`package`, `dist`) and Linux (`package:linux`, `dist:linux`, CI x64 packaging) vendor the pinned MIT-licensed `opencode-pty` v0.6.1 binary (`scripts/opencode-pty-pins.mjs`, `resources/terminal/opencode-pty-artifact.json`) into `build/native/opencode-pty` before packaging into `Helpers/opencode-pty`. On macOS, `scripts/sign-macos.mjs` verifies exact size, SHA-256, and provenance manifest right before Developer ID signing, `scripts/verify-macos-package.mjs` verifies Aiden's Team ID (`5WP229CBB8`), identifier (`opencode-pty`), and minimal entitlements after signing, and the runtime daemon client enforces the same `-R=` requirement on packaged macOS builds. On Linux, `scripts/verify-linux-package.mjs` verifies ELF arch and exact SHA-256 alongside `ldd` linkage checks. `npm run test:ci-policy` enforces 3-way pin parity across `resources/terminal/opencode-pty-artifact.json`, `scripts/opencode-pty-pins.mjs`, and `main/services/opencode-pty-daemon.ts`.

## A signed app that never opens on macOS 27 beta

On macOS 27 beta, a valid Developer ID app can be held before its first instruction executes.
The visible symptoms are a Dock icon with no window, no new Aiden diagnostic events, a process
sample containing only `_dyld_start`, and `vmmap -summary <pid>` reporting that the process is
`launched-suspended`. `spctl`, strict deep code-sign verification, notarization, and stapling can
all still pass. This is an operating-system launch-policy failure, not an Aiden profile migration;
do not delete `~/Library/Application Support/Aiden Agent` or `~/.aiden` while diagnosing it.

First stop every suspended Aiden and ShipIt process, restart the Mac, and install the newest DMG
after moving the old application bundle aside rather than overwriting it. If newly installed
Electron apps from other vendors also remain at `_dyld_start`, update to a newer macOS 27 beta or
return to the current stable macOS release before judging the Aiden artifact. Keep the old bundle
and `~/Library/Caches/com.sambitcreate.aiden-agent.ShipIt` logs until the replacement launches.
Release acceptance must record this OS boundary separately from the hosted signing, notarization,
package, and disposable-profile gates.

## Physical Mac acceptance on a personal Mac Studio

A spare Mac is not required. For now, keep pull-request CI, release builds, signing,
notarization, and publication on GitHub-hosted runners. Use the personal Mac Studio only to run
the required physical-Mac packaged acceptance checks, then approve publication. Do not install a
persistent GitHub Actions runner inside a personal macOS account merely to automate those checks.

If manual acceptance becomes burdensome, create a separate standard macOS user such as
`aiden-runner` on the same Mac Studio. This is useful separation, but it is not as strong as a
separate or ephemeral machine. The runner account should:

- remain disconnected from iCloud and contain no personal files, browser sessions, SSH keys, or
  GitHub CLI credentials;
- register only with `sambitcreate/aiden-agent` and accept only trusted `main` or manually
  dispatched release/acceptance jobs, never pull-request jobs;
- receive signing and notarization material only for the job, then remove temporary keychains,
  API keys, build output, and the runner workspace whether the job succeeds or fails;
- be logged into its own desktop session only when packaged UI checks require Accessibility or
  Screen Recording permission, with those grants limited to the exact signed Aiden helper; and
- stay updated and be unregistered or offline whenever it is not needed.

GitHub recommends ephemeral self-hosted runners over persistent ones because persistent hosts
retain job state. Environment approvals delay secret access but do not isolate a self-hosted
machine. See GitHub's [self-hosted runner reference](https://docs.github.com/en/actions/reference/runners/self-hosted-runners)
and [secure-use guidance](https://docs.github.com/en/actions/reference/security/secure-use).

## GitHub release environment setup

1. Maintain the `release` environment in `sambitcreate/aiden-agent`, restricted to `main`, with all signing/notarization material scoped to this environment.
2. Required environment secrets:

   | Secret                       | Value                                                               |
   | ---------------------------- | ------------------------------------------------------------------- |
   | `APPLE_API_KEY_ID`           | App Store Connect API key ID                                        |
   | `APPLE_API_ISSUER`           | App Store Connect issuer UUID                                       |
   | `APPLE_API_KEY_P8`           | Complete private `.p8` key contents                                 |
   | `MACOS_CERTIFICATE_P12`      | Base64-encoded Developer ID Application certificate and private key |
   | `MACOS_CERTIFICATE_PASSWORD` | Password used when exporting that `.p12`                            |
   | `AIDEN_POSTHOG_PROJECT_KEY`  | PostHog project key; the release checks the built app carries it    |

3. `RELEASES_ENABLED=true` enables automatic releases on `main`. The workflow uses its scoped `GITHUB_TOKEN` with top-level `contents: read`; `prepare` elevates only its own job to `contents: write` so its preflight can read unpublished draft releases (it runs no build or secret-bearing steps and gates every builder), `release` and `linux-release` grant only `contents: read`, `id-token: write`, and `attestations: write`, while `publish` is granted `contents: write` alongside `id-token: write` and `attestations: write`. No separate release-repository token exists.
4. Trigger `Release desktop` manually from `main` or push a version-bumped commit to `main`, then verify the installed app downloads and applies the update via **Update and Restart**.

Each Aiden beta is a normal published GitHub Release, rather than GitHub's `pre-release` state.
The updater intentionally uses GitHub's `releases/latest/download` endpoint and the app rejects
pre-release updates. The release notes visibly identify the Beta channel.

Never place an Apple private key, certificate password, or notarization credential in
`package.json`, workflow logs, or an application resource.

## Version-line changes

For every planned release, change the complete version in `package.json` and `package-lock.json`
(for example, `0.35.0` to `0.35.1`, or `0.35.0` to `0.36.0`), and update `pkgver` in
[`packaging/aur/aiden-agent-bin/PKGBUILD`](../packaging/aur/aiden-agent-bin/PKGBUILD) to match.
The next eligible workflow run uses that exact version. Do not lower the version or reuse a
published tag.

## Publishing the AUR `aiden-agent-bin` update

After `Release desktop` publishes `v<version>` on GitHub Releases:

1. Verify SLSA v1 provenance on `SHA256SUMS`, `Aiden-Agent-<version>-amd64-linux.deb`, and
   `Aiden-Agent-<version>-arm64-linux.deb` using the command in
   [Release artifact provenance](#linux-package-provenance).
2. Update `pkgver`, reset `pkgrel=1`, and copy the verified SHA-256 digests from `SHA256SUMS` into
   `sha256sums_x86_64` and `sha256sums_aarch64` in the AUR `aiden-agent-bin` repository (never push
   `'SKIP'` to AUR).
3. Validate the updated `PKGBUILD` with
   `node scripts/verify-aur-pkgbuild.mjs /path/to/aiden-agent-bin/PKGBUILD --require-checksums`.
4. Regenerate `.SRCINFO` on Arch Linux with `makepkg --printsrcinfo > .SRCINFO`, commit both
   `PKGBUILD` and `.SRCINFO`, and push to AUR (see
   [`packaging/aur/aiden-agent-bin/README.md`](../packaging/aur/aiden-agent-bin/README.md)).

## Review execution and branch gates

Pullfrog's checkout, action and runtime are pinned to reviewed source. The action uses its supported `PULLFROG_FORCE_LOCAL_CLI=1` path, which installs the action's exact pnpm package-manager pin and frozen integrity-checked lockfile with lifecycle scripts disabled, then runs that commit's `cli.ts`. Node 22.23.4 supplies Corepack. The review context initially checks out trusted main without retained Git credentials. A generated enforcing bootstrap is fetched by immutable Git blob ID, checked against a separate SHA-256 pin and loaded as a self-contained data URL; no secret-bearing process preloads JavaScript from the mutable review checkout. A source-hash-guarded Node module hook replaces the pinned upstream executable installer: OpenCode and Claude use only native packages already installed from that frozen lock, and GitHub/curl/tarball runtime downloads are refused. The same hook replaces the agents' automatic `addSkill` setup, which would otherwise run `npx -y skills@…` outside the frozen lock, with a logged no-op; bundled skills still install from the action's own files, and the review runs without the extra agent-browser skill. The helper is specific to the reviewed source SHA and fails on source/version/identity changes. A missing bootstrap, native package or lock failure fails the review; it does not fall back to a newer npm package. OIDC remains necessary for the action's GitHub token exchange. Provider bindings remain available for configured review models; bindings are not evidence that a repository secret is populated or used. Repository-name inventory on 2026-10-27 found only Docker Hub secrets; organization/integration credentials were not read.

The macOS build, Linux build and publishing jobs all explicitly require `refs/heads/main`, including manual dispatches. Keep the release environment's main-only rule as a separate control. Branch validation never signs or publishes a release. An authorized real Pullfrog run is required when changing its pinned source or bootstrap.

To refresh the enforcing bootstrap, run `npx esbuild scripts/pullfrog-locked-runtime.mjs --bundle --platform=node --format=esm --target=node22 --outfile=scripts/pullfrog-runtime-preload.mjs`, update both the Git blob ID and SHA-256 pin in Pullfrog's bootstrap step, then run `npm run test:ci-policy`. The behavioral tests compile the reviewed source, verify the blob pins, reject modified bytes and execute the data-URL loader against a hostile checkout fixture. Source/action-version changes also require reviewing the pinned upstream installer and skills fixtures and native package versions.
