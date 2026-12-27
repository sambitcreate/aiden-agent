# TestFlight readiness

The approved production identity is:

- App: `sbtbiswas.AidenOnTheGo`
- Live Activity widget: `sbtbiswas.AidenOnTheGo.LiveActivityWidget`
- App Group: `group.sbtbiswas.AidenOnTheGo`
- URL scheme: `aiden-otg`
- SKU: `aiden-on-the-go-ios`

## Verified archive command

Run from the repository root. This targets generic iOS hardware and does not use a simulator:

```sh
xcodebuild archive \
  -project ios/AidenOnTheGo.xcodeproj \
  -scheme AidenOnTheGo \
  -configuration Release \
  -destination 'generic/platform=iOS' \
  -archivePath /tmp/AidenOnTheGo.xcarchive \
  DEVELOPMENT_TEAM=5WP229CBB8 \
  CODE_SIGN_STYLE=Automatic \
  -allowProvisioningUpdates
```

The Phase 12 audit produced a valid Release archive with the approved bundle IDs, team, App Group, Live Activity widget, App Intents metadata, privacy manifest, and third-party notices. The locally available signing identity produced an Apple Development archive with `get-task-allow=true`. That archive is useful for readiness validation but must not be exported or uploaded to TestFlight.

Distribution signing is now provisioned. The local Apple Distribution identity belongs to team `5WP229CBB8`, and App Store profiles exist for both `sbtbiswas.AidenOnTheGo` and `sbtbiswas.AidenOnTheGo.LiveActivityWidget`. The exported internal IPA must still be checked for `get-task-allow=false`, exact bundle/App Group identifiers, and Apple Distribution signing before every upload.

## Export configurations

The checked-in export options under `ci/` are adapted from the Hermex release foundation:

- `ci/TestFlightExportOptions.plist` is internal-TestFlight-only.
- `ci/ExternalTestFlightExportOptions.plist` can produce an external-capable App Store Connect upload after owner approval.

Both pin team `5WP229CBB8`, use automatic signing, preserve the selected project version/build number, and upload symbols. The external configuration deliberately omits `testFlightInternalTestingOnly`; exporting a build does not invite testers or submit it for review.

## Manual GitHub upload workflows

The owner-gated upload workflows are adapted from Hermex's proven release structure:

- `.github/workflows/aiden-on-the-go-internal-testflight.yml` requires a manual run from `main`, the exact confirmation `INTERNAL`, and the protected GitHub environment `aiden-on-the-go-internal-testflight`. It uses the internal-only export policy.
- `.github/workflows/aiden-on-the-go-external-testflight.yml` requires a manual run from `main`, the exact confirmation `EXTERNAL_REVIEW`, and the separate protected environment `aiden-on-the-go-external-testflight`. It uses the external-capable policy and refuses a marketing version whose App Store version train is already closed.

Configure these three secrets independently in each protected environment before use:

- `APP_STORE_CONNECT_KEY_ID`
- `APP_STORE_CONNECT_ISSUER_ID`
- `APP_STORE_CONNECT_PRIVATE_KEY` containing the `.p8` key text

Both workflows query App Store Connect for the latest build in the current marketing version and select the next valid `CFBundleVersion`; the optional input can override it only with a greater one-to-three-component numeric version. Both archive generic iOS hardware and upload only. The external workflow does not assign a tester group, invite testers, or submit Beta App Review; those remain explicit App Store Connect actions.

The workflows intentionally fail closed until the protected environments, App Store Connect app record, API-key access, and valid iOS distribution signing are owned and configured. Do not weaken the gates to make an unprovisioned run pass. Their deterministic policy and selector tests run with `npm run test:ios-release` and are registered in the repository's normal test command.

Use the read-only and owner-operations guidance in `ASC_CLI.md` to inspect App Store Connect after upload, validate the exact version, and drive Codex status automations. The upload workflow deliberately does not depend on installing `asc` on a hosted runner. The distinct **Aiden On The Go** record is App ID `6803233275`; the legacy **Aiden - Quick AI** record is not reused.

