# Managed first-run setup outcomes

Working base: accepted `ea8f65dc44284077c527e6731c0ad1a0243b3684`. Frozen Electron reference: `f7dc35c01`. Root approved this backend slice and owns native controller/transport, UI integration, package registration, global plans and release acceptance. This inventory does not assign a backend-completeness percentage or UI score.

## Ranked findings

| Rank | Outcome | Evidence and disposition |
| --- | --- | --- |
| 1 | Durable native setup had no profile/progress/completion authority. | The prior embedded dispatch exposed auth/workspace/lifecycle only. This slice adds four private methods backed by the original profile/onboarding services and original V2 state. Native UI wiring remains root/UI owned. |
| 2 | Portable global instructions do not reach an ordinary external-folder CLI prompt. | Desktop `llm-client.ts` uses `aidenConfigDir()` as its global instruction root. CLI `daemon-chats.ts` supplies `agentDir` to Pi's resource loader. The real synthetic request includes agent-directory and workspace guidance but omits portable-config guidance. This functional instruction-root gap is cataloged, not silently fixed in profile setup. |
| 3 | Structured approvals and remembered scopes remain incomplete. | Ordinary daemon tools use shared one-shot approval/owner cancellation. `remote.ts` rejects non-`once` scopes; native `controller.rs` disables Allow for omitted/rich details rather than granting unseen authority. This blocks richer consent workflows but is not a demonstrated grant bypass. A separate bounded authority/DTO/UI assignment is required. |
| Reference discrepancy | Display-name copy claims model personalization without a prompt consumer. | Desktop `profile.ts` stores `profileName`; `onboarding-flow.tsx` says the name personalizes model context. Ordinary prompt assembly does not consume the name. The actual CLI request after saved setup confirms no name injection. This slice preserves the actual display-only behavior and documents the misleading reference claim; it does not invent a new prompt rule. |

Desktop setup is Profile, Provider, optional Bots, then Tour. Native setup exposes Profile, Provider and Tour, and does not advertise unsupported Bots. Workspace selection follows setup and is not a completion requirement. There is no general desktop `customInstructions` profile field to port: ordinary user instruction authority is the existing AGENTS resource path. The Bot-specific About you surface and compaction-summary instructions are different contracts.

## Reused source and policy

- [Profile core](../../../main/services/profile-core.ts) owns normalization and the 80-Unicode-character limit. [Desktop profile binding](../../../main/services/profile.ts) retains its existing default-name behavior. The new managed adapter never calls that fallback while reading unset setup.
- [Injected onboarding service](../../../main/services/onboarding-state-service.ts) contains the original service policy extracted from [the desktop binding](../../../main/services/onboarding-state.ts). [Original policy helpers](../../../main/services/onboarding-state-core.ts) and [V2 state/parser](../../../renderer/shared/onboarding.ts) stay unchanged.
- [Existing CLI auth](../../../packages/cli/src/auth.ts) already uses the shared [auth coordinator](../../../main/services/provider-auth-flow-core.ts) and [onboarding credential validator](../../../main/services/onboarding-provider-validation.ts). Validation precedes credential commit; catalog refresh is an explicit successful-auth action. No new auth implementation or credential namespace is introduced.
- [CLI setup adapter](../../../packages/cli/src/embedded-setup.ts) binds the factories to the existing [JsonStore](../../../packages/cli/src/state.ts), offline `listCliProviders`, per-launch owner and operation revision. [Private dispatch](../../../packages/cli/src/embedded-host-runtime.ts) adds only the four approved methods. The final store commit receives the live-owner guard; the desktop onboarding wrapper now forwards the same existing guard into its existing settings commit fence.
- [Workspace application](../../../main/services/workspace-application-service.ts) and existing `workspace.add` / `workspace.scratch` remain separate. Parent-returned scratch provenance is a managed folder; optional `noWorkspace` denotes a different hidden per-chat workspace.

