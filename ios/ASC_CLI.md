# App Store Connect CLI runbook

`asc` is the owner operations and read-only monitoring client for Aiden On The Go. The Hermex-derived GitHub upload workflows remain self-contained and do not install a mutable third-party CLI during an archive. Use `asc` after upload for App Store Connect inspection, deterministic metadata plans, validation, TestFlight operations, and Codex monitoring automations.

## Local tool and safety policy

- Audited local binary: Rork `asc` `3.4.0`, installed from the Homebrew stable formula on 2026-08-19.
- Use the stable command contract shown by `asc <command> --help`; do not script experimental screenshot capture/framing commands.
- `asc` command telemetry is enabled by default on this Mac. Aiden operations must set `ASC_TELEMETRY_DISABLED=1` per invocation. The user's global CLI preference was not changed.
- Use `--strict-auth` for API commands so a profile cannot silently mix with partial environment credentials.
- The owner authorizes the existing `Parsely ASC` Keychain profile for Aiden operations within the resources it can actually access. Name it explicitly with `--profile "Parsely ASC"`; never rely on ambient/default credential selection or treat its zero-app result as authority to duplicate the existing public Aiden beta.
- Prefer JSON output for automation and exact App Store Connect IDs after resolving them read-only.
- Credentials belong in macOS Keychain or protected CI secrets. Never create or commit `.asc/config.json`, cached web sessions, `.p8` files, JWTs, passwords, or two-factor codes.
- Run read-only discovery first. App creation, bundle registration, capability edits, profile/certificate creation, metadata application, screenshot upload, tester changes, review submission, pricing, and availability changes require explicit owner authorization and an exact reviewed target.

## Read-only audit — 2026-08-19

The installed CLI has one default System Keychain profile named `Parsely ASC`. The owner authorizes using it for Aiden resources within its visible scope. A cached Apple web session is not authenticated.

With telemetry disabled and strict authentication:

- `asc apps list --bundle-id sbtbiswas.AidenOnTheGo` returns zero accessible App Store Connect app records.
- Aiden's live website links to the active public TestFlight invitation `https://testflight.apple.com/join/s3T4T8y3`. On 2026-08-19, Apple's invitation page identified that beta as **Aiden - Quick AI**, available on iOS, with test instructions for the existing macOS product. The page does not expose the app's bundle ID or App Store Connect numeric ID.
- The Developer Portal contains the universal bundle ID `sbtbiswas.AidenOnTheGo` under team `5WP229CBB8`, with App Groups enabled.
- The Developer Portal result does not contain `sbtbiswas.AidenOnTheGo.LiveActivityWidget`.
- No provisioning profile is linked to the Aiden app identifier through this API profile. The accessible team has one iOS Distribution certificate and three unrelated iOS App Store profiles; none is named for Aiden.
- The local keychain still has no Apple Distribution private-key identity, matching the earlier Xcode signing audit.

These findings prove only what the active API key can access. The public Aiden beta is positive evidence that an Aiden App Store Connect record exists outside this profile's visible scope, although it does not prove whether that record owns `sbtbiswas.AidenOnTheGo`. Before mutation, switch to a dedicated Aiden/release profile and resolve that existing record's numeric ID, platforms, and bundle ID. Zero accessible app records must not be treated as permission to auto-create one.

Reproduce the non-mutating checks without printing unrelated account data and always select the owner-authorized profile explicitly:

```sh
ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" apps list \
  --bundle-id sbtbiswas.AidenOnTheGo \
  --output json --pretty
ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" bundle-ids list \
  --paginate --output json
ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" certificates list \
  --certificate-type IOS_DISTRIBUTION,DISTRIBUTION \
  --paginate --output json
ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" profiles list \
  --profile-type IOS_APP_STORE \
  --paginate --output json
```

Filter the bundle/profile responses locally before saving evidence so unrelated apps, identifiers, and signing metadata are not copied into this repository.

## Resolved internal-TestFlight state — 2026-08-19

The earlier zero-record audit is retained above as historical evidence. The owner subsequently created and authorized the distinct **Aiden On The Go** record and provisioned distribution signing:

- App Store Connect App ID: `6803233275`; bundle ID: `sbtbiswas.AidenOnTheGo`; marketing version: `0.1.0`.
- Live Activity widget bundle ID: `sbtbiswas.AidenOnTheGo.LiveActivityWidget`.
- Internal group: `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`).
- Build `1` upload was rejected with `ITMS-90717` because its App Store icon had transparency.
- Build `2` uses the exact opaque RayChat `.icon` package, is Apple Distribution-signed with `get-task-allow=false`, processed as `VALID`, and is `IN_BETA_TESTING` for the internal group.
- Build `3` fixes compact iPhone workspace navigation and preserves the same internal-only distribution contract.
- Build `4` carries the Aiden-native shell refresh but was superseded after a cold-connect home-load edge was found locally.
- Build `5` retries home loading on the connected-state transition; build `6` adds the final scratch/navigation/Live Activity branding repairs.
- Build `7` adds Thinking Orbs, the existing/new/scratch New Agent choices, hopeful server-confirmed mutations, relative-time and landing cleanup, the theme-continuous Liquid Glass composer, explicit keyboard dismissal, and nested per-model thinking-level menus. It was the `VALID` / `IN_BETA_TESTING` candidate at the time and remained internal-only.
- Build `8` adds Mac-owned model visibility, sanitized custom provider artwork sync, corrected iOS thinking-model rows, waveform-only dictation status, and a true floating New Agent home action. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `9` adds first-class Concentrate, the refined “Your Activity” and full-width Total Tokens view, and bounded synchronization of Apple Foundation Models-generated chat titles into iOS. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `10` adds authenticated pairing completion plus accepted multi-device, multi-Mac, listener-allocation, Tailscale-ownership, revocation, and iOS cache-isolation hardening. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `11` adds the refreshed Pi-hosted model catalog and first-class iOS pairing choices for QR, nearby local setup, private Tailscale setup, and full-payload fallback. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `12` introduced bidirectional chat images, durable terminal outcomes, adaptive onboarding, and the sender-anchored card deck. It processed as `VALID` but was superseded before tester assignment by the corner-mask correction in build `13`.
- Build `13` preserves all four continuous image corners across aspect ratios. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `14` adds reliable mobile approval recovery, bounded mobile approval summaries, durable terminal reconciliation, and first-class Mac-to-mobile image sharing. It is `VALID` and was superseded by build `15` after the cross-platform activity presentation was normalized.
- Build `15` adds Mac-aligned typed activity timelines, concise expandable activity history, and Reduce Motion-aware shimmer/fade treatment. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `17` introduced the Bots-first candidate with canonical provider/model authority, safe iOS Bot-editor recovery, and OAuth refresh/admission ordering.
- Build `21` makes Bot replies final-answer-first: intermediate narration and tool steps stay in the collapsed activity disclosure, stream projection resets replace stale progress, and only the terminal answer renders as the normal reply. It is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Build `22` adds native-or-companion Bot image understanding, exact companion authority and cancellation fencing, cache-first fail-closed iOS image capability, and explicit second-provider setup/privacy affordances. Exact build `f31801d1-91c1-4c79-8086-24bfec4c8078` is `VALID`, `IN_BETA_TESTING` for `Internal Testers`, and externally `NOT_APPLICABLE`.
- Builds `18` and `19` established one persistent chat per Bot, cache-first mobile state, durable model authority, and the first desktop Bot editor/access bridge.
- Build `20` was the Bots-first candidate at the time. It contains the hardened one-chat runtime, contact-first Messages-inspired Bot flow, stable avatar caching, restored shared composer, rounded tail-free bubbles, immediate exact-cache chat hydration, and layout-shaped cold skeletons from source commit `78e6c77f9`. It is `VALID`, assigned to `Internal Testers`, reports `IN_BETA_TESTING`, and remains externally `NOT_APPLICABLE`.
- Current exact build resource ID: `66f98d10-9501-4389-a9b4-e5c7246703d9` (build `53`, version `0.1.0`, 2026-12-20, from main `b7654f4ed87f`; local release-Xcode delivery described below).
- Previously recorded build resource ID: `7ff7c1b1-e716-4c42-88f4-8e1f13f029af` (build `49`, version `0.1.0`, 2026-12-01, from main `9c7059401`; builds `50`–`52` were not logged here).
- Previously recorded build resource ID: `cffe2ac4-9da1-4ad1-b7ce-b09f525d2328` (build `47`, version `0.1.0`, 2026-11-23, from main `cd003075a`; build `48` was not logged here).
- Previously recorded build resource ID: `c8c100f3-98b7-40ee-bdae-02656308ac6c` (build `46`, version `0.1.0`, 2026-11-21, from main `abc9cf0bc`).
- Earlier recorded build resource ID: `f782b9c1-e7ee-4dd9-87ba-785dddad1caf` (build `45`, version `0.1.0`, 2026-11-19, from main `acca96c2c`).
- Earlier recorded build resource ID: `706849ba-26de-4f11-9dd0-8fa2fa892c48` (build `43`, version `0.1.0`, 2026-11-11, from main `7b5b172c4`).
- Earlier recorded build resource ID: `29f83b39-de82-45a5-9f54-7f58d944f04f` (build `41`, version `0.1.0`, 2026-11-01, from main `1f9f466f8`).
- Earlier recorded build resource ID: `9c128425-3005-48b7-ab10-0b989692fa7d` (build `39`, 2026-10-31, from main `475e284de`; builds `23`–`38` are not listed here; build `22`: `f31801d1-91c1-4c79-8086-24bfec4c8078`; build `21`: `79c1ac3f-329e-4a4b-8585-0b156657fba1`; build `20`: `835fe999-4821-4755-8906-2d71c56a4f11`; build `19`: `e52c1988-56e6-4cea-8de3-ce27711ef970`; build `18`: `47ca3b75-24c4-4fa5-bb28-14767a04fbbe`; build `17`: `b5bf4299-7e86-4304-97e1-77e77af9b09c`; build `16`: `4389a0ee-430b-46e7-97ca-bea553b6f335`; build `15`: `0185ac70-617f-47d2-b959-d17f13e9a9d2`; build `14`: `e0a7152d-3ab7-41a3-89c0-e037fa9d8244`; build `13`: `c5988f33-3184-4e04-8205-9c4505cfc894`; build `12`: `588fef66-7ecc-4b6d-b04a-3539da52fad0`; build `11`: `7c372144-6f64-46cb-880f-2ad92043198d`; build `10`: `426041ab-8638-4b6a-9d10-59ab2ee5b79b`; build `9`: `7ed5d771-0ebe-4e38-b9e9-fab9c564794f`; build `8`: `b0d3c1c0-ab61-469f-9e4f-9dd250e1ff1a`; build `7`: `717b6381-4dec-4cce-85d1-72b503c28590`; build `6`: `aa994233-1bf3-4482-86f5-b8b0356eee25`; build `5`: `6173d5e2-0e58-4d0a-92fa-fc804fc82c37`; build `4`: `ee5b7c23-14d6-44e7-a4ba-6a5003018758`; build `3`: `e5f0ae7e-35aa-451e-be87-bc039885b2de`; build `2`: `721aeb9d-2b33-4729-8d10-5bc1783abbef`).