On 2026-08-22, version `0.1.0` build `14` was archived from commit `d23f80ccbf6cdef510624ff13572cba09c26d059`, exported with the internal-only policy, uploaded through the explicitly selected owner-authorized ASC profile, processed as `VALID`, and assigned to the `Internal Testers` group (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). Exact App Store Connect build `e0a7152d-3ab7-41a3-89c0-e037fa9d8244` reports `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`. Build `7` added Thinking Orbs and the refreshed composer/model controls; build `8` added Mac-owned model visibility, sanitized custom provider artwork sync, corrected iOS thinking-model rows, waveform-only listening status, and the home action overlay; build `9` added first-class Concentrate, the refined Your Activity/Total Tokens view, and bounded Mac-generated title reconciliation on iOS; build `10` added authenticated pairing completion and accepted multi-device, multi-Mac, listener, Tailscale-ownership, revocation, and cache-isolation hardening; build `11` added refreshed Pi-hosted models and first-class QR, local setup-code, private Tailscale setup-code, and payload pairing choices; build `14` repairs approval visibility and cancellation reconciliation across Mac and iOS while keeping privileged approval details host-only. Build `1` was rejected before processing because its App Store icon contained alpha; builds `2`–`14` use the exact opaque RayChat Icon Composer artwork.

On 2026-08-23, owner-authorized build `17` was archived from source commit `3b627fd6377886a36c1eb61945071e599c34dd1b`, exported as an internal-only IPA, and uploaded through telemetry-off strict authentication with the named `Parsely ASC` profile. The exact IPA SHA-256 is `60a985c44c3e3e2c75aa926ea3a2b6d4e99765511af899b37ffab28640de5ef6`; it reports Bots enabled, `TFInternalTestingOnly=true`, exact app/widget/App Group identities, Apple Distribution team `5WP229CBB8`, `get-task-allow=false` for both bundles, no XCTest content, and a valid strict deep signature. Exact App Store Connect build `b5bf4299-7e86-4304-97e1-77e77af9b09c` is `VALID`, assigned to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`.

On 2026-08-23, owner-authorized build `18` was archived from source commit `9691c7d00`, exported and uploaded with the checked-in internal-only policy, and processed as `VALID`. Exact App Store Connect build `47ca3b75-24c4-4fa5-bb28-14767a04fbbe` is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. It contains the exact one-persistent-chat-per-Bot contract, cache-first iOS Bot state, optimistic favorites, cold-only skeleton loading, honest access conflict recovery, and persisted Bot model authority. The Xcode managed upload did not retain a local exported IPA, so no local IPA digest is claimed for build `18`.

On 2026-08-23, owner-authorized build `19` was archived from source commit `190329463`, exported and uploaded with the checked-in internal-only policy, and processed as `VALID`. Exact App Store Connect build `e52c1988-56e6-4cea-8de3-ce27711ef970` reports minimum iOS 18.0 and `usesNonExemptEncryption=false`, `internalBuildState=READY_FOR_BETA_TESTING` for the `Internal Testers` group (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), and keeps `externalBuildState=NOT_APPLICABLE`. The iOS app binary carries the same Bot contract as build `18` at the bumped build number; the paired Mac at that source commit adds desktop capability/access IPC, the five-page Mac Bot editor wizard, and its then-current catalog re-base/inventory tolerance. Later unbuilt source hardening replaces that tolerance with bounded fresh-inventory transaction retries, atomic desktop creation, and conflict-safe Mac/iOS edit rebasing; those fixes require a later TestFlight build. The Xcode managed upload did not retain a local exported IPA, so no local IPA digest is claimed for build `19`.

On 2026-08-23, owner-authorized build `20` was archived from source commit `78e6c77f9`, exported and uploaded with the checked-in internal-only policy, and processed as `VALID`. Exact App Store Connect build `835fe999-4821-4755-8906-2d71c56a4f11` reports minimum iOS 18.0 and `usesNonExemptEncryption=false`, is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. It includes the post-build-19 atomic creation, fresh-inventory retry, conflict-safe edit rebasing, contact-first Messages-inspired Bot flow, stable avatar cache, rounded tail-free bubbles, restored shared composer, removal of Read Aloud, and immediate exact-cache Bot chat hydration with layout-shaped cold skeletons. The Xcode managed upload did not retain a local exported IPA, so no local IPA digest is claimed for build `20`.

On 2026-08-24, owner-authorized build `21` was archived from source commit `e457df9d8`, exported and uploaded with the checked-in internal-only policy, and processed as `VALID`. Exact App Store Connect build `79c1ac3f-329e-4a4b-8585-0b156657fba1` reports minimum iOS 18.0 and `usesNonExemptEncryption=false`, is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. Bot chats render only the terminal answer by default and keep intermediate assistant narration plus tool steps behind the expandable activity disclosure; cumulative stream replacements no longer append to stale Bot progress. The focused physical chat suite passed 63/63, the iOS release policy passed 30/30, and the complete physical iPhone 13 Pro suite executed 281 tests with six expected environment skips and zero failures. The Xcode managed upload did not retain a local exported IPA, so no local IPA digest is claimed for build `21`.

On 2026-08-24, owner-authorized build `22` was archived from source commit `50f9967f4`, exported and uploaded with the checked-in internal-only policy, and processed as `VALID`. Exact App Store Connect build `f31801d1-91c1-4c79-8086-24bfec4c8078` reports minimum iOS 18.0 and `usesNonExemptEncryption=false`, is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. It adds native-or-companion image understanding for Bots, explicit second-provider disclosure and setup recovery, exact companion authority with cancellation/lease fencing, and cache-first fail-closed iOS image capability. The complete physical iPhone 13 Pro suite executed 282 tests with six expected environment skips and zero failures. The Xcode managed upload did not retain a local exported IPA, so no local IPA digest is claimed for build `22`.

Builds `23` to `38` were uploaded to the same internal-only group between 2026-08-24 and 2026-10-27 but were not logged here; build `38` came from main `e41e64d01` (the #601 merge) on 2026-10-27.

On 2026-10-31, owner-authorized build `39` was archived with release Xcode 27.1 (27A9269) from a clean detached worktree at main `475e284de53e0e0287b10bdcb3f73fd91622e227`, which adds the iOS 27 task-level server-trust fix (#673) and the Bot revisit "Sent" flash fix (#652) on top of everything merged since build `38` (contract revisions 40 to 47). It was exported and uploaded with the checked-in internal-only policy and processed as `VALID`. Exact App Store Connect build `9c128425-3005-48b7-ab10-0b989692fa7d` reports minimum iOS 18.0 and `usesNonExemptEncryption=false`, is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. A separate local check export confirmed iPhone Distribution signing for the app and Live Activity widget under team `5WP229CBB8`, `get-task-allow=false`, the exact app, widget and App Group identifiers, no XCTest content and a strict deep signature check (check IPA SHA-256 `73317d921fb5496b72060d56de24e6157520ad8932e37a851cb456cc0651159e`); the uploaded export was re-signed by `xcodebuild`, so that digest is not claimed for the uploaded bytes. Pairing on a real iOS 27 iPhone is not yet checked.

On 2026-11-11, owner-authorized build `43` was archived with release Xcode 27.1 (27A9269) from a clean detached worktree at main `7b5b172c4b9bd42a8608116855f62c24d603b258`, the merge of PR #793, which redesigns the app for iOS 26 and later. It was exported as a local internal-only IPA, checked (iPhone Distribution for team `5WP229CBB8`, `get-task-allow=false`, the exact app, widget and App Group identifiers, a strict deep signature), uploaded with `asc builds upload --wait`, and processed as `VALID`. Exact App Store Connect build `706849ba-26de-4f11-9dd0-8fa2fa892c48` is assigned only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. If `xcodebuild -exportArchive` fails with `Copy failed`, check that `rsync` on `PATH` is Apple's `/usr/bin/rsync`; Homebrew's rsync breaks the IPA packaging step.

On 2026-11-18, owner-authorized build `44` was archived with release Xcode 27.1 (27A9269) from a clean detached checkout of main `0e834c92d0c71a955db15a41139422009155a369`, the merge of PR #834 (the Aiden Agent 0.66.0 release), with `CURRENT_PROJECT_VERSION=44`. It was exported with the checked-in internal-only policy, whose `destination` is `upload`, so `xcodebuild -exportArchive` uploaded it to App Store Connect directly, without What to Test notes. The same archive was then exported again locally with `destination` set to `export` and checked: iPhone Distribution for team `5WP229CBB8`, `get-task-allow=false`, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true` and a strict deep signature. Because that second export is a separate signing of the same archive, its bytes are not the uploaded bytes. Exact App Store Connect build `d4b95375-be7f-41a6-86e4-2100fb8dc137` processed as `VALID`, was added with `asc builds add-groups` only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. To check the exact uploaded bytes, as build 43 did, export locally first and upload the checked IPA with `asc builds upload --wait`.

