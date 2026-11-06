# Rune UI Round 0 catalog

2026-11-06. Lane B, `feature/rune-port-ui`, seed `b8c3a0da1d5a71724908d766acbebfb2b156fc85`. This is a source inventory and runnable comparison spike. It is not full screen/state completeness or parity acceptance. No production UI styling, host behavior, transport, schema, manifests or installed application changed.

## Frozen sources and coverage

A is [Electron bc663001](https://github.com/sambitcreate/aiden-agent/tree/bc663001f5efe88e94d26be8d2e7828ed92cfec4), the accepted initial reference. B is [observed main f7dc35c0](https://github.com/sambitcreate/aiden-agent/tree/f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc), pending root's reconciliation decision. Never label the seed as current main. The production renderer is unchanged from A to the seed, but capture-reference.sh exports the exact frozen reference into the disposable Space anyway. Protocol 53 versus 59 is a cross-lane reconciliation dependency, not a UI-owned change.

[ui-source-inventory.json](ui-source-inventory.json) contains all 340 A and 353 B renderer production TSX paths, blob IDs, source links, named exports and an explicit family assignment. It includes all 15 routes at both refs, all 23 A and 25 B settings section IDs, onboarding gallery IDs and Bot subpages. The 209 renderer delta entries include tests and shared TS files and retain every addition, change and deletion. Every delta invalidates affected evidence until outcome review. This enumeration is coverage accounting, not a behavioral source-grep test. Helper JSX and controls are not automatically separate screens; `UI-SHARED` entries need reachability/state review as their owning screen is implemented.

Regenerate without moving branches:

```sh
python3 packages/rune-macos/tests/ui-parity/inventory.py --output docs/plans/rune-port/ui-source-inventory.json
```

## Required screen families and outcomes

Every row requires light/dark, default/minimum size, empty/populated/long content, loading/disabled/error/active variants where applicable. Every overlay needs keyboard traversal, Escape/cancel, focus restoration, accessible name/role/state and reduced motion. The IDs below group future scenario IDs; an inventoried family does not mean every state has been specified. Current native gaps remain explicit.

| ID / screen family | Electron owning entries, relative to frozen source roots | Required distinct outcomes/states | Rune Round 0 |
| --- | --- | --- | --- |
| UI-SHELL / navigation and windows | `renderer/main/root-view.tsx`, `chat-layout.tsx`, `renderer/components/sidebar/`, command palette and titlebar controls | New Agent, grouped chats/workspaces, history, search/no matches, Inbox, sidebar widths/collapse/resize/scroll, menus, shortcuts, windows, toasts/error boundary | Partial flat chat list/search; no equivalent toolbar, Inbox, history/menu architecture. No shell fidelity pass |
| UI-ONBOARDING / first run | `renderer/components/onboarding-flow.tsx`, `onboarding-bots-step.tsx`, `onboarding-feature-gallery.tsx`, `onboarding-art/` | Profile editing/validation, provider choice/key/OAuth/custom/discovery/error/cancel, Bot consent/setup/skip, tour gallery hover/focus/reduced motion, Usage data notice | Host-choice and server/provider setup only. Profile, Bot and gallery screens missing. Captured first-run comparison explicitly differs |
| UI-CHAT / new chat and transcript | `renderer/main/chat-pane.tsx`, `remote-chat-view.tsx`, `renderer/components/composer.tsx`, transcript components | Draft scope, create/send, stream/thinking/activity, Markdown/code/math/tables, copy/selection, editing/fork/retry, attachments, queue, Stop, compaction/cutoff/recovery, scroll follow/jump, title/edit/history/reopen/search | Basic text/Markdown, model choice, one-time approval and Stop exist. No queue/fork/attachments/compaction UI. Core settled chat pair captured; no interaction parity claim |
| UI-CONSENT / questions | `renderer/components/ask-user-question-composer.tsx`, recap/expiry-notice components, `renderer/shared/ask-user-question.ts` | Single/multiple questions, single/multiple selection, free text/Other, required validation, review/submit/cancel, pending/busy/stale/already-answered/revoked/terminal/restart | No question state or response action. Early gate blocks exposure until A/C/UI agree a complete round trip |
| UI-CONSENT / approvals | `renderer/components/chat-approval-card.tsx`, specialized approval bodies and `renderer/shared/tool-approval*` | Exact command/file diff/long scroll/show-all, safe initial Deny focus, one-time/session/workspace scopes, subagents/schedules/computer/web forms/classifiers, busy/error/stale/terminal/revocation | Generic Allow once/Deny only. Rich typed bodies/scopes missing. Local unsupported card must not direct to an imaginary host UI |
| UI-WORKSPACE / workspaces and worktrees | Workspace chooser/settings/dialogs and sidebar menus | No workspace/folderless/project, choose/add/rename/remove, access and Full access consent, skill/connector off-list, branch/worktree choice on send, missing/deleted folder | Select/add local folder only. No workspace settings/full access/Git workflow parity |
| UI-FILES / editor and attachments | Files tree/editor and attachment components | Symlink-safe index/search, empty/missing/binary/large, narrow list/detail, dirty/save/conflict/discard/reload, external editor; file/image paste/drop/remove/previews | Missing |
| UI-GIT / review and compare | Review/diff/branch/commit/push components | Clean/not repo/loading/error/binary/truncated, per-file diff, branch compare, snapshot-checked commit, explicit push and indeterminate recovery | Missing. No assumed native Git panel |
| UI-BROWSER / browser and annotations | `renderer/components/browser-panel.tsx`, browser controls and overlays | Tabs/address/navigation/history/back/reload/loading/error/crash, popups/downloads/origins/permissions, annotations, keyboard/focus, CDP tools | Missing; platform Chromium ownership/engine spike is prerequisite |
| UI-TERMINAL / PTY | `renderer/components/terminal-drawer.tsx` and terminal tabs | Start/select/resize/scroll/selection/copy, keyboard/IME, command input, close/restart/exit/disconnect, cwd/workspace ownership | Missing; platform PTY/engine decision pending |
| UI-ARTIFACTS / generated content | Inline visual, artifact, workspace-artifact and preview components in JSON | Render/save/export/selection, live versus static, load/error/unavailable, safe external actions, tabs and focus, untrusted content containment | Missing |
| UI-DESIGN / Studio | `renderer/design/design-route.tsx` and JSON entries | Feature gating, project list/new/open/delete, canvas/draft/state/tool changes, narrow layouts and recovery | Missing; feature-gated references stay in inventory |
| UI-IMAGES / image Studio | `renderer/images/images-route.tsx`, image generation/history/previews | Provider setup explicit fetch, workflows/generate/edit, progress/cancel/error, result/history/save/delete, content and credential boundaries | Missing |
| UI-BOTS / Bot workbench and Inbox | `renderer/main/bots-view.tsx`, `renderer/main/bots/**`, sidebar Inbox | Create/profile/instructions/advanced/memory/learning/activity/interruptions, chat/browser/computer, grants/routines/wakeups/delete, busy/stale/errors, named peers/open work/plans/allow lists/watches | Missing; current B expands Bot states materially |
| UI-SCHEDULES / scheduled tasks | `renderer/components/scheduled-tasks-view.tsx`, schedule editors/approval bodies | List/search/create/edit/pause/resume/run/delete, cadence/timezone/access/model/notifications, scheduler off, next run, approval and errors | Missing |
| UI-PROFILE / profile and memory | `renderer/main/profile-view.tsx`, memory controls | Profile/avatar/name, memory browse/create/edit/delete/import/export, scoped storage/errors | Missing |
| UI-LIVE / Aiden Live | Live pill/HUD and `gemini-live-settings.tsx` | Availability/button visibility, connect/listen/speak/approval/error/close, interruption and voice consent | Missing |
| UI-VOICE / dictation and read aloud | Composer dictation, voice/tts controls, dictation window | Tap/hold/both, microphone consent, local/cloud setup/download, recording/transcription/error/cancel, text insertion/selection, TTS play/pause/stop | Missing; native OS/account tests required |
| UI-COMPUTER / computer and Bot computers | Computer controls/settings, Bot Computer tabs and base screen | OS permissions, capture/control/sign-in, manual pinned setup/update/progress/error, base vs Bot identity, start/stop/watch/takeover | Missing; no automatic download/start implied |
| UI-DEVICES / simulators | Device/simulator environment and settings entries | Platform gating, list/unavailable, choose/start/stop/refresh/stream/controls, permission failures, focus | Missing; physical/simulator evidence separate |
| UI-REMOTE / paired hosts | Remote chat/new/Bot routes, connection and peer-host settings | Pair/code/discovery/trust/revoke, wrong cert/origin, offline/reconnect/replay, ownership/control grants, concurrent devices, remote capability gates | Basic endpoint/code/payload and chat. No complete peer manager or mobile UI contract acceptance |
| UI-SETTINGS / all destinations | `renderer/main/settings-view.tsx`, `renderer/shared/settings-section.ts`, `renderer/components/settings/**` | Search/deep links/back, settings cards/group/tab navigation, all destination states below | Native host/server/provider form is not a Settings implementation |
| UI-SHARED / controls, marks and overlays | Remaining source-linked JSON entries, `renderer/components/ui.tsx`, `renderer/styles.css`, `renderer/shared/appearance.ts` | Squircle controls, semantic fills/focus, fields, lists/radio/switches/menus/dialogs/popovers, provider marks, empty/loading/error/reduced motion and all presets/type sizes | Default Aiden palette and partial theme adapter. Presets/type-size/menu/dialog/component parity unknown |

Paths are not proof of registration. The paired first fixture exercises production Electron UI and native production view code; it does not test all functions in these entries.

## Routes

The exact route list is `/`, `/chat/$chatId`, `/profile`, `/scheduled`, `/bots`, `/bots/$botId`, `/bots/$botId/chat`, `/host/$hostId/chat/$chatId`, `/host/$hostId/bots/$botId/chat`, `/host/$hostId/new`, `/design`, `/design/$projectId`, `/images`, `/images/$workflowId`, `/settings`. Both refs have these 15 paths. Search parameters add settings tabs, Bot subpages and image views, so equal route counts do not imply equal UI.

## Settings destinations and state expansion

All sections need saved/unsaved, unavailable, loading, validation/error and keyboard/state coverage when the implementation exposes them. Fetch/install/sign-in/download must remain explicit and foreground-only. Secrets never enter captures. Settings follow the shared headings, grouped fills, inset separators and trailing controls. Memory uses the SD-card mark.

| Section IDs | Reference controls and required state branches | B delta / native gap |
| --- | --- | --- |
| providers | Built-in/custom provider key/OAuth/agent install, manage/delete/test/models/default/thinking, failure/cancel, manual catalog updates | Provider display/auth changed. Native limited selected-provider sign-in form only |
| modelData | Model Pad arrangement/ranking, model details, manual AA/OpenRouter fetch/key/error/offline cache | No native screen |
| limits | Spending/retry/rate limits/context/compaction/cache, validation and in-flight state | B consolidates Context & Limits; no native screen |
| skills | Directory/search/install/remove/enable/scopes/by-name/unavailable | B content/layout changed; no native screen |
| mcp | Saved/catalog/custom connectors, sign-in/test/connect/disconnect, encrypted env launch review, unavailable app alternatives/scopes | B exposure/launch policy changes; no native screen |
| websearch | Automatic/fixed routes, providers and privacy/key config | B changed; no native screen |
| imageGeneration | Provider keys, fixed manual catalog fetch, model list/selection/history | B changed; no native screen |
| telegram | Explicit connect/auth/bot routing/permissions, failure/disconnect | B changed; no native screen |
| remoteAccess | Host control/pairing/access modes/LAN/Tailscale/revoke/network/status | A Connections wrapper removed in B; B Control this device tab. Native client pairing is a different task |
| peerHosts | Pair/control other hosts, trust/remove/offline/permissions | New section ID in B; no native screen |
| approvals | Remembered exact action/file grants and revoke, empty/filter/stale/error | B moves under Bots & Approvals; no native screen |
| appControls | Chat setting actions, availability/consent and local/paired-device restrictions | New section ID in B; no native screen |
| computerUse | Beta enable/explain/OS consent/status/error/permissions | B changes; Mac-only reference capture pending |
| bots | Global Bot policy/approvals/limits/notice | B changes whole-plan/allow-list behavior; no native screen |
| botComputers | Pinned base setup/update/element control, disk/download/start/status/error | B changes base management; no native screen |
| simulator | Xcode/device availability, controls/visibility/setup/manual operations | B changes; no native screen |
| memory | Read/edit/delete/scopes/import/export/memory switch | B changes; no native screen |
| scheduledTasks | Scheduler switch/notifications/list/edit/run/approval | No native screen |
| geminiLive | Enabled/button visibility/readiness/audio/actions/shortcut | B changes; no native screen |
| voice | Dictation mode/provider/permission/models/cloud/download/progress/lexicon | No native screen |
| tts | Provider/voice/design/replication/key/playback/privacy | B changes; no native screen |
| links | Internal/external browser behavior and default handlers | B renders AppearanceSettings under links; separate links implementation still exists. Do not infer removal solely from file presence |
| shortcut | Command list/filter/change/conflict/reset/global shortcut | B restructures shortcuts/dictation controls; no native screen |
| appearance | Palette/preset/type-size/font/motion/sidebar/chat width/window/dock/links | B regrouping changes navigation; native light/dark toggle only |
| about | Version/update/diagnostics/Usage data/what is sent/export/help | B diagnostics changed; no native screen |

## B changes that invalidate A evidence

- Settings changes from Agent/App navigation to grouped pages/tabs. `peerHosts` and `appControls` become section IDs. `limits` adds context/compaction. Connections wrapper is deleted, while remote access and peer-host pages remain. `assistant-settings.tsx` is also deleted. Existence of the old file is not a shipped-feature promise.
- Bot subpages expand from instructions, advanced, memory, chat-activity, interruptions and learning to also open-work and allowed. New connector watches, open-work journal, routine model choices, named Bot peers and plan/allow-list states need distinct error/restart/authority variants.
- Onboarding adds four code-drawn gallery entries for Bot watches, open work, routine models and peers. Bot copy now explains bounded whole-plan approval. Changed gallery/profile/provider setup invalidate those captures.
- Approval scope wording now routes to Bots & Approvals. Remote stream/activity, connection state, model/provider display, diagnostics, voice and simulator changes require paired outcome review. The complete path delta remains in JSON; no file-only classification grants pass credit.

## Runnable comparisons

See [ui-scoring-rubric.md](ui-scoring-rubric.md) for the candidate numerical tolerances, deductions and independent review requirements. Commands run from this worktree:

```sh
python3 packages/rune-macos/tests/ui-parity/capture-native.py
bash packages/rune-macos/tests/ui-parity/capture-reference.sh bc663001f5efe88e94d26be8d2e7828ed92cfec4
bash packages/rune-macos/tests/ui-parity/capture-reference.sh f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc
python3 -m unittest discover -s packages/rune-macos/tests/ui-parity -p 'test_*.py'
```

Native captures use the Cargo example importing production ui.rs/theme.rs, with no coordinator/setup/poll hooks and no real profile/server. Electron capture uses the repository's disposable E2E HOME/config, synthetic loopback provider and analytics-off launch in `CUA_SPACE=rune-ui`. Exact-ref snapshots live only in that lane's disposable Space; the host worktree never checks out another ref. Do not run a build and tests of that artifact concurrently. Pillow 13 was available locally for `compare.py`; it is optional diagnostics, not a new package pin.

Capture tools publish immutable `runs/<run-id>/` directories and replace only `latest.json` after validating the complete run. Read that pointer to find current evidence. A failed transfer, missing fixture, mismatched run/ref receipt or partial native render returns failure and retains earlier successful runs unchanged. Failed staging folders remain diagnostic output. Legacy flat output files are never current-run evidence. Reference publication requires Python3.12 or newer for safe tar extraction.

Eight native stills cover onboarding/providers/chat/minimum chat in light/dark. Each frozen Electron ref requests the same eight stills, plus geometry, effective typography/colors, visible controls and ARIA snapshots. Full normal motion, presets/type sizes/long histories, native questions and structured approvals, Mac reference pairing, VoiceOver/CJK/Retina/multiple displays and hardware/account behavior remain unverified. No still or ARIA export replaces those gates.

## Coordination and next slice

Requests are in the shared `requests/ui-round0-boundaries.md`. Root must settle native question/approval IDs, typed bodies, answer payloads and busy/stale/cancel/restart semantics with host/platform before exposing them. Browser/terminal controls wait for the platform engine decisions. Root owns manifests, main reconciliation, source-reference advance and plan/index updates. Lane B will wait for the next accepted checkpoint after this bounded spike; this catalog does not independently satisfy the entire Round 0 integration exit gate.