The account holder is assigned to the internal group. The terminal valid state does not need a processing automation; future uploads may use the checked-in read-only monitor with the exact new build ID.

## Owner-authorized reconciliation and bootstrap

The remaining bootstrap has two distinct authorities:

1. An App Store Connect API key with access to team `5WP229CBB8` can register the missing widget identifier and manage public-API signing/capability resources.
2. The correct Aiden App Store Connect profile or authenticated Apple web session is required to inspect the existing **Aiden - Quick AI** record and decide whether Aiden On The Go belongs in that record or a distinct one.

First resolve the existing record read-only. Do not join the public beta as an operational shortcut, and do not create a second record merely because the current Parsely-named API key returns zero apps.

Only after that reconciliation, execute the missing-widget mutation if the owner authorizes it:

```sh
ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" bundle-ids create \
  --identifier sbtbiswas.AidenOnTheGo.LiveActivityWidget \
  --name "Aiden On The Go Live Activity Widget" \
  --platform IOS
```

If the owner confirms that Aiden On The Go requires a distinct record, initial app-record creation is a web-session workflow in `asc 3.4.0`; `asc apps create` was removed. It requires an authenticated Apple web session and may require an interactive password and two-factor approval. Do not run this shape until the owner also confirms the first marketing version and authorizes the irreversible record:

```sh
ASC_TELEMETRY_DISABLED=1 asc web apps create \
  --name "Aiden On The Go" \
  --bundle-id sbtbiswas.AidenOnTheGo \
  --sku aiden-on-the-go-ios \
  --platform IOS \
  --primary-locale en-US \
  --version "<OWNER-CONFIRMED-VERSION>"
```

After creation, record the numeric App ID and App Info ID in protected owner configuration, not source defaults that could target the wrong app.

## Metadata and validation flow

Use dry-run/read-only commands before every apply:

```sh
ASC_TELEMETRY_DISABLED=1 asc metadata validate \
  --dir ios/app-store/metadata \
  --output table

ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" app-setup categories set \
  --app "$ASC_APP_ID" \
  --primary DEVELOPER_TOOLS \
  --secondary PRODUCTIVITY

ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" age-rating view \
  --app "$ASC_APP_ID" --output json --pretty

ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" metadata apply \
  --app "$ASC_APP_ID" \
  --version "$AIDEN_IOS_VERSION" \
  --platform IOS \
  --dir ios/app-store/metadata \
  --dry-run

ASC_TELEMETRY_DISABLED=1 asc --strict-auth --profile "Parsely ASC" validate \
  --app "$ASC_APP_ID" \
  --version "$AIDEN_IOS_VERSION" \
  --platform IOS \
  --output markdown
```

The checked-in canonical localization files contain only fields resolved in `APP_STORE_METADATA.md`; optional `promotionalText`, `whatsNew`, `privacyChoicesUrl`, and `privacyPolicyText` keys are intentionally omitted rather than set to empty strings. The version path matches the owner-approved first internal TestFlight train, `0.1.0`; build `1` was rejected for an alpha-bearing App Store icon, build `2` corrected the icon, and build `3` was the compact-navigation candidate (build `53` is the current processed internal candidate). The category command mutates immediately, so run it only after the resolved IDs and category decision in `APP_STORE_METADATA.md` are approved. Age-rating edits use `--all-none --age-rating-override-v2 THIRTEEN_PLUS` plus the exact reviewed flags. App Privacy is an Apple web-session surface in this CLI: use `asc web privacy pull` and `plan` first; `apply` and `publish` remain separate owner-confirmed mutations.

`asc screenshots capture` is not an approved iOS path for this project because its local iOS capture workflow targets a simulator. Capture on physical devices with `xcrun devicectl device capture screenshot`, remove alpha by exporting an opaque JPEG when necessary, then use `asc screenshots validate` before any upload. A provisional physical iPhone 13 Pro capture at `1170 × 2532` converted to opaque JPEG and passed `asc screenshots validate --device-type APP_IPHONE_58`; it is evidence of the pipeline, not a final release asset.

## Codex automation policy

Create automations only after `ASC_APP_ID` resolves to the reviewed Aiden record and at least one build exists. Every automation must be read-only, set `ASC_TELEMETRY_DISABLED=1`, use `--strict-auth`, include the exact App ID/platform, and report state changes rather than mutating App Store Connect.

The registered `npm run ios:asc-monitor` wrapper enforces those rules. It requires an explicit named Keychain profile and therefore cannot silently fall back to ambient credentials. The owner-authorized `Parsely ASC` profile may be supplied once the exact Aiden App ID/build are known. App IDs must be numeric App Store Connect IDs; processing and TestFlight modes additionally require the exact build resource ID. Processing executes `builds info --build-id` instead of selecting the latest build. TestFlight output contains only counts, newest timestamps, and deterministic fingerprints—never tester identity, feedback text, screenshot URLs, or crash content.

After the correct IDs and profile exist, use these command shapes in Codex automations:

```sh
npm run ios:asc-monitor -- \
  --mode processing \
  --profile "<AIDEN-KEYCHAIN-PROFILE>" \
  --app-id "<NUMERIC-APP-ID>" \
  --build-id "<EXACT-BUILD-ID>"

npm run ios:asc-monitor -- \
  --mode review \
  --profile "<AIDEN-KEYCHAIN-PROFILE>" \
  --app-id "<NUMERIC-APP-ID>" \
  --version "<OWNER-CONFIRMED-VERSION>"

npm run ios:asc-monitor -- \
  --mode testflight \
  --profile "<AIDEN-KEYCHAIN-PROFILE>" \
  --app-id "<NUMERIC-APP-ID>" \
  --build-id "<EXACT-BUILD-ID>"
```