On 2026-11-19, owner-authorized build `45` was archived with release Xcode 27.1 (27A9269) from a clean detached checkout of main `acca96c2cf0ebf3df41eea4f6dc497be56ad9c96`, the merge of PR #851 (the Aiden Agent 0.67.0 release), with `CURRENT_PROJECT_VERSION=45`. It was exported locally with the internal-only policy and `destination` set to `export`, checked (iPhone Distribution for team `5WP229CBB8` on the app and widget, `get-task-allow=false`, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, no XCTest content, a strict deep signature; IPA SHA-256 `c7e74265577c94223649ed4aeaa1870bf96b876859bbcf2ab3f7e1777fc13f21`), and those exact bytes were uploaded with `asc builds upload --wait`. Exact App Store Connect build `f782b9c1-e7ee-4dd9-87ba-785dddad1caf` processed as `VALID`, was added with `asc builds add-groups` only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`. When `xcode-select` points at a beta Xcode, select the release Xcode per command with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`.

On 2026-11-21, owner-authorized build `46` was archived with release Xcode 27.1 (27A9269) from a clean detached checkout of main `abc9cf0bc6636f6f784b44d34a08730ee1bba82d`, the merge of PR #867 (the Aiden Agent 0.68.0 release), with `CURRENT_PROJECT_VERSION=46`. It was exported locally with the internal-only policy and `destination` set to `export`, checked (iPhone Distribution for team `5WP229CBB8` on the app and widget, `get-task-allow=false`, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, no XCTest content, a strict deep signature; IPA SHA-256 `9820a2c4d96d668eeb23a37f964377e77008eb8842ad7eeba12af59a892463ec`), and those exact bytes were uploaded with `asc builds upload --wait` with `en-US` What to Test notes. Exact App Store Connect build `c8c100f3-98b7-40ee-bdae-02656308ac6c` processed as `VALID`, was added after a dry run with `asc builds add-groups` only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`.

