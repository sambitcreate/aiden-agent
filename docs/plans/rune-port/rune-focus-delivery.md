# Rune focus source delivery preparation

2026-11-06. Root authorized a deterministic materializer, behavioral tests, a temporary preserved-layout projection and an offline consumer graph probe. This preparation does not add a vendor tree to Aiden, change its Cargo manifest or lock, enable the focus patch, build the app or change the installed app. Root reported independent clearance of the focus patch at `9024ee8f6`; materializer review and actual application are separate gates.

## Files and API

`packages/rune-macos/scripts/materialize-rune-focus.py` uses only Python's standard library and an installed Git. Python 3.11+ is required for `tomllib`; this run used Python 3.15.2 and Apple Git 2.54.0. Its preparation/verification ownership policy and atomic directory publication use POSIX APIs.

```sh
python3 packages/rune-macos/scripts/materialize-rune-focus.py \
  --source-git /absolute/canonical/rune-working-checkout-root \
  --output /absolute/owned/preparation/rune

python3 packages/rune-macos/scripts/materialize-rune-focus.py \
  --verify-only --output /absolute/owned/preparation/rune

python3 -m unittest discover -s packages/rune-macos/scripts \
  -p test_materialize_rune_focus.py -v
```

The materializer accepts only the canonical absolute root of a non-bare working checkout containing the pinned objects. `.git`, nested directory, symlink/relative and bare-repository spellings are rejected before staging. For linked worktrees, it resolves and protects both the actual Git metadata directory and shared common directory outside the worktree. This restriction preserves the supported Cargo checkout-root input; a bare object database alone is not a supported source argument. The materializer needs the pinned objects already present locally. It reads their raw Git blobs, validates each blob against its Git object ID, and never copies files from the mutable source checkout. Git lazy fetching, prompting, global/system configuration, filesystem monitoring and transports are disabled for these commands. It does not run an installer, fetch dependencies or execute app/provider/model traffic. There is no CLI override for the fixed base, patch or manifest/payload/provenance pins.

It constructs a private same-parent stage, applies the reviewed full-index patch with `git apply --index --check` and `git apply --index`, transforms the manifest and writes provenance. It removes its private Git metadata before publication. It rejects source symlinks/special files, unsafe/traversal paths, output symlinks, unsafe/unowned/writable ancestors, actual source-worktree, Git metadata/common-directory and Cargo-cache destinations, existing files and nonmatching nonempty output. A new/empty owned destination is published by directory rename. An existing complete byte/mode-identical projection is verified and returned as a no-op; no force/overwrite option exists.

The reusable read-only API is:

```python
verify_projection(output: Path, *, recipe=RECIPE) -> dict
```

It returns the full validated parsed `rune-focus-provenance.json`. It needs no Git/source checkout, patch file or network and writes nothing. It requires independent recipe pins for both canonical provenance and payload inventory, then checks exact paths, file modes, ownership, regular files, bytes, sizes, manifest and metadata. Extra files, extra empty directories and rewritten provenance are rejected. A changed source file cannot be blessed by changing its provenance, because the canonical provenance itself is pinned. Generated provenance has mode `0644` and is excluded from its own inventory to avoid a recursive digest.

Returned fields include `upstream.repository/commit`, `patchSha256`, `sdkLockSha256`, `manifestTransform.originalSha256/finalSha256/isolatedWorkspace`, `inventorySha256`, `payloadFiles`, `payloadBytes`, and `files[]` with source path, upstream Git blob, base SHA-256, transforms, final SHA-256, byte size and mode. The notices author can consume this validated record and copy the verified `crates/rune/LICENSE` and font notices.

## Projection and fixed provenance

The projection preserves the original layout under its output root:

```text
crates/rune/                    complete patched Rune crate
crates/rune/LICENSE             relocated original upstream MIT notice
crates/rune/clippy.toml         relocated original lint configuration
crates/rune-fx/...              14 exact test WGSL inputs
crates/rune-light/...           8 exact test WGSL inputs
themes/opencode/assets/fonts/  exact Plex test font
rune-focus-provenance.json
```