## Exact private seam

```ts
interface EmbeddedSetupSnapshot {
  revision: string;
  profile: { name: string } | null;
  onboarding: OnboardingSnapshot; // original version 2
  availableProviders: { id: string; modelCount: number }[];
}
```

`OnboardingSnapshot` retains `version: 2`, `outcome: incomplete | deferred | completed`, `lastSatisfiedStep: none | profile | provider | bots | tour`, optional `selectedProviderId`, and authoritative `profileReady` / `providerReady`. A legacy stored state may contain `bots`; this adapter does not offer a new Bot action.

| Method | Exact params | Result / authority |
| --- | --- | --- |
| `onboarding.get` | `{}` | Current snapshot; original initialization/reconciliation may persist state. No OS-name seed or network validation. |
| `onboarding.saveProfile` | `{revision,name}` | Original profile-name save followed by original profile progress. Both use the commit guard. |
| `onboarding.setStep` | `{revision,step:"provider",selectedProviderId}` | Original explicit provider progress, checked against current usable offline inventory. No caller readiness flags. |
| `onboarding.finish` | `{revision,outcome:"completed"|"deferred",selectedProviderId?}` | Original completion or explicit provider-skip policy. No workspace requirement. |

Unknown parameters and unavailable steps are rejected. Provider IDs and revisions are nonempty and bounded to 128 characters. Names use the original Unicode normalization/validation. Full model IDs remain on the existing Remote model catalog; positive model counts represent the complete usable model array. Counts do not claim a fresh network validation.

Durable fields remain `profileName` and the original `onboarding` object in the isolated host's existing `aiden.json`. Unrelated settings are preserved. The launch/revision token, prompt drafts, endpoints and secrets are not persisted in onboarding. There is no import of the Electron profile.

All operations serialize under one setup instance. Successful reads and mutations advance the opaque launch-owned operation revision. A failed operation that attempted a settings commit also advances it, because replacement may have succeeded before its durability acknowledgement failed, so an old UI revision cannot overwrite partially saved state. A stale revision fails before effects; a dead owner fails at admission and the actual storage commit. EOF also suppresses replies through the original private channel. Relaunch creates a new authority token while preserving durable profile/progress.

The adapter preserves desktop's separate profile-name/progress writes: if progress persistence fails after the name save, the name remains saved but profile progress stays unproven. The client must explicitly reload after failure before another mutation. Existing or ambient credentials alone do not satisfy provider progress. A person may explicitly select an already usable provider, matching desktop; an auth success does not itself complete setup. Deferred state survives relaunch and is never promoted to completed. Losing provider availability reopens completed setup on the next explicit state read.

The complete worst valid profile, onboarding, revision and availability snapshot is preflighted before setup writes, and every final snapshot is checked with the real response envelope and largest permitted request ID against the unchanged 65,536-byte frame. Pathological provider lists return existing `request_failed` without closing the host or truncating inventory. A provider with 20,000 model IDs needs only its complete count in this pipe.

## Independent outcome contracts and current checks

| ID | Independent invariant and observed path |
| --- | --- |
| HOST-SETUP-001 | Original desktop factories and managed adapter agree on literal normalized profile and V2 profile/provider/tour states. The real durable file preserves unrelated keys and contains no revision. |
| HOST-SETUP-002 | Missing profile blocks defer/complete; explicit skip persists deferred; ambient credentials alone do not prove setup; unavailable providers fail and provider loss reopens completion. |
| HOST-SETUP-003 | Concurrent same-revision writes serialize with one effect; old-launch and stale revisions fail; owner invalidation at the actual JsonStore commit prevents writes. Corrupt durable state is not overwritten. |
| HOST-SETUP-004 | Injected progress-write failure preserves the saved name but not false progress, invalidates the old revision, and permits recovery after explicit read. |
| HOST-SETUP-005 | Shared real auth coordinator with a synthetic backend prevents late credential/provider setup after cancellation or owner loss. Foreground success refreshes once, enables explicit selection and does not auto-complete setup. |
| HOST-SETUP-006 | Built embedded entry/private pipe persists setup through explicit auth cancellation, rejected stale prompt response, pending-auth EOF and restart; no inference occurs during these setup actions. |
| HOST-SETUP-007 | One actual Pi/HTTPS synthetic generation after setup/restart proves display name is absent while agent/workspace guidance is present. Portable-config guidance is reported as an inventory observation, not asserted as correct. |
| HOST-SETUP-008 | Actual register/invoke private channel returns a complete count for 20,000 models. Oversized provider lists reject all four setup methods without durable effects or channel shutdown, then recover on a healthy read. |