On 2026-11-23, owner-authorized build `47` was archived with release Xcode 27.1 (27A9269) from a clean detached checkout of main `cd003075ae534882128340d093d8867144a1a685`, the merge of PR #886 (the Aiden Agent 0.69.0 release), with `CURRENT_PROJECT_VERSION=47`. It was exported locally with the internal-only policy and `destination` set to `export`, checked (iPhone Distribution for team `5WP229CBB8` on the app and widget, `get-task-allow=false`, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content, a strict deep signature; IPA SHA-256 `b26f6c25509b6664a3b974195b4f139a1cfb2a1cd95f330f5886652ce735fe16`), and those exact bytes were uploaded with `asc builds upload --wait` with `en-US` What to Test notes. Exact App Store Connect build `cffe2ac4-9da1-4ad1-b7ce-b09f525d2328` processed as `VALID`, was added after a dry run with `asc builds add-groups` only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), reports `internalBuildState=IN_BETA_TESTING`, and keeps `externalBuildState=NOT_APPLICABLE`.

Build `48` was uploaded to the same internal-only train between 2026-11-23 and 2026-12-01 and was not logged here.

On 2026-12-01, owner-authorized build `49` was archived with release Xcode 27.1 (27A9269) from a clean detached checkout of main `9c7059401fa88cb8f0df130275a5c18eb6efe4e8` (incorporating `#934` iOS new direction + Remote API rev 71–72 and `#967` quick-photo strip/staging progress) with `CURRENT_PROJECT_VERSION=49`. It was exported locally with the internal-only policy and `destination` set to `export`, checked (iPhone Distribution for team `5WP229CBB8` on the app and widget, `get-task-allow=false`, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content, a strict deep signature; IPA SHA-256 `3408bbf27dc95ae11698ff5637e9bb0378b2ec63c745793decfb44aa081eaeec`), and those exact bytes were uploaded with `asc builds upload --wait` with `en-US` What to Test notes. Exact App Store Connect build `7ff7c1b1-e716-4c42-88f4-8e1f13f029af` processed as `VALID` (`buildAudienceType=INTERNAL_ONLY`, `usesNonExemptEncryption=false`, `minOsVersion=26.0`) and was added with `asc builds add-groups` only to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`).

On 2026-12-20, owner-authorized build `53` was archived with Xcode 27.1 (27A9275) from a clean detached checkout of main `b7654f4ed87fe410e9d8179bd106278d25b206ce` (the merge of PR #1232, after #1231 `aiden run` and the 0.74-era merges) with `CURRENT_PROJECT_VERSION=53`. It was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `6f9beb6e2056aa70b717a6380e30702817b62248089d5e0086c510a55bff0973`) passed all checks: Apple Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content, and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait` along with `en-US` What to Test notes. `asc builds add-groups` assigned it exclusively to Internal Testers (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). Exact App Store Connect build `66f98d10-9501-4389-a9b4-e5c7246703d9` reads `VALID`, `expired=false`, `usesNonExemptEncryption=false`, `buildAudienceType=INTERNAL_ONLY`, minimum iOS 26.0, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`, with Internal Testers as its only group and no external beta submission. Builds 50–52 were uploaded but not logged here.

The local `npm run ios:asc-monitor` command is the only approved Codex-automation entry point. It requires the exact numeric App ID, exact build ID where applicable, and an explicit Aiden Keychain profile; enforces telemetry-off strict authentication; uses only read operations; and redacts TestFlight tester/feedback/crash content into change-detection summaries. Its focused tests are registered in `npm run test:ios-release` and the normal repository test gate.

For a deliberate local export after the owner installs valid iOS distribution signing and confirms the App Store Connect record, export the exact reviewed archive with one of these configurations:

```sh
xcodebuild -exportArchive \
  -archivePath /tmp/AidenOnTheGo.xcarchive \
  -exportPath /tmp/AidenOnTheGoExport \
  -exportOptionsPlist ios/ci/TestFlightExportOptions.plist \
  -allowProvisioningUpdates
