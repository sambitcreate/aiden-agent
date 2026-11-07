# Native desktop critical journey round

Status: bounded desktop/TLS slice delivered locally in build 6, 2026-11-07; full parity program remains active. Accepted starting checkpoint `205eb981c`, installed build 5. Frozen Aiden outcome reference remains `f7dc35c01`; no upstream rebase or new SDK pin. The product is an Aiden Desktop UI port in Rune with an internally managed Aiden engine. The self-contained server package is implementation reuse, not a CLI product or a required setup step for the person using the app.

## Critical journey and ownership

| Journey | Desktop reference outcome | This round |
| --- | --- | --- |
| Launch | Window opens into onboarding or chat, services initialize internally | Root: queue one managed local launch from native setup; keep tooling offline, preserve startup/quit ownership and actionable retry |
| Profile/provider/tour | Original stored profile/V2, explicit provider validation and deferred setup | Preserve reviewed build 5 behavior; open desktop shell after authoritative acknowledgment |
| Workspace and new chat | Folder picker in normal desktop context, acknowledged chosen project becomes active; new draft is not sent | UI lane: normal welcome/project picker; root: exact created workspace ID/catalog/navigation ownership, preserve draft |
| Reopen | Validated last active workspace, most recent saved chat or new draft | Root: private local navigation preference, authoritative inventory fallback, restore history/run observation without replaying a send |
| Streaming/questions/approvals/Stop | Stable conversation, bound intents and saved outcomes | Retain original admission/idempotency/history fences and rerun focused composed native journeys |
| TLS | Valid original CA/leaf chain, authenticated loopback connection | Host lane: original execution-context experiment and first-failure public evidence; no speculative verification or timeout changes |

Native UI owns `ui.rs`, its desktop presentation module, Runtime interaction cases and screenshot evidence. Root owns controller/lifecycle/private navigation storage/composed acceptance and integration. Host owns TLS source, diagnostics and causal fixes. Each immutable round receives fresh GPT-6.1 Sol high review; root resolves findings before integration. Heavy tests/builds are scheduled across the three isolated worktrees.

Scratch is not Desktop No workspace. Desktop uses hidden per-chat records with global settings and cleanup; creating a visible scratch folder does not match that outcome. This round does not relabel or fabricate the missing backend behavior. Folderless No workspace, complete activity, queue/steer, rich approval scopes and other catalog gaps remain explicit.

## OpenCode Desktop reference

Live upstream `anomalyco/opencode` dev commit `c33eaa170ed5093c08f1684862a695aae036dcda` uses Electron 44.9.1, desktop package 2.2.5. Its entry opens the first window immediately; service discovery/ensure and authenticated endpoint adoption happen internally. Normal project selection belongs to the new-session UI. The current compatible background-service architecture supersedes search-indexed old sidecar files. Useful pattern: keep transport and backend startup out of the main user journey. Retain Rune's app-owned private host lifetime, loopback TLS, isolated profile and manual-only catalog/provider behavior rather than copying upstream lifetime/network policy.