The package has **834 payload files / 13,475,390 bytes**, plus one **361,710-byte provenance record**. Total: **835 files / 13,837,100 bytes**. Earlier 834-file inventory numbers excluded provenance. All runtime assets, precompiled Metal/DXBC assets, web JS, fonts/notices, test fixtures and 23 external SDK test inputs are present. The external theme font is checked byte-for-byte against the already licensed crate Plex font. The original SDK lock is recorded as context, not copied into the projection as an application lock.

| Input/result | SHA-256 or identity |
|---|---|
| Official source | `anomalyco/rune@781e2b6d87cd5f32d6f4365956fad4baaf24ee50` |
| Reviewed focus patch | `a32fa514fd9ae3fb2a297efe1a8d6cef6a368ca6d3e233776c92496c359cf890` |
| Original Rune manifest | `6a971de3117eef21c0cd8e06e8c6cd5c2cf24d2c8d3c3dd30f515f2b0ca7c00a` |
| Transformed Rune manifest | `c26cae5dff3cd72b04a8ca340d4e8a2744bc7ab6426a053b6f32dc25dfc5ee1b` |
| Original SDK lock context | `36be4587067bf06dcd01fcc117668dcf89e960d9c18f4f4247635cd4835994ea` |
| Payload inventory | `3fde6cddadfe4a377be9adf9ec282a1f4680878fcd261a015b4e9ebb998d8266` |
| Canonical provenance | `4e991a5d81dfe4c8a3c6a414d3daef5bd51441a0d64c723e49745171a5da80ac` |

The manifest transform makes edition `2024` and license `MIT` explicit, copies the exact workspace lint tables with renamed headers, and changes only `procwatch`, `rune-motion`, `rune-staging` and `rune-taffy` from sibling paths to the same official Git URL and exact `781e2b6...` revision. Optional flags and all other dependency constraints/features stay unchanged. No empty `[workspace]` was needed. See [the focus patch report](rune-focus-request.md) for the SDK author validation and broader acceptance limits.

## Temporary consumer probe

The actual source projection remains at `/private/tmp/aiden-rune-delivery-nyrnzfkx/consumer/vendor/rune`. A second independently reconstructed projection at `/private/tmp/aiden-rune-delivery-nyrnzfkx/repeat-projection` produced byte-identical canonical provenance. The first projection also passed idempotent materialization and read-only verification.

The consumer copied the original Aiden Rune `Cargo.toml` and `Cargo.lock` and used only `fn main() {}` as its source. Baseline metadata ran with `--locked --offline`. Only this temporary consumer then gained:

```toml
[patch."https://github.com/anomalyco/rune"]
rune = { path = "vendor/rune/crates/rune" }
```

One metadata resolution without `--locked` was allowed to change that temporary lock's Rune source. Final metadata passed with:

```sh
/opt/homebrew/bin/cargo metadata \
  --manifest-path /private/tmp/aiden-rune-delivery-nyrnzfkx/consumer/Cargo.toml \
  --locked --offline --filter-platform aarch64-apple-darwin --format-version 1
```

The graph has exactly one Rune 0.0.1 with `source: null`, and exactly one rune-motion 0.1.0 at `git+https://github.com/anomalyco/rune?rev=781e2b6d87cd5f32d6f4365956fad4baaf24ee50#781e2b6d87cd5f32d6f4365956fad4baaf24ee50`. All **339** normalized resolved nodes retain identical features and dependency edges. All package/version/checksum entries remain identical after normalizing Rune's one intentional source change. The complete lock diff removes only Rune's old Git `source` line:

```diff
 [[package]]
 name = "rune"
 version = "0.0.1"
-source = "git+https://github.com/anomalyco/rune?rev=781e2b6d87cd5f32d6f4365956fad4baaf24ee50#781e2b6d87cd5f32d6f4365956fad4baaf24ee50"
 dependencies = [
```

