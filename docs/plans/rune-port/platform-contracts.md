# Mac platform contracts — bounded Round 0

Status: partial inventory and executable policy seams, 2026-11-06. This is not completed Round 0, an engine selection, current-main parity or release acceptance. Parent owns this platform lane in `feature/rune-port-platform` and integrates separately in the original checkout.

The three exact snapshots are reference `bc663001f5efe88e94d26be8d2e7828ed92cfec4`, prototype seed `b8c3a0da1d5a71724908d766acbebfb2b156fc85`, and inspected main `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Main reconciliation remains root-owned. Shared Remote revision53→59 must be reconciled with host and both mobile clients before current behavior is claimed.

## Import discovery and its limits

`platform-discovery.json` enumerates direct Electron import/re-export/require/import() candidates and `Electron.*` namespace references from tracked TS/TSX/JS/MJS/CJS files under main, renderer, CLI source and scripts. It uses TypeScript's parser, not text matching, and records immutable blobs/URLs, site lines and type-only classification. It excludes conventional test/spec/fixture paths; differently named test-support and command-line diagnostics can remain. These are source sites, not loaded production dependencies or distinct feature counts. An apparent value import can still be compiler-elided when only used as a type. Native helpers, packages, computed loaders, dynamic aliases, eval and reflection require separate closure and runtime inspection.

| Snapshot | Scanned modules | Direct Electron modules | Value-load sites | Type-only sites | Namespace-only modules |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reference | 2307 | 40 | 27 | 18 | 21 |
| Seed | 2310 | 40 | 27 | 18 | 21 |
| Main | 2459 | 40 | 27 | 18 | 21 |

The union is61 candidate modules,25 of which have value-load sites. Nine computed require/import sites per snapshot remain unresolved; the JSON lists all of them, including worker bootstrap, Ghostty runtime and diagnostic scripts. This census complements the host lane's larger service/registration catalog; neither count establishes outcome coverage.

Nine selected modules changed between reference and main despite identical import counts: bootstrap, index, Bot/diagnostic/phase2/provider handlers, browser service, local speech and subagent inference process. In particular, main's browser service refuses Bot reads when held password-field observation was lost and redacts affected tab state. The port must preserve that outcome, not copy the older implementation because its imports match.

Regenerate from the platform checkout with its own CLI lockfile install (only the TypeScript parser is needed):

```sh
npm --prefix packages/cli ci --ignore-scripts --no-audit --no-fund
node packages/rune-macos/scripts/platform-inventory.mjs
```

No startup, provider, catalog or network code is executed by discovery. Git objects for all three refs must already be available. The script never fetches them automatically.

## Outcome contracts and current evidence

Each row remains specified until its full preconditions, effects, failures, ownership and artifact evidence are recorded. A passing policy subcase does not mark its parent capability verified.

| Contract | Source seam | Observable outcome to preserve | Current evidence / remaining gate |
| --- | --- | --- | --- |
| PLAT-LIFE-001 | Rune host.rs/main.rs; embedded-host runtime | Explicit local start, no startup/provider fetch, readiness before chat, bounded cancellation/quit, only owned processes stopped | Foundation native/packaged tests exist at source72e511f76. Full power/sleep/crash and connector reclamation after parent death remain open. |
| PLAT-RECOVERY-001 | Rune idempotency.rs/controller.rs | One uncertain operation per issuing authority; no foreign/stale completion; no inherited unrelated descriptor prolonging a completed transaction | Fork regression RED on close-only code, GREEN after explicit unlock;57 Rust tests passed. UI originally reported55pass/1fail then one targeted pass; retained as a genuine bug, not dismissed as a rerun. |
| PLAT-OWNER-001 | renderer-document-owner.ts; controller epochs | Navigation, window close, host switch and revoked workspace invalidate exactly the old owner; no stale output or authority revival | Source interfaces identified. Native bridge must mint an authenticated session/document lifetime rather than accepting renderer IDs from the client. Cross-host delayed acknowledgements remain open. |
| PLAT-BROWSER-001 | browser/service.ts, core.ts, preferences.ts | Per-workspace/profile/incognito isolation, navigation/history/popups, downloads, crash recovery and user-controlled sessions | BrowserService directly owns WebContentsView, BrowserWindow, session partitions and debugger/CDP operations. No replacement browser engine has been selected or run. |
| PLAT-BROWSER-002 | browser/credential-boundary.ts, service.ts, credential-mask.ts | Human sign-in hold blocks agent access; secret fields stay masked across reveal/navigation; missing observation fails closed | New main held-field observation behavior is a required delta. Native document/frame observation and state redaction are unverified. |
| PLAT-BROWSER-003 | browser/permission-policy.ts | Same-origin owned main-frame sanitized writes only; reject sensitive/unknown permissions, subframes, wrong owners and lookup failure on both check/request callbacks | Actual policy callbacks run under plain Node at all three refs. Native engine event/context mapping remains unimplemented. |
| PLAT-BROWSER-004 | browser/sign-in-origin.ts, external-document.ts, core.ts | Bot sign-in names public HTTPS origin; no local/IP/userinfo/unsafe-port escalation; external links require correct action/context | Actual sign-in origin parser exercised at all refs. Popup, file/download and custom-protocol policies still need adapter replay. |
| PLAT-TERM-001 | terminal.ts, terminal-spawn-helper.ts | Workspace-owned shell only, preferred-shell fallback visible, invalidation before spawn creates nothing, post-spawn invalidation kills only owned PTY | TerminalService already injects owner/spawn/liveness/signaling seams. Helper discovery exercised on a real temporary directory at all refs; no PTY or shell was started by this spike. |
| PLAT-TERM-002 | terminal.ts, terminal-history.ts; renderer/lib/ghostty-terminal | Bounded ordered output and history, resize/input/copy/selection, Unicode, owner checks, process-group exit and deletion holds | Shared host behavior and Rune terminal rendering remain unconnected. Existing Ghostty renderer uses a browser runtime; no native terminal renderer selection has been validated. |
| PLAT-CAP-001 | host-platform-capabilities.ts and consuming feature policies | Advertise only actually supported capabilities; macOS/architecture/permissions narrow support, never widen it | Darwin-arm64/x64, Linux and other-host policy cases pass at all refs. A true policy boolean is not proof that headless/native adapters implement the capability. |
| PLAT-CRED-001 | Rune credentials.rs; provider auth; data-store/profile adapters | Keychain-bound remote credentials, isolated local provider store, cancellation ownership, explicit migration/backup without profile corruption | Foundation local/remote isolation exists. Actual account relaunch and deliberate migration/rollback remain unverified. |
| PLAT-BLOB-001 | chat-attachment-protocol.ts, generative-ui-protocol.ts, studio-assets/protocol.ts, custom-schemes.ts | Authenticated file/artifact access with origin/path bounds, correct MIME/CSP and safe external actions; no private path or token leakage | Electron protocol callbacks need transport/native-view replacements. Browser and attachment rendering must retain policy; no new renderer advertised. |
| PLAT-VOICE-001 | local-speech.ts, local-speech-worker-host.ts, gemini-live/service-main.ts, display-capture-acceptance.ts | Explicit microphone/capture permissions and manual model install, isolated worker lifecycle, correct cancellation and audio routing | Electron utility/display-capture dependencies inventoried; native audio/worker parity not demonstrated. |
| PLAT-OS-001 | platform.ts, application-menu-core.ts, windows/main-window-options.ts, preload bridges | Native menus, window close/focus/theme, dialogs, clipboard, Dock/badge/share/notifications, shortcuts and accessibility | Rune foundation provides a subset. Capability matrix and native keyboard/VoiceOver/IME acceptance remain incomplete. |
| PLAT-DEVICE-001 | computer-use, simulator and bot-computers services | Permissions and exact manual-only downloads; owned simulator/VM lifecycle; safe capture/control and revocation | Not implemented in this prototype. Do not infer support from process.platform or expose dead native controls. |
| PLAT-DIST-001 | Rune build/notices scripts, release/diagnostics/data adapters | Reproducible hermetic app, vendor/runtime notices, signed install/update/rollback, supportable diagnostics and no unexpected telemetry | Local ad-hoc package verified at prior source; signing/notarization, clean-Mac updates and new correction artifact remain separate gates. |
| PLAT-PERF-001 | whole app + Node process tree | Startup, streaming/scroll latency, long-history responsiveness, idle CPU/memory/power and failure recovery measured consistently | No comparative budgets or performance improvement claim. Baselines must be measured on like-for-like host/hardware/data before freeze. |

## Executable policy comparison

`packages/rune-macos/tests/platform/policy-spike.test.mjs` executes production policy modules directly after Node's built-in TypeScript erasure. Expected origin/permission/architecture/helper outcomes are independent assertions, not equality alone or source-text assertions. Permission tests call the actual installed check/request callbacks and require exactly one decision, including owner invalidation. Tests use synthetic data and temporary helper directories; no browser, PTY, provider, app window or user profile is opened.

```sh
npm run test:rune:platform       #4 current-checkout behavioral cases; no Git-history dependency
npm run rune:compare:platform   #12 cases across three fixed refs; requires those local Git objects
npm run test:rune               #Rust, current-checkout policy and UI harness tests
```

Final policy checks passed with the installed pinned Node22.23.4:4 current cases and12 historical cases. Initial exploration used Node26.12.1; its output is not substituted for the pinned-runtime result. Local evidence: `/tmp/rune-platform-policy-current.log` and `/tmp/rune-platform-policy-frozen.log`. These are policy seams shared by future adapters, not an Electron-versus-Rune browser/terminal comparison.

## Recovery-lock correction and review

A controlled fork holds the inherited descriptor until the parent explicitly releases it. The unchanged close-only implementation failed with `local_recovery` contention after the original transaction ended (`/tmp/rune-platform-lock-red.log`). `RecoveryLock` now explicitly unlocks before descriptor close, while retaining the same permanent inode and full transaction scope. Contention deadlines, retry behavior and ownership assertions were not weakened. All57 Rust tests passed (`/tmp/rune-platform-lock-green.log`).

Fresh GPT-6.1 Sol high review found a test handshake gap: child timeout could falsely report success. The corrected fixture requires successful READY delivery and the exact RELEASE byte before exit0, and parent waitpid retries EINTR. The focused corrected fixture passed (`/tmp/rune-platform-lock-review-green.log`). Failed child I/O remains a fixture failure, not a successful reproduction. Final independent confirmation and immutable head are recorded in the review receipt before integration.

## Next shared decisions and blocked gates

1. Root reconciles frozen main before advertising current behavior. Import counts do not excuse omitted password-protection or lifecycle changes. Host/UI lanes must share the resulting Remote/DTO baseline.
2. Native questions and rich approval scopes must be wired through complete DTO/admission/response paths before exposing tools that need them. No host-interface fallback exists for the private headless profile.
3. Browser spike must prove embedding, focus/input/IME/accessibility, session isolation, CDP/tool mapping, popups/downloads, credential observation and crash containment. The pinned Rune window raw-handle API is only a possible integration seam; it is not a browser engine or evidence of safe embedding.
4. Terminal spike must exercise real node-pty under the bundled Node, immutable owner invalidation and process-group cleanup, then a native renderer with selection/Unicode/accessibility. This policy-only spike does not satisfy that gate.
5. Runtime enumeration, native helpers/foreign-function dependency closure, real Mac UI pairs, performance budgets, signed distribution and full Electron/native differential journeys remain open. All61 module candidates below retain semantic-inventory status until mapped to complete operations and evidence.

## Candidate modules

The machine-readable JSON is authoritative for per-ref blobs, exact import sites and unresolved loads. Table rows are discovery candidates, not approved implementation tasks or completed contracts.

| Module | Main classification | Reference→main |
| --- | --- | --- |
| `main/bootstrap.ts` | value-load candidate | changed |
| `main/handlers/app-controls.ts` | namespace reference only | unchanged |
| `main/handlers/assistant-live.ts` | namespace reference only | unchanged |
| `main/handlers/bots.ts` | namespace reference only | changed |
| `main/handlers/browser.ts` | value-load candidate | unchanged |
| `main/handlers/chat-pending-attention-main.ts` | namespace reference only | unchanged |
| `main/handlers/chat-renderer-mutations.ts` | type-only import | unchanged |
| `main/handlers/computer-use.ts` | namespace reference only | unchanged |
| `main/handlers/create-images/index.ts` | namespace reference only | unchanged |
| `main/handlers/design/projects.ts` | type-only import | unchanged |
| `main/handlers/design/register.ts` | namespace reference only | unchanged |
| `main/handlers/design/run.ts` | type-only import | unchanged |
| `main/handlers/devices.ts` | namespace reference only | unchanged |
| `main/handlers/diagnostics.ts` | value-load candidate | changed |
| `main/handlers/form-fill.ts` | namespace reference only | unchanged |
| `main/handlers/index.ts` | type-only import | unchanged |
| `main/handlers/local-runs-main.ts` | namespace reference only | unchanged |
| `main/handlers/peer-hosts.ts` | namespace reference only | unchanged |
| `main/handlers/phase2.ts` | namespace reference only | changed |
| `main/handlers/provider-catalog-handlers.ts` | type-only import | unchanged |
| `main/handlers/providers.ts` | namespace reference only | changed |
| `main/handlers/shortcuts.ts` | namespace reference only | unchanged |
| `main/handlers/terminal.ts` | namespace reference only | unchanged |
| `main/handlers/tts.ts` | namespace reference only | unchanged |
| `main/handlers/workspaces.ts` | type-only import | unchanged |
| `main/index.ts` | value-load candidate | changed |
| `main/linux-graphics-flags.ts` | value-load candidate | unchanged |
| `main/platform.ts` | value-load candidate | unchanged |
| `main/runtime-profile.ts` | value-load candidate | unchanged |
| `main/services/application-menu-core.ts` | type-only import | unchanged |
| `main/services/bot-computers/rfb-screen-main.ts` | type-only import | unchanged |
| `main/services/bot-connection-setup.ts` | value-load candidate | unchanged |
| `main/services/browser/import.ts` | type-only import | unchanged |
| `main/services/browser/permission-policy.ts` | type-only import | unchanged |
| `main/services/browser/service.ts` | value-load candidate | changed |
| `main/services/chat-attachment-protocol.ts` | value-load candidate | unchanged |
| `main/services/chat-generation-owner.ts` | namespace reference only | unchanged |
| `main/services/custom-schemes.ts` | value-load candidate | unchanged |
| `main/services/external-editors.ts` | value-load candidate | unchanged |
| `main/services/gemini-live/display-capture-acceptance.ts` | value-load candidate | unchanged |
| `main/services/gemini-live/display-media-contract.ts` | namespace reference only | unchanged |
| `main/services/gemini-live/service-main.ts` | value-load candidate | unchanged |
| `main/services/generative-ui-protocol.ts` | value-load candidate | unchanged |
| `main/services/inbox-dock-badge-main.ts` | namespace reference only | unchanged |
| `main/services/local-speech-worker-host.ts` | type-only import | unchanged |
| `main/services/local-speech.ts` | value-load candidate | changed |
| `main/services/main-window-state.ts` | type-only import | unchanged |
| `main/services/provider-auth-owner.ts` | namespace reference only | unchanged |
| `main/services/renderer-document-owner.ts` | namespace reference only | unchanged |
| `main/services/startup-ipc-admission.ts` | type-only import | unchanged |
| `main/services/studio-assets/protocol.ts` | value-load candidate | unchanged |
| `main/services/subagents/subagent-inference-process.ts` | value-load candidate | changed |
| `main/windows/main-window-options.ts` | type-only import | unchanged |
| `main/windows/pill-window.ts` | type-only import | unchanged |
| `renderer/preload-pill.ts` | value-load candidate | unchanged |
| `renderer/preload.ts` | value-load candidate | unchanged |
| `scripts/gemini-live-electron-spike.mjs` | value-load candidate | unchanged |
| `scripts/gemini-live-google-acceptance.mjs` | value-load candidate | unchanged |
| `scripts/linux-electron-role-probe/main.cjs` | value-load candidate | unchanged |
| `scripts/run-foreground-file-tools-smoke.mjs` | value-load candidate | unchanged |
| `scripts/smoke-foreground-file-tools.ts` | value-load candidate | unchanged |

## Startup cancellation fixture follow-up

2026-11-06: the UI lane's unchanged platform test failed with an empty PID parse (59 passed/one failed; all26UI cases passed). The child opened the final PID path before writing/closing its buffered contents, while the parent treated existence as readiness. The fixture now closes a temporary file in the same directory and atomically renames it to the final path. Production lifecycle code, deadlines and cancellation/reaping/unrelated-process assertions are unchanged. The existing behavioral case covers the correction; no assertion was weakened and no retry was added.

Platform focused cancellation test and all57Rust tests pass (`/tmp/rune-platform-startup-fixture-focused.log`, `/tmp/rune-platform-startup-fixture-full.log`). These are platform-tree results; the UI branch's extra tests remain separate until integration. Fresh independent GPT-6.1 Sol high reviewer `startup_fixture_review` accepted commit `b40b2570dcfaf5ea9e63705c6e40ee475e0fcf6d` with no actionable findings. It also confirmed root's exact fast-forward to the same tree `a1fc1ede2e14dc63bf32f4bfbc8131133d123059` and root focused cancellation1/1 log (`/tmp/rune-integrated-startup-fixture-focused.log`). Review was read-only; the reviewer inspected source/logs and did not rerun tests or builds. Acceptance covers this fixture correction only.