Primary source: [desktop package](https://github.com/anomalyco/opencode/blob/c33eaa170ed5093c08f1684862a695aae036dcda/packages/desktop/package.json), [entry](https://github.com/anomalyco/opencode/blob/c33eaa170ed5093c08f1684862a695aae036dcda/packages/desktop/src/main/index.ts), [service](https://github.com/anomalyco/opencode/blob/c33eaa170ed5093c08f1684862a695aae036dcda/packages/desktop/src/main/service/background-service.ts), [project picker](https://github.com/anomalyco/opencode/blob/c33eaa170ed5093c08f1684862a695aae036dcda/packages/app/src/new-session/project/controller.ts).

No new numerical parity, release, real-provider or TLS-fix claim follows from this implementation plan. Exact source/packaged/GUI checks and independent reviews are separate acceptance records.

## Root controller checkpoint

The first integrated native core run passed 219 tests, zero failures. Native setup now queues one local start; headless tooling keeps no setup/poll hooks. Original V2/profile acknowledgment opens the normal desktop presentation. Workspace creation follows the exact acknowledged ID and authoritative catalog, waits through catalog-before-receipt or missing-row schedules, preserves the draft and ignores automatic adoption after later navigation. Local navigation persistence stores only a private workspace ID. Reopen validates it against inventory, then loads that workspace's latest saved chat and observes its run; an explicit New chat cancels startup restoration. Corrupt/missing/future/unsafe preferences fall back without creating or sending anything. Final UI/source review and composed native/packaged checks remain pending.

## Review correction: late catalog ownership

Independent GPT-6.1 Sol high source review of `f07e8c0c1` found one P2: a pre-creation refresh could arrive after exact workspace adoption, replace the catalog and persist the first old workspace. The behavioral schedule reproduced RED, selecting old instead of created. Catalog requests now carry a monotonically increasing generation, invalidated at creation and checked for both successful and failed results. The focused case passes, and the corrected complete native core passes 220 cases with zero failures in 15.52 seconds. All-target compilation also passes. Original RED and GREEN logs remain under build/rune-desktop-journey. Workspace adoption no longer closes a settings surface opened separately by the person. Fresh corrected-source confirmation remains pending.

Corrected controller/preferences `1344ca2e6` received fresh GPT-6.1 Sol high source confirmation with no residual actionable findings. Independent focused desktop-controller seven and navigation-storage four cases passed. Actual new desktop UI and composed runtime/packaged acceptance remain separate and pending.

The managed native journey now uses the real startup hook, mounted project picker and native folder-dialog cancellation/selection, then types and sends through the actual composer. It requires automatic exact-workspace adoption and saved-chat restoration on the second owned host launch. This extended driver and build 6 staging await the new desktop presentation and composed acceptance; no passing runtime or installed build 6 is claimed yet.

Global chat keyboard handling is now shared verbatim through app_shortcuts.rs by the production app and offline example test crate. This lets new Settings/hidden-view tests exercise the actual handler, including Command-N/Return/Refresh, rather than a copied test implementation. Shortcut behavior itself is unchanged; composed native checks remain pending the UI handoff.

## Desktop presentation and native consumer checks

UI runtime `8c9861c87` and receipt `2e04f525` are integrated after fresh GPT-6.1 Sol high review. Two Settings defects reproduced RED and were fixed: a leftover no-op Open conversations action and a stale Settings cover when changing to Remote. Affected UI 89 cases pass; the independent reviewer ran thirteen Desktop cases. Thirty-six final light/dark/default/minimum scenes have 144 verified artifact hashes and zero Runtime warnings. The shared bottom composer follows the actual Aiden Desktop reference. Exact final host/native/packaged composition remains pending.

Unchanged native consumers passed nine iOS TLS/endpoint/pairing/redirect/renewal cases and 52 Android RemoteClient cases, with zero failures/skips. The owned iOS26.5 simulator was removed and absence verified. The first simulator configuration used an incompatible runtime/device pair and Android initially lacked explicit JBR/SDK environment; both stopped before tests and are recorded as setup papercuts, not passing test runs. No mobile source or public wire revision changed.

## Composed review correction: real local project paths

Fresh composed review of `c1e715bd` found one P2: the new project picker searched/displayed WorkspaceRow.path, but the production mapper filled it with the public permission value. Same-named folders were indistinguishable although offline fixtures had supplied paths. A real controller RED reproduced ask instead of /a/project. Local rows now use existing owned private status metadata keyed by authoritative workspace ID; public Remote DTOs remain unchanged and local metadata cannot annotate a remote connection. Status/cached metadata are generation- and host-scoped, handling either status/catalog arrival order.

The stronger real native journey registers a second folder beside an existing first project, chooses a folder whose name ends in a space and searches its actual parent path in the mounted picker. A distinct trimmed sibling exists. The previous implementation selected the wrong sibling and failed before inference; the exact-folder RED and owned cleanup receipt are retained. The controller now preserves the exact native path. The corrected real native journey passes, including path-based filtering, one foreground completion, original profile/V2 data, untouched baseline workspace, and restoration of the non-first workspace/saved chat on restart. Original deadlines and strict oracles remain; full corrected gates and independent confirmation follow.

The corrected complete Rune gate passes 235 Rust, four platform, thirteen Python UI and 32 tooling cases; all-target compilation passes. The stronger real native journey passes against debug SHA3764d0235e3ba3379752648aceba0e3455b0c178363e7ad64c91c966b7d7dab7 and unchanged reviewed host entry c11cda002e92d9c796d2846a44d6df4928118c49fd61a9bf112e80df9dea1b5a. The one integrated canonical CLI run passed 295 cases, zero failures and three existing PTY skips in124.193 seconds. Only native controller/manual-composition fixture changes follow that CLI run; CLI production and registered suite inputs remain unchanged. Fresh composed correction review is required before build6 packaging.


## Delivered checkpoint, November 7

Fresh composed GPT-6.1 Sol high review cleared corrected source `9603557d` with no residual P0–P2 findings. [Build 6](desktop-build6.md) passed the exact packaged HTTPS, real native setup/project/chat/restart, question/recap, offline-host and sixteen-scene gates. Independent pre-install and post-GUI artifact review verifies installed/staged/extracted/ZIP equality, signatures, provenance and notices. Installed CUA observation confirms automatic Opening Aiden and later workspace/new-conversation/model-picker presentation; no installed profile-entry or Quit/reopen acceptance is inferred. The session was left untouched. Source tests and packaged synthetic restart acceptance remain separate from that observation.

The host lane's [listener-ownership repair](host-tls-listener-ownership.md) now has captured causal wrong-peer proof, behavioral RED/GREEN, narrowly scoped embedded collision recovery and fresh independent review. The original uncaptured intermittent handshake's attribution remains an inference; an unmodified legacy process can still race if its obsolete preflight precedes the new listener claim.

The visible managed-local host name still says Aiden CLI in installed build 6. A bounded UI correction is being reviewed separately; remote host names must remain truthful. This does not turn the product into a CLI and no public CLI surface is added. Numerical UI/full backend outcome parity and the remaining catalog gaps listed above stay open.


### Source follow-up: local desktop identity

Reviewed UI commit `935efcdf12979f63a5aac5ab78315729647aeb1d` changes only the managed-local Desktop sidebar to **Aiden on this Mac**. Paired host names and the unnamed fallback remain unchanged. A production Runtime case reproduced the visible label mismatch before the fix; fourteen focused Desktop tests pass, including an independent fresh GPT-6.1 Sol high run. The correction is integrated in source, not in the immutable installed build 6. No running session was stopped or replaced.

The combined follow-up source passes all 236 native tests with zero failures in15.84 seconds. An initial invalid --lib invocation stopped before tests because the crate is binary-only; its setup failure remains recorded separately. Fresh final delivery review at c3a1c6218 independently verified sixteen build6 log hashes/byte counts and five TLS source-review hashes, with no actionable findings. The source follow-up and immutable build6 acceptance remain distinct in the [follow-up receipt](evidence/desktop-build6/source-followup.json).