Baseline/Aiden lock SHA-256: `0536caff08f1368531ee5ef47ab7c7e173c98f9bed6fc0b8c2e4540b438c9d73`. Patched temporary lock: `7f1bfc44eaddbed3655175a0a0787a35aeaf6d3fb8a74bc753cb138838fe1eab`. At the preparation checkpoint, the actual Aiden lock matched the baseline bytes; only the temporary consumer lock changed in this work. No registry version selection, upgrade, feature change, fetch or build occurred in this probe.

Consumer metadata lists only `aiden-rune` as a workspace member both before and after patching. Direct standalone `cargo metadata --offline --no-deps` on the projected Rune manifest also succeeds and lists only Rune. Thus this tested layout needs neither implicit-member workarounds nor an extra `[workspace]` declaration.

## Validation and next gate

The initial 20-case suite passed in 4.303 s. Fresh independent review then reproduced a P2 containment bypass: spelling `--source-git` as `.git` allowed output inside the real source checkout. Added end-to-end tests reproduced that bypass and separate-metadata linked-worktree writes as **3 tests with 4 failures** on the old implementation. The correction requires the canonical non-bare worktree root and protects resolved Git metadata/common directories. The same cases then passed, source snapshots stayed unchanged, and the final materializer suite passed **23/23 in 6.366 s**. The reviewer independently passed **23/23 in 6.401 s**, confirmed the correction and real production verifier, and reported no remaining actionable source/test findings. It exercises immutable reconstruction despite a corrupt mutable checkout, binary/assets/licenses, manifest and per-file provenance, deterministic outputs and idempotence, patch/header/base-object tampering, missing base objects, source/output symlinks, unsafe ancestors, wrong output types, nonmatching output, partial-publication failure, transport rejection even when local configuration enables file transport, and read-only verification without Git/source inputs. Verifier tests reject altered source/modes, forged provenance, extra files/directories/links and missing independent pins. The first test attempt exposed read-only Git loose-object permissions in the corruption fixture; only that private test object's permissions were corrected to exercise actual corrupt-object rejection.

Final corrected source/test snapshot independently reviewed:

- `materialize-rune-focus.py`: `d66fbc7921f6dc8586b1e49f95accbcf48ff8e4bb3a79f34835f02fed44b62ab`
- `test_materialize_rune_focus.py`: `70541b44f882d75e7ca76276a53869cf61eeb3cf80beea683b2dafc72a7e19e4`

Evidence is retained under ignored `build/rune-focus-delivery-validation/`: `materializer-tests.log`, `containment-red.log`, `containment-green.log`, `locations.json`, baseline/patched/final-locked metadata, baseline/patched locks, standalone metadata, real reuse/repeat summaries `probe-summary.json` and `delivery-receipt.json`. Fresh review can reconstruct and independently verify from the fixed source/patch rather than trusting the temporary outputs.

No SDK or Aiden compilation ran in this phase. Root still owns committing the actual vendor projection, the real Cargo patch/lock change, notice packaging, CI registration, application focus integration and subsequent behavioral/native/packaged acceptance. README.md, PRODUCT.md and the package README's existing shipped-behavior claims are not changed by this unapplied preparation; root's pending integration docs/CI edits are separate work.

## Actual application in the root assembly

Root applied the reviewed 834-file payload plus provenance under `packages/rune-macos/vendor/rune`. The Cargo path patch changes only Rune's source identity. Actual unfiltered metadata preserves all 526 resolved nodes, features and dependency edges before/after/locked; this includes non-host targets and is separate from the 339-node host-filtered preparation probe above. The lockfile removes only Rune's Git source line. Rune Kit and sibling packages retain the exact base pin.

`npm run rune:verify:sdk` validates the tracked projection without Git or network access. Required `test:rune` runs it before Cargo. Production notice generation succeeds for 336 host-target normal/build packages and labels modified Rune source explicitly. Root native integration and packaged acceptance are recorded separately.