```

Use `ios/ci/ExternalTestFlightExportOptions.plist` only when the build is intentionally eligible for external TestFlight/Beta App Review.

## Distribution gates

Before export or upload:

1. The owner selected version `0.1.0` for the first internal TestFlight train. Build `1` was rejected during upload because the App Store icon contained alpha; subsequent builds incrementally repaired the icon, compact navigation, native shell, cold-connect loading, scratch/activity branding, interaction/model UI, provider metadata, pairing, attachments, multi-device/Mac hardening, approval lifecycle reconciliation, outbound image sharing, activity presentation, and the Bots-first experience. Build `53` is the current processed internal candidate. Increment the build number for later uploads; selecting the first public version remains a later product decision.
2. Configure iOS App Store distribution signing/profiles for the app, Live Activity widget, and App Group under team `5WP229CBB8`, then verify the exported app and extension have `get-task-allow=false` and the exact approved identifiers.
3. With the correct Aiden credential, inspect the existing **Aiden - Quick AI** TestFlight record and confirm whether Aiden On The Go reuses it or requires a distinct App Store Connect record and SKU.
4. Publish the mobile-specific privacy-policy additions, make a working support contact visible at the resolved support URL, then supply the age-rating answers and required iPhone/iPad screenshots. The public URLs, owner name, feedback email, and copyright are resolved in `APP_STORE_METADATA.md`.
5. Provide App Review with a reachable companion Aiden Agent and explicit pairing/review instructions. Do not submit placeholder credentials or a setup that only works on the developer's private LAN.
6. Complete the physical-iPad, real-Tailscale, background/reconnect, Siri, microphone/dictation, and Live Activity acceptance gates recorded in the implementation plan.
7. Re-run the full release checklist against the exact distribution-signed archive and exported IPA before upload.

Draft product copy and the unresolved App Store fields live in `APP_STORE_METADATA.md`.

Never upload an archive built with a personal/imported compatibility identifier, an Apple Development identity, or `get-task-allow=true`.