Initial candidate `ebfca61ef` local checks: CLI setup file 13 passed, zero failures/skips; original/shared profile, onboarding, validation and parser cases 19 passed; CLI build and both CLI/root type checks passed. [The evidence summary](evidence/setup/validation-initial.json) records source hashes and logs. Tests call real services, real durable storage and the built private embedded process with isolated HOME and synthetic credentials/provider only. No source-grep oracle, real account, provider sign-in, browser or OS window is used.

Requested root registration: append `tests/embedded-setup.test.mjs` to the existing CLI test script by union. Existing root profile and onboarding-core suites were extended in place. No manifest edits by this lane. Fresh immutable GPT-6.1 Sol high review and corrections are recorded below; root registration/integration remain pending. Broad canonical/mobile acceptance is held during UI captures; no shared Remote wire changes require a mobile DTO update in this slice. These results do not establish native onboarding UI, full backend catalog, live-provider, installed-app or release acceptance.


## Fresh review corrections

The fresh Sol/high review of immutable `ebfca61ef` found two P2 boundary failures. First, the actual JSON store can replace the file and then fail directory fsync. The adapter previously marked a write only after the promise resolved, allowing the old revision to overwrite a name whose acknowledgement failed. Second, an availability-only preflight left insufficient space for a maximum valid profile: a near-limit provider inventory allowed the save to commit, then every subsequent response exceeded the private frame.

Both failures were reproduced against the old bundle with behavioral oracles. The first injects a directory-fsync error after real file replacement, proves the changed name exists, and rejects a second write under the original revision. The second uses 426 bounded provider IDs and a valid 80-emoji name through the real private channel, requiring either safe preflight refusal or a fully readable successful save. The corrected adapter marks a commit attempt before entering storage and conservatively invalidates its revision on uncertain failure. Preflight now reserves the full worst valid response, including maximally escaped name/provider fields, revision and request envelope, before any write; final exact-envelope checking remains.

Corrected focused results: both new cases pass after genuine RED; full CLI setup file 15 passed, zero failures/skips in 3.396 seconds. Own rebuild and CLI type check pass. Original/shared factory sources are unchanged from the 19-case and root type-check pass. The real private pipe/auth/restart/synthetic-prompt case also passes on the corrected bundle. [Correction evidence](evidence/setup/validation-review-corrections.json) retains the original failures and source hashes. Exact-head correction review is clear; root registration/integration remain pending. The native-owned-host setup launcher is a separate next slice, not part of this backend gate.


## Final backend source review

Fresh GPT-6.1 Sol high review cleared exact source `3a2912337b40e563210c44f795d745335a9253a2` after both P2 corrections. The reviewer independently passed all 14 focused CLI cases, verified the genuine failure reproductions and maximum-escaping/envelope preflight, and confirmed corrected source/test hashes plus unchanged factory hashes. The real private-process case was inspected without an unnecessary rerun. There are no remaining actionable findings in this bounded backend slice.

The final review-receipt commit changes documentation/notes only. Root still owns test registration, native controller/UI integration and acceptance. The next native-owned-host setup launcher is separate and will receive its own source review and explicit runtime release; this backend gate does not claim that composition already passed.