Useful lifecycle cadences:

- Every 15 minutes after an upload: processing mode until the exact build reaches `VALID`, `FAILED`, or `INVALID`.
- Hourly while a submission is active: review mode, notifying only on state changes or blockers.
- Daily during internal/external testing: TestFlight mode for the exact app/build, notifying when counts, newest timestamps, or fingerprints change; inspect sensitive content only interactively in App Store Connect.

Do not create a placeholder automation for build `2`: it is already terminal `VALID` and `IN_BETA_TESTING`. For a future upload, create a processing monitor only after that upload has an exact build resource ID, then stop/archive it when the watched state is terminal.

## Offline recovery hotfix — 2026-11-01

[PR #688](https://github.com/sambitcreate/aiden-agent/pull/688) merged as `1f9f466f8dfa6589f081c5177500fde0777ee7e4` after exact-head CI and both bot reviews passed. It adds **Switch connection** to the iOS disconnected recovery panel.

The first upload, build `40`, was rejected with `90534` because the local Xcode 27.0 beta (`27A5194q`) is unsupported by App Store Connect. The IPA's app and widget distribution signatures, team, bundle identifiers, build numbers, and `get-task-allow=false` were verified before upload; the rejection was an SDK/toolchain issue. The other installed Xcode, 27.1 (`27A9269`), is also a beta despite its ordinary `Xcode.app` filename. Check the exact Xcode build against Apple's release listing before preparing a local distribution archive.

The replacement was dispatched through the existing main-only [internal TestFlight workflow](https://github.com/sambitcreate/aiden-agent/actions/runs/41265478289) from the merged commit, with the build number selected from current App Store Connect state. The next safe number after the rejected upload is `41`. Build `39` remains the available internal candidate until the replacement processes and is assigned to `Internal Testers`.

The original replacement workflow failed because its three App Store Connect secrets were missing. Direct ASC CLI delivery subsequently succeeded on 2026-11-01: **0.1.0 (41)**, resource `29f83b39-de82-45a5-9f54-7f58d944f04f`, is `VALID`, assigned to `Internal Testers` (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`), and `IN_BETA_TESTING`. It is internal-only; external testing remains `NOT_APPLICABLE`. Automatic tester notifications are enabled, and its English What to Test notes describe the connection-switching fix.

The credential-free [unsigned archive run](https://github.com/sambitcreate/aiden-agent/actions/runs/41327683755) used Xcode 26.6 (`17F113`, iOS 26.5 SDK `23F81a`) and checked out the immutable merged fix `1f9f466f8dfa6589f081c5177500fde0777ee7e4`. The operational workflow exists only on `ops/ios41-unsigned-archive`; it was not merged into the normal CI configuration. The source tree and archive checksum were checked locally before signing. App Store credentials stayed in the named local Keychain profile.

For an unsigned archive, restore the source's existing app/widget entitlements and Store provisioning profiles before local signing/export. Initial unsigned export dropped the App Group and time-sensitive-notification entitlements; verification caught that before upload. The corrected IPA retained both, the original supported compiler/SDK metadata, the expected team/bundle identifiers, and `get-task-allow=false`. `asc builds upload --wait` completed processing; a dry run preceded `asc builds add-groups`, and an exact-resource read independently verified membership and `IN_BETA_TESTING`. Local receipts are under `/tmp/aiden-ios41-direct-asc/`.

## Internal build 42 — 2026-11-03

Build `42` (`100d5b63-0f9c-4751-bf2a-85226a517181`, version `0.1.0`) was built from main `286969201f5a51af0609c041e499a7a084d78d54`, the same direct delivery path as build `41`. Both installed Xcodes were still betas, so the credential-free [unsigned archive run](https://github.com/sambitcreate/aiden-agent/actions/runs/41668980638) used Xcode 26.6 (`17F113`, SDK `23F81a`) from the temporary branch `ops/ios42-unsigned-archive`, which was never merged and has been deleted. The archive checksum was checked locally, then the app and widget were signed with the existing Store profiles and explicit entitlements, including the App Group and time-sensitive notifications.

`asc builds upload` delivered the IPA with What to Test notes, and `asc builds add-groups` assigned it after a dry run. The exact resource then read `VALID`, not expired and `IN_BETA_TESTING`, with Internal Testers as its only group and no external beta submission. `ios/` and `android/` were unchanged between the source commit and the main commit `f80f472fd`, whose iOS build and simulator tests passed before upload.

## Internal build 43 — 2026-11-11

Build `43` (`706849ba-26de-4f11-9dd0-8fa2fa892c48`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached worktree at main `7b5b172c4b9bd42a8608116855f62c24d603b258`, the merge of PR #793 (the iOS 26 redesign). It was exported locally as an IPA with the internal-only policy and `destination` set to `export`, so the checked bytes are the uploaded bytes (SHA-256 `ca565ef13d476162d9ec7dc752e7263762f551414ef6372a7798e09ac8ba0bd6`). The app and Live Activity widget are signed iPhone Distribution for team `5WP229CBB8` with `get-task-allow=false`; the app keeps the App Group and time-sensitive notifications, `TFInternalTestingOnly` is `true`, and the strict deep signature check passes.

`asc builds upload --wait` delivered the IPA with What to Test notes and waited for processing. A dry run preceded `asc builds add-groups`, and the exact resource then read `VALID`, not expired, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`.

The first export failed with `exportArchive Copy failed`. The distribution log showed `rsync error: syntax or usage error` in `IDEDistributionCreateIPAStep`: Homebrew's rsync 3.5.2 was first on `PATH` and rejects the options Xcode passes to Apple's `/usr/bin/rsync`. Running `xcodebuild -exportArchive` with `PATH=/usr/bin:/bin:/usr/sbin:/sbin` fixed it.

## Internal build 44 — 2026-11-18

Build `44` (`d4b95375-be7f-41a6-86e4-2100fb8dc137`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached checkout of main `0e834c92d0c71a955db15a41139422009155a369`, the merge of PR #834 (the Aiden Agent 0.66.0 release). The checked-in internal-only export policy has `destination` set to `upload`, so `xcodebuild -exportArchive` uploaded it directly, with no What to Test notes. A second local export of the same archive with `destination` set to `export` passed the build 43 checks (iPhone Distribution for team `5WP229CBB8`, `get-task-allow=false`, the App Group and time-sensitive notifications, `TFInternalTestingOnly=true`, strict deep signature). It is a separate signing, so unlike build 43 the checked bytes are not the uploaded bytes.

`asc builds add-groups` assigned it to Internal Testers. The exact resource then read `VALID`, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`, with Internal Testers as its only group and no external beta submission. `xcodebuild -exportArchive` again ran with `/usr/bin` first on `PATH`, so Apple's rsync was used.

## Internal build 45 — 2026-11-19

Build `45` (`f782b9c1-e7ee-4dd9-87ba-785dddad1caf`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached checkout of main `acca96c2cf0ebf3df41eea4f6dc497be56ad9c96`, the merge of PR #851 (the Aiden Agent 0.67.0 release), with `CURRENT_PROJECT_VERSION=45`. As for build 43, it was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `c7e74265577c94223649ed4aeaa1870bf96b876859bbcf2ab3f7e1777fc13f21`) passed the checks: iPhone Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, no XCTest content and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait`.

`asc builds add-groups` assigned it to Internal Testers. The exact resource then read `VALID`, `buildAudienceType=INTERNAL_ONLY`, minimum iOS 26.0, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`, with Internal Testers as its only group and no external beta submission. The release Xcode was selected per command with `DEVELOPER_DIR`, because `xcode-select` pointed at a beta Xcode, and `/usr/bin` came first on `PATH` so Apple's rsync was used.

## Internal build 46 — 2026-11-21

Build `46` (`c8c100f3-98b7-40ee-bdae-02656308ac6c`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached checkout of main `abc9cf0bc6636f6f784b44d34a08730ee1bba82d`, the merge of PR #867 (the Aiden Agent 0.68.0 release), with `CURRENT_PROJECT_VERSION=46`. As for builds 43 and 45, it was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `9820a2c4d96d668eeb23a37f964377e77008eb8842ad7eeba12af59a892463ec`) passed the checks: iPhone Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, no XCTest content and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait` along with `en-US` What to Test notes.

After a dry run, `asc builds add-groups` assigned it exclusively to Internal Testers (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). The exact resource then read `VALID`, `expired=false`, `usesNonExemptEncryption=false`, `buildAudienceType=INTERNAL_ONLY`, minimum iOS 26.0, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`, with Internal Testers as its only group and no external beta submission. The release Xcode was selected per command with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`, and `/usr/bin` came first on `PATH` so Apple's rsync was used.

## Internal build 47 — 2026-11-23

Build `47` (`cffe2ac4-9da1-4ad1-b7ce-b09f525d2328`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached checkout of main `cd003075ae534882128340d093d8867144a1a685`, the merge of PR #886 (the Aiden Agent 0.69.0 release), with `CURRENT_PROJECT_VERSION=47`. As for builds 43, 45, and 46, it was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `b26f6c25509b6664a3b974195b4f139a1cfb2a1cd95f330f5886652ce735fe16`) passed the checks: iPhone Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content, and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait` along with `en-US` What to Test notes.

After a dry run, `asc builds add-groups` assigned it exclusively to Internal Testers (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). The exact resource then read `VALID`, `expired=false`, `usesNonExemptEncryption=false`, `buildAudienceType=INTERNAL_ONLY`, minimum iOS 26.0, `internalBuildState=IN_BETA_TESTING` and `externalBuildState=NOT_APPLICABLE`, with Internal Testers as its only group and no external beta submission. The release Xcode was selected per command with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`, and `/usr/bin` came first on `PATH` so Apple's rsync was used.

## Internal build 49 — 2026-12-01

Build `49` (`7ff7c1b1-e716-4c42-88f4-8e1f13f029af`, version `0.1.0`) was archived with release Xcode 27.1 (`27A9269`) from a clean detached checkout of main `9c7059401fa88cb8f0df130275a5c18eb6efe4e8` (incorporating `#934` iOS new direction + Remote API rev 71–72 and `#967` quick-photo strip/staging progress) with `CURRENT_PROJECT_VERSION=49`. It was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `3408bbf27dc95ae11698ff5637e9bb0378b2ec63c745793decfb44aa081eaeec`) passed all checks: iPhone Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content, and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait` along with `en-US` What to Test notes.

`asc builds add-groups` assigned it exclusively to Internal Testers (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). The exact resource read `VALID`, `expired=false`, `usesNonExemptEncryption=false`, `buildAudienceType=INTERNAL_ONLY`, and minimum iOS 26.0, with Internal Testers as its only group and no external beta submission. Release Xcode was selected per command with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`, and `/usr/bin` came first on `PATH` so Apple's rsync was used.

## Internal build 53 — 2026-12-20

Build `53` (`66f98d10-9501-4389-a9b4-e5c7246703d9`, version `0.1.0`) was archived with Xcode 27.1 (`27A9275`) from a clean detached checkout of main `b7654f4ed87fe410e9d8179bd106278d25b206ce` (the merge of PR #1232, after #1231 `aiden run` and the 0.74-era merges) with `CURRENT_PROJECT_VERSION=53`. It was exported locally first with the internal-only policy and `destination` set to `export`, and that IPA (SHA-256 `6f9beb6e2056aa70b717a6380e30702817b62248089d5e0086c510a55bff0973`) passed all checks: Apple Distribution for team `5WP229CBB8` on the app and Live Activity widget, `get-task-allow=false` on both, the exact app, widget and App Group identifiers, time-sensitive notifications, `TFInternalTestingOnly=true`, `ITSAppUsesNonExemptEncryption=false`, no XCTest content and a strict deep signature. Those exact bytes were uploaded with `asc builds upload --wait` along with `en-US` What to Test notes.

`asc builds add-groups` assigned it exclusively to Internal Testers (`3f90ffa7-29bb-429e-80a4-88422eb85b6d`). The exact resource read `VALID`, `expired=false`, `usesNonExemptEncryption=false`, `buildAudienceType=INTERNAL_ONLY`, and minimum iOS 26.0, with `internalBuildState=IN_BETA_TESTING`, `externalBuildState=NOT_APPLICABLE`, Internal Testers as its only group, and no external beta submission. Builds `50`–`52` were uploaded but not logged here.
