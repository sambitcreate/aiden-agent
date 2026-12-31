# Computer Use integration

## Decision

Aiden uses Cua's external Rust `cua-driver` process through its native MCP
stdio transport. Aiden does not reimplement capture, accessibility, pointer,
keyboard, or window automation in Swift. The Electron main process is the
model adapter. A small authenticated Rust broker/bridge is only the macOS
permission, transport, and lifecycle boundary; it implements no capture or
input behavior.

Hermes established the useful model-facing shape: one `computer_use` function,
capture modes `som`, `vision`, and `ax`, element-first actions, background input
by default, explicit approval for mutation, and Pi/provider-aware image results.
Aiden preserves that contract while changing the process and release policy to
fit a signed desktop product.

## Driver release policy

Aiden pins both the macOS universal `cua-driver` 0.84.1 artifact (for Computer
Use on macOS) and the Linux arm64 `cua-driver` 0.84.1 artifact (for Linux Bot
computers in Lume) from tag `cua-driver-rs-v0.84.1` (published 2026-12-22) and
source commit `7146d0d8ae3869bc5ddff8738603231f3a50bcbc` (upgraded from 0.38.0
on 2026-12-22; 0.38.0 replaced 0.36.0 on 2026-11-24; 0.36.0 replaced 0.34.1 on
2026-10-19; 0.34.1 replaced 0.8.3 on 2026-10-09).
The exact URL, archive byte size, archive SHA-256, extracted binary byte size,
and binary SHA-256 are recorded in `resources/computer-use/cua-driver-artifact.json`
(macOS universal) and `resources/computer-use/cua-driver-linux-arm64-artifact.json`
(Linux arm64). The macOS release archive holds five signed files (CLI, cursor
theme, SDK dylib, Node runtime, C header), and the Linux arm64 release archive
holds the five Linux counterparts plus `wayland-helper/`; Aiden vendors only
the top-level `cua-driver` executable and rejects any other staged entry. The
security-critical binary hashes, sizes, Cua signing identifier, and Cua Team ID
are also compiled into Aiden (`scripts/computer-use-signing-pins.mjs`,
`main/services/computer-use/binary.ts`,
`rust/crates/aiden-computer-use/src/binary.rs`) and the Rust broker rather than trusted
from those mutable JSON files. A driver of the
wrong size is refused before it is hashed or run. Driver updates happen only in reviewed Aiden
releases.

The runtime never executes Cua's moving installer, never resolves a production
driver from `PATH`, never follows an executable path returned by the driver's
manifest, and never invokes its self-updater. Upstream telemetry and update
checks are disabled in every child process, including upstream's
`DO_NOT_TRACK=1` opt-out, which takes precedence over persisted driver
configuration. The broker also starts the driver with
`CUA_DRIVER_DISABLE_RUN_SCRIPT=1`, so 0.35+'s on-by-default `run_script`
(sandboxed JavaScript that drives the driver's own tools) is not offered; it,
the `run_steps` batch tool (with its `run_actions` alias), 0.37's `get_guide`
skill-pack reader, browser tools (`browser_select`, `browser_motion_policy`,
etc.), 0.84.1's `agent_display`, `set_agent_cursor_badge`, and
`parse_visual_regions`, plus the packed surface tools (`apps`, `computer`,
`browser`, `recording`) are all denied by the broker and filtered from the
catalog the model sees. The broker's environment allowlist never forwards
`CUA_DRIVER_ALLOW_BRIEF_FOREGROUND` (daemon-level brief-foreground drag
auto-escalation, off by default), `CUA_DRIVER_FAST_PATH`,
`CUA_DRIVER_DISABLE_SCREENCAPTURE`, `CUA_DRIVER_RS_INHERITED_SOCKET_LOCK_FD`,
`CUA_DRIVER_MANAGED_POLICY_FILE`, `CUA_DRIVER_ALLOW_CAPTURE_CONSENT_ALERT`, or
`CUA_DRIVER_DISABLE_UNRESTRICTED`, preserving Aiden's explicit foreground
approval and pinned `ActionResult` contract. `PreventUserIdleDisplaySleep`
(`CUA_DRIVER_KEEP_DISPLAY_AWAKE`, default 600 s idle window after tool calls)
stays at its upstream default: it only defers idle display sleep while an agent
is actively working and never wakes a sleeping display or bypasses a lock.
In 0.84.1 bare `cua-driver mcp` defaults to a packed `computer` surface, while
both `--embedded` and `--socket` stay on the full tool catalog; no CLI flags
used by Aiden (`mcp --embedded --direct --host-bundle-id`,
`mcp --embedded --socket`, `serve --socket --pid-file --no-overlay
--no-permissions-gate`) were removed between 0.38.0 and 0.84.1. The MIT notice
ships beside the helper.

Since 0.36 the driver caps screenshots at 1366 px on the long edge by default
(0.34 used 1568); Aiden passes `max_image_dimension` only when the model asks
for a different cap. When the pinned schema advertises `screenshot_format` and
`screenshot_quality` (macOS 0.84.1), Aiden requests JPEG at quality 80 by default
to reduce token and IPC overhead, falling back to PNG when a platform schema
omits those fields (Linux 0.84.1). Since 0.37 macOS window screenshots also exclude the
user's pointer (#5480), and Electron background drags deliver through the main
process (#5351). Captures request `tree_format: "elements"` for `som` and
`ax` (0.35+ returns a lean markdown tree otherwise) and `"markdown"` for
`vision`, and forward optional `query` (substring / `a|b` filter, max 256 chars)
and `max_depth` (`1–64`) for `som`/`ax` reads while surfacing bounded read-only
`observations` and `observations_truncated` when present; items of a closed menu
are not in a capture, so the model opens menu items with the `menu` action and a
path. `type` refuses text that contains a line break or tab, because 0.35+ sends
those as Return and Tab; the model sends Return or Tab with the `key` action as
its own step. When `type_text` declares `literal`, Aiden sends `literal: true` so
the driver never strips trailing XML closing tags behind the approval summary.
Capture by app sends `list_windows({app})`, which the driver filters by app-name
substring or exact bundle identifier; direct `list_windows` calls also accept
optional `pid` (capped at 32-bit `2_147_483_647` alongside `capture`), `app`,
and `on_screen_only: true` filters, and `list_apps` accepts `running_only: true`
to omit stopped installed apps.

Target/snapshot lifecycle and key-repeat execution are modeled as explicit pure
discriminated-union state machines in `main/services/computer-use/state-machine.ts`
(Rust: `rust/crates/aiden-computer-use/src/state_machine.rs`):

- **Target & snapshot lifecycle (`TargetSnapshotState`):** `none` → `bound`
  (active window with capture preferences `{ preferredAfterMode, maxImageDimension }`
  but no element tokens or screenshot frame) ↔ `captured` (elements and optional
  `ScreenshotFrame`). On macOS (`darwin`), a full read-only `ax` re-read of the
  same unmutated window preserves the prior screenshot frame only while the
  window size stays within 0.5 pt (matching `cua-driver`'s `SnapshotCache`); on
  Linux, `ax` always retires the screenshot frame (matching upstream Linux
  `publish_for_session` with `window_size = None`). `ax` captures, `changes_only`
  diffs, and same-window `focus_app` calls preserve capture preferences
  (`preferredAfterMode` and `maxImageDimension`) for subsequent `capture_after`
  reads, while degraded text-only `vision` captures stay on `som` for
  `capture_after`.
- **Key repeat execution (`KeyRepeatState`):** `ready` → `running` → `completed`
  | `failed_before_input` | `partial_failure`. `key` accepts `repeat` (`1–20`)
  and sends `post_action_wait: "none"` on intermediate steps (`step < total - 1`)
  and on any mutation with `capture_after: true` (when the schema declares it).
  Execution stops early on `suspected_noop` or `partial` (reporting `completed`
  and `stopped_early` so later presses never mask an earlier degraded outcome).
  Any failure after one or more presses already ran (`partial_failure`)
  invalidates the snapshot, updates focus facts, and raises `execution_unknown`
  stating how many of the requested presses already ran.

The Rust app keeps one more fact across reads: once a window showed a password
field, a `query` or `max_depth` read (or one cut at `max_elements`) that no
longer lists it does not clear the password warning on the next approval card.
Electron clears it.

An optional `changes_only` capture (not with `vision`) sends `since` with the window's previous snapshot and returns the driver's diff rows or `no_change` without element numbers. Either way the previous numbers are
cleared and the model takes a full capture before acting by number, because
upstream prunes unrendered echo text rows while keeping their indices and its
`no_change` ignores reindexing, so indices can shift under `no_change`. On `no_change` the driver's `focused_element` row is passed through.
In 0.84.1 `start_session` uses a closed schema (`additionalProperties: false`,
`capture_scope` and `session.capture_scope` removed, `cursor_badge` added),
`get_window_state` drops the deprecated `capture_mode` and `max_dimension`
arguments and adds `screenshot_format`/`screenshot_quality` plus read-only
`observations` and `ui_tree_revision`, `invoke_menu` advertises `delivery_mode`
and `input.delivery_mode`, `ActionResult` adds `committed` (`committed` |
`not_committed` | `unproven`) and bounded `hint` (max 400 chars, surfaced on
non-refused results too), and `list_windows` tags macOS window-sharing
indicator overlays with `kind: "window_sharing_indicator"` (which Aiden omits
when normalizing windows). On macOS/Linux 0.84.1, refusal codes mapped by Aiden
include:
`write_not_applied` (the control read back unchanged, so choose another route),
`window_not_key` (focus or document menu context not confirmed, including
sibling-window `invoke_menu` guard), `target_focus_unconfirmed` (`press_key`
target-focus check, mapped alongside `window_not_key` to `focus_unconfirmed`),
`input_interrupted` (focus left the target window mid-input; invalidates the
capture because partial input may already have run),
`foreground_unavailable` (driver could not confirm foreground delivery;
invalidates the capture),
`primary_target_busy` (target is occupied by another input operation; nothing
sent, wait briefly and retry),
`client_not_bound` (window's client backend is not bound for input; nothing
sent),
`stale_revision` (UI tree changed since the previous capture; invalidates the
capture and asks to capture again),
`screen_locked` (locked-screen / screen-saver refusal, which invalidates the
capture and asks the user to unlock without offering a foreground retry, since
foreground input would reach the lock screen), `app_unresponsive` (the app's
main thread did not answer AX in time; invalidates the capture and asks the
model to wait and capture again), `security_prompt_protected` (a system
security or consent prompt; tells the model not to interact with it and to wait
for the user), `user_busy` (the user is actively typing or dragging; retry in a
few seconds), `element_disabled` (control currently disabled; capture again or
use a menu/shortcut), `target_occluded` (another window or sheet of the same
app covers the target point; invalidates the capture),
`automation_consent_required` (macOS Apple Events Automation consent required,
mapped to `permission_required`), `save_indeterminate` (Save Automation timed
out or was unconfirmed, mapped to `execution_unknown`),
`select_menu_would_raise_window` (background web `<select>` click refusal,
which keeps the capture and steers the model to `set_value`),
`invalid_element_token` (mapped alongside `stale_element_token` to
`stale_element`), `window_target_mismatch`,
`desktop_coordinate_scope_required`, and `element_bounds_unavailable` (window
target refusals), and `background_unavailable`. Aiden reads
`background_unavailable` by its `reason` and `effect`: reason
`windowserver_connection_invalid` (a daemon with no valid WindowServer
connection; nothing was sent) is reported as `permission_required` with the
setup text, not a foreground retry; reason `drag_and_drop_session` with effect
`no_drop` (the drag's press and moves were posted and released at once) and any
other effect besides `refused` invalidate the capture and ask the model to
capture and check before any foreground retry (`drag_released`, or
`execution_unknown` for a non-drag action); anything else (including
`popup_menu_would_raise_window` and `context_menu_would_raise_window`) offers
the approved foreground retry. On refused `ActionResult` payloads Aiden also
reads top-level recovery `hint` when `error.hint` is omitted, while omitting
raw driver `next_call` tool names from the consolidated `computer_use` surface.
The remaining mappings stay forward-compatible:
`windowserver_connection_invalid`, `permission_required` and
`direct_capture_consent_required` as codes (reported as
`permission_required`), `electron_main_process_unavailable` (foreground
retry), and `foreground_partial_unknown` (Linux/Hyprland only; an unknown
execution outcome).

Upstream publishes a cosign (Sigstore) bundle beside each release asset. The
pinned archive SHA-256 stays the authority; `npm run computer-use:vendor --
--verify-sigstore` additionally verifies the bundle against the exact
`cd-rust-cua-driver.yml` release-workflow identity when `cosign` is installed.

The kernel launch requirement embedded in `darwin_security.m` is generated from
the reviewed pins by `node scripts/generate-cua-launch-requirement.mjs`
(`--check` verifies the checked-in bytes, `--write` rewrites them; update the
length and SHA-256 pinned in `driver.rs` afterwards). The generator uses Apple's
LightweightCodeRequirements encoder and reproduces the former 0.8.3 bytes
exactly.

Every upstream `cua-driver-rs` release, including the pinned 0.84.1, is marked pre-release. Aiden treats
Computer Use as a gated beta until the real-driver smoke matrix and release
signing checks in Phase 4 pass. The bare universal asset carries Cua's valid
Developer ID signature (`YCK386LBJ7`) but Gatekeeper does not accept it as an
independently notarized executable. Packaging must preserve that upstream
signature and exact hash while signing the containing helper and complete outer
app with Aiden's identity, then notarize the complete release.

## Process boundary

The packaged helper is `Contents/Helpers/CuaDriver.app`. Its display name is
**Aiden Computer Use**, but its `CFBundleExecutable` is Aiden's small Rust broker,
not `cua-driver`. The untouched pinned driver remains a second executable inside
the bundle. No Swift code is used.

A direct CuaDriver.app wrapper is insufficient: any same-user process could
relaunch the already-granted app and drive its stdio or socket. The broker
therefore accepts no driver arguments or public privileged mode. Aiden directly
spawns the same signed Rust executable in unprivileged bridge mode with a
dedicated Node IPC socket on fd 3. The bridge authenticates the live Aiden main
process from that socket's full kernel audit token, verifies the exact enclosing
signed Aiden build through Security.framework's audit-token guest lookup, and
requires Aiden to remain its direct parent. Aiden separately validates the exact
child PID it spawned. The bridge and LaunchServices broker then mutually
authenticate their connected live processes, including the broker's exact
current-build code identity, before privileged transport begins. The bridge—not
Aiden—connects to and holds a separate broker-owned, one-shot launch lease; the
broker authenticates that lease's full audit-token identity before publishing
its control socket, and the bridge verifies that the lease and control sockets
belong to the same broker process incarnation. Lease EOF revokes the entire
broker group. Aiden never connects to or accepts a pathname authentication
socket, so its authenticated endpoint cannot be transferred to impersonate it.
Static pathname checks and reusable numeric PIDs are not treated as live-process
authentication.

After authentication, the broker:

1. starts the pinned driver as
   `cua-driver mcp --embedded --direct --host-bundle-id com.sambitcreate.aiden-agent.cua-driver`
   with anonymous stdin/stdout pipes, so the driver's permission report names
   the separately granted signed broker that owns TCC responsibility. Since
   0.34, embedded `mcp` requires either a private `--socket` service or
   `--direct`; Aiden uses `--direct` so the MCP child owns its runtime and no
   pathname socket exists. Direct mode disables the driver's on-screen agent
   cursor overlay, which Aiden does not use;
2. establishes occupied broker and driver-supervision groups before any
   privileged child exists, then uses macOS's kernel-enforced launch requirement
   to admit only the reviewed Cua signing identity, Team ID,
   cross-architecture CDHashes, platform, and hardened code flags before the
   driver can execute its first user-space instruction; an independent watchdog
   stops the exact child by audit token, dynamically revalidates that process
   incarnation and path, occupies its private group, and resumes it only after
   the launcher has joined the same group;
3. parses the relayed MCP JSON-RPC and allows only initialization, tool catalog,
   health/permission/capture/enumeration, session lifecycle, and the explicit
   Hermes action-tool allowlist;
4. keeps every privileged pipe endpoint inside the authenticated chain and
   terminates/reaps the complete containment group when either peer closes.

The embedded driver intentionally ignores `check_permissions.prompt`. When the
user explicitly chooses **Request access** in Aiden, the authenticated broker
recognizes only the exact internal `check_permissions { prompt: true }` shape,
requests Accessibility and Screen Recording from its own LaunchServices-owned
host identity with Apple's public APIs, rewrites the driver call to a status-only
recheck, and grants no prompt authority to expanded or malformed calls. Aiden
then tears down that driver and checks readiness with a fresh helper so a stale
per-process TCC cache cannot report the pre-prompt state.

Since 0.34 the driver runs its live ScreenCaptureKit probe only on a prompting
call. Because the broker rewrites Aiden's prompting call to a status-only
recheck, the driver never receives one, so in embedded mode
`screen_recording_capturable` is always `null`
(`direct_capture_status: "not_checked"`). Since 0.36 upstream's prompting
`check_permissions` call also takes one tiny ScreenCaptureKit frame so the
direct-capture consent appears during the explicit grant rather than over the
user's window (#5352), and a bundle-identifier approval counts as that consent
(#5402). Whether the consent now appears during **Request access** in Aiden,
given the status-only rewrite, is unverified until packaged acceptance; if it
appears over the first capture instead, Aiden's fallback is unverified: the
macOS 0.84.1 driver does not send a `direct_capture_consent_required` code, so
the mapping that reports it as `permission_required` with the setup text is
forward-compatible only (Aiden does not yet reopen the readiness checklist
mid-chat). Readiness therefore rests on the
Accessibility and Screen Recording TCC preflight booleans; an explicit `false`
from a probe that did run still vetoes. This is weaker than the 0.8.3 live
probe: a stale preflight can report ready, after which the first screenshot
capture fails and the controller refuses pixel actions. Packaged acceptance
must confirm the report still carries `embedded: true` and
`attribution: "host"` under `--direct`.

An internal anonymous-pipe guard occupies the broker group and receives no
public arguments. Before calling Foundation or Security, the dormant launcher
forks a fallback sentinel and independent watchdog. The watchdog captures the
launcher's audit token and continuously inspects only its direct children while
`launchAndReturnError` is unresolved. Once the constrained child appears, the
watchdog stops that exact PID-version, validates it, and joins its private
process group. After Foundation returns the same PID, the launcher joins too.
Both then remain kernel occupants even if Foundation auto-reaps the driver. If
Aiden exits, the broker crashes, either peer disconnects, or either supervisor
dies, an occupant signals its current group with bounded TERM-to-KILL cleanup.
No delayed cleanup targets a cached numeric PID or PGID.

Public macOS APIs do not combine `NSTask.launchRequirementData` with an atomic
start-suspended/process-group attribute. During authority revocation the
watchdog therefore never kills a launcher whose launch call is still unresolved:
that could allow a child to commit just after the check. It keeps scanning and
contains any late child instead. If the OS call permanently wedges before
creating a child, an inert janitor may remain until that call resolves; it has no
MCP input or driver authority. This deliberate fail-closed tradeoff preserves
the kernel first-instruction requirement without private spawn SPI.

The broker never unlinks a caller-named path; Aiden removes only its own confined
temporary directory after the complete child boundary has exited.

There is no filesystem bearer, public daemon socket, or model-visible driver
credential. Mode 0700/0600 paths would not isolate a secret from another process
running as the same user, so Aiden deliberately uses no such secret-transfer
scheme. Each generation gets its own broker, bridge, embedded MCP child, random
driver session ID, serialized MCP call queue, selected window, and element-token
snapshot. Normal teardown makes a bounded best-effort `end_session` call. Abort,
timeout, or transport loss invalidates the generation and kills its whole driver
process group so an in-flight native action cannot finish later in a detached
daemon.

Provider credentials, OAuth tokens, Node/Electron injection variables, proxy
credentials, and dynamic-loader variables never cross either child boundary.
Cua recording/replay is not exposed because it persists complete tool arguments
and creates a broader filesystem/output surface than this integration needs.

Ad-hoc hot-reload builds cannot satisfy the packaged signing/team check and must
not claim the isolated TCC boundary. Unit/integration tests use a faithful fake
bridge; real permission acceptance is performed only with a team-signed
packaged app. Release packaging disables RunAsNode, Node environment options,
and CLI inspection, enables embedded ASAR integrity and ASAR-only loading, and
gives the Rust helper no Electron JIT or library-validation exceptions.

Computer Use requires macOS 14.4 or newer because that is the first supported
deployment target for the launch-requirement API used by this fail-closed helper.
The rest of Aiden may continue to run on its broader macOS range with Computer
Use unavailable.

## Guest lane in Bot computers

Bot computers (`docs/bot-computers.md`, "Guest driver lane") run the pinned
Linux arm64 `cua-driver` 0.84.1 binary
(`resources/computer-use/cua-driver-linux-arm64-artifact.json`) inside each
Bot's Debian 13 + XFCE virtual machine for element reads and element clicks
over AT-SPI:

- Set up and Update base verify the vendored Linux arm64 `cua-driver`
  executable on the Mac (regular non-symlink ELF aarch64 file matching the
  compiled byte size and SHA-256), copy it into the base VM over Aiden's SSH
  with `LICENSE.cua-driver.md` beside it, and re-verify its SHA-256 in the
  guest with `/usr/bin/sha256sum` before placing it in
  `~/.local/share/aiden/cua-driver/cua-driver`. The guest never downloads a driver,
  never resolves one from `PATH`, and never runs the installer or the
  self-updater.
- Aiden's broker stays on the Mac and is not copied: inside the guest the
  virtual machine is the boundary. A `systemd --user` service in the guest's
  logged-in XFCE session runs `cua-driver serve --socket <guest socket>
--no-overlay --no-permissions-gate` with the fixed environment (telemetry
  and update checks off, `DO_NOT_TRACK=1`, `CUA_DRIVER_DISABLE_RUN_SCRIPT=1`).
  AT-SPI accessibility works without macOS TCC grants or a manual live-view
  permissions step.
- Each session is one SSH child running `cua-driver mcp --embedded --socket
<guest socket>`. `CuaDriverSession` checks the exact 0.84.1 catalog,
  Aiden's allowlist and every required tool before any call, and
  `ComputerUseController` keeps the same denied tools, safety refusals and
  element-token binding as on the Mac. Its per-action access cards don't
  apply: the Bot's rules classify each call first, and the controller then
  authorizes it for that one call.
- A driver error or Take over ends that controller's generation; the next
  call starts a fresh session.
- A computer uses the guest lane only when the base's probe (a list of apps
  and a screenshot) passed for this exact pin. A new pin arrives only with an
  Aiden release; until the base is updated with it (Update base) and a Bot's
  computer is Reset, that computer stays on the screen lane.

## Phased delivery and review gates

1. **Foundation:** compiled artifact pins and vendor verification; absolute
   binary resolution; mutually authenticated Rust broker/bridge and process-group
   supervision; anonymous embedded MCP transport; strict MCP method/tool
   allowlist; filtered tool catalog and initialize/tools/start/end lifecycle;
   strict child environment; abort, timeout, disconnect, process-tree, fuse,
   signing, and serialized-call tests.
2. **Agent adapter:** the consolidated Hermes-compatible schema; capture and
   all action mappings; image/structured result normalization; capability and
   stale-element-token handling; action-aware approvals; model capability
   gating; cancellation and exact-target `capture_after`. Coordinate fields use
   homogeneous numeric arrays bounded to exactly two items so OpenAI-compatible
   providers receive object-valued JSON Schema `items`; runtime validation still
   independently requires two finite nonnegative values.
3. **Product surface:** persisted global enablement, a per-chat access card
   ("Use your Mac with Computer Use?": Deny / Allow in this chat, with Always
   allow in its menu) raised by the first call, and
   Always allow / Reset chat permissions in Settings;
   readiness/doctor/permission IPC; lifecycle cleanup.
4. **Release and acceptance:** isolated development output plus transactional
   distribution staging; mandatory Developer ID and notarization preflight;
   nested signature, staple, Gatekeeper, entitlement, fuse, and
   packaged-resource validation; privacy documentation; the full test suite;
   and an opt-in operator-driven real-desktop acceptance run on macOS against an
   isolated profile and two uniquely titled disposable TextEdit windows (a target
   window and a decoy window). The harness seeds both gates off, then uses the
   normal Settings, macOS TCC, per-chat access card, Stop, and quit paths with a
   capability-authenticated, loopback-only scripted vision/tool model—never a
   privileged test backdoor. It validates and owns the exact system TextEdit
   executable, correlates every result to its tool-call ID and exact PID/window,
   and verifies four outcome-based real-desktop checks against disk files, live
   TextEdit document state, host cursor and process probes, and correlated tool
   responses:
   - `textedit_saves_marker`: the target TextEdit file on disk changed and
     contains the expected typed and saved marker, and the scripted call
     sequence and access gates completed as expected.
   - `two_windows_isolation_and_cursor`: with both target and decoy TextEdit
     windows open, only the target window changed (the decoy is byte-for-byte
     unchanged on disk and its live accessibility capture retains its initial
     line without any target prefix) and the host mouse cursor position sampled
     before background `type` and after `cmd+s` did not move.
   - `stop_leaves_no_helper`: only the visible Stop control emits the
     content-free explicit user-Stop event (unmount/navigation cleanup cannot
     satisfy it), Stop reaps every package-owned broker and driver process while
     Aiden remains alive, and none remain after a normal app quit.
   - `denied_permission_changes_nothing`: denying Computer Use on the seeded
     denied chat returns Aiden's expected refusal response (failing closed if no
     correlated tool result arrived), records no grant, and leaves both the live
     TextEdit target window text (sampled via AppleScript) and the target and
     decoy files on disk unchanged.

   Every check row reports one of four statuses—`pass`, `failed`,
   `environment problem`, or `unsupported`—alongside the app version, pinned
   driver version, and macOS version. Report aggregation is fail-closed: a
   missing required check row, duplicate ID, unknown status, or version mismatch
   never counts as a pass. Failure cleanup actively TERM-to-KILLs only exact
   package-owned broker/driver and disposable TextEdit processes with PID-reuse
   checks.

The reproducible commands are:

```bash
npm run package
npm run package:verify
AIDEN_COMPUTER_USE_ACCEPTANCE=1 npm run test:computer-use:packaged
```

During preflight, before Aiden launches, the harness opens the disposable
TextEdit documents and reads their live text via `osascript` (Apple Events); it
prints an operator notice first and allows up to 120 seconds for the macOS
**Automation** prompt asking whether the invoking terminal or host app may
control **TextEdit** (denying Automation fails closed as an `environment
problem`). The acceptance command then intentionally stops for visible macOS
**Accessibility** and **Screen Recording** TCC decisions for **Aiden Computer
Use**, one **Deny** on the seeded `Computer Use acceptance (denied)` chat, and
one **Allow in this chat** on `Computer Use acceptance` (keep hands off the
mouse until the 30-second wait starts so the cursor check measures only
background `type` and `cmd+s` actions); the type, save-key, stale-click, and
decoy capture actions then run without further cards. On success it prints the
structured real-desktop report and writes an evidence-only receipt (schema
version 4, carrying the full `realDesktopReport` plus `appVersion`,
`driverVersion`, and `macOSVersion`) to
`build/computer-use-acceptance-receipt.json`, bound to the tested app's signed
CDHash, app-ASAR hash, bundle ID, and versions. On an unsupported host it prints
the structured `unsupported` report and exits non-zero without modifying any
existing receipt or creating a temporary evidence directory. On a supported host,
an opted-in non-pass run (including package, running-process, metadata, and
temporary-directory preflight failures) prints the structured report, retains
`real-desktop-report.json` with the temporary evidence (or reports the
retention failure if the temporary directory or report file could not be
written), and invalidates any old receipt. A new package or opted-in acceptance
run invalidates the old receipt. TCC grants are persistent macOS state and must
be revoked manually in **System Settings → Privacy & Security** if no longer
wanted: **Accessibility** and **Screen Recording** for Aiden Computer Use, and
**Automation** (controlling **TextEdit**) for the invoking terminal or host app.
Distribution uses `npm run dist`; it removes the old canonical output, builds in
staging, and promotes only verified current DMG/ZIP output. Its after-sign and
pre-promotion verifiers require Aiden's Developer ID Application identity, a
stapled ticket, and a successful Gatekeeper assessment. Pre-promotion also
validates and mounts the DMG read-only, extracts the ZIP privately, runs the full
package/notarization verifier on both embedded apps, and binds their bundle
versions, signed CDHash, and app-ASAR hash to the verified staging app. A receipt
for the development package is not evidence of a notarized distribution.

Freeze a phase only after its automated gates and independent reviews pass.
Operational evidence remains artifact-specific: no release is accepted until
`release:verify` passes that exact canonical distribution, and no packaged
Computer Use smoke is accepted until its identity-bound receipt exists.

## Non-negotiable safety rules

- Capture-derived AX/OCR text is untrusted application content, never system
  instructions.
- Capture, wait, and enumeration are read-only. Input actions require Computer
  Use access for the chat (a one-time access card or Always allow), independent
  of workspace permission; each action's grant is still bound to the exact
  target and consumed once.
- Foreground delivery is a distinct visible-risk approval and is unavailable
  unless the driver advertises the capability. Menu actions and modified clicks
  are always foreground. Drag (including a modified drag) defaults to the
  background since 0.36; Aiden offers a foreground retry, with its own
  approval, when the driver refuses with `background_unavailable` before any
  input (for example an Electron window). When a background drag starts a
  native drag-and-drop session the driver has already posted the press and
  moves and releases at once (`reason: "drag_and_drop_session"`, effect
  `no_drop`); Aiden then invalidates the capture and tells the model to capture
  and check before any foreground retry. Aiden never re-sends the drag itself. Drag still has no element endpoints: a named
  element becomes its center point.
- Turns nobody started from a window (unattended follow-ups, a paired
  device's turns, turns Aiden owes a chat) refuse `computer_use`. A
  [keep-going goal](keep-going-goals.md) round may use it only when it starts
  in a focused window that shows the chat on an unlocked screen; the round is
  then that window's own run, with the same access card, approval mode and
  lock-screen refusal as the person's message. Focus is checked only before the
  round starts, since Computer Use brings other apps forward; the window
  closing, reloading or showing another chat stops the round. A round without
  a window is refused the tool and the goal bar offers **Continue here**.
- Dangerous system shortcuts and destructive shell-like text are rejected
  before the approval prompt.
- Screenshots and base64 image payloads remain transient in the Pi tool loop;
  Aiden does not write them to its chat history or application logs. The
  selected model provider handles received content under its own data policy.
- Production does not accept an arbitrary driver path. Development cannot bypass
  the pinned hash and signing checks.
- The granted helper never accepts model-selected driver arguments, a public
  daemon mode, or a caller-selected cleanup PID/path. Unexpected transport loss
  invalidates and terminates the complete generation.

## Sources audited

- Hermes: `tools/computer_use/schema.py`, `tool.py`, `cua_backend.py`,
  `permissions.py`, and multimodal routing in `run_agent.py`.
- Cua: the 0.8.3, 0.34.1, 0.36.0, 0.38.0, and 0.84.1 release checksums, `Skills/cua-driver/EMBEDDING.md`,
  `WORKFLOW.md` and `MACOS.md`, the action-result contract, telemetry
  documentation, platform support, installer scripts, and release workflow.
  Re-audited for 0.84.1 (tag `cua-driver-rs-v0.84.1`, commit
  `7146d0d8ae3869bc5ddff8738603231f3a50bcbc`): macOS universal and Linux arm64
  release tarballs, `SHA256SUMS`, Sigstore bundles, Mach-O CodeDirectory
  CDHashes, `libs/cua-driver/contract/manifest.json`,
  `cua-driver-contract/src/{lib,inputs,outputs,window_id,windows}.rs`,
  `cua-driver-core/src/{action_target,background_input,delivery,expectation,health_report,post_action_wait,recovery_hint,security_prompt,session_tools,tool,ui_tree_revision,user_activity,window_state_view}.rs`,
  `platform-macos/src/tools/{bring_to_front,check_permissions,click,double_click,drag,get_window_state,health_report,hotkey,invoke_menu,list_apps,list_windows,menu_raise,mod,press_key,right_click,scroll,set_value,set_window_frame,type_text}.rs`,
  `platform-linux/src/{atspi/native,tools/{check_permissions,get_window_state,impl_}}.rs`,
  and `crates/cua-driver/src/{cli,main,serve}.rs`.
- Aiden: Pi agent/tool types, `llm-client.ts`, generic MCP manager, approval UI,
  config/chat persistence, Electron lifecycle, preload allowlists, and packaging.

## Linux managed payload preparation

Linux Computer Use remains disabled while its authenticated launch boundary is
implemented. `scripts/linux-payload-inventory.mjs` provides a reusable inventory
check for a finalized, trusted, quiescent payload tree. It records every regular
file and directory, including file hashes and modes, and rejects links and
special files. The expected inventory is external to the payload: nothing in the
payload is excluded from comparison.

```sh
node scripts/linux-payload-inventory.mjs compute /absolute/staged/payload /absolute/trusted/inventory.json
node scripts/linux-payload-inventory.mjs verify /absolute/staged/payload /absolute/trusted/inventory.json
```

Compute an expected inventory only after authenticating the release and completing
trusted extraction into isolated staging. A future privileged installer must protect
both the staged tree and expected inventory from hostile writers. Do not regenerate
an expected inventory from an installation whose integrity is in doubt: that would
accept its modified files. A matching attacker-supplied inventory proves nothing
about release identity. See [Linux package provenance](releasing.md#linux-package-provenance).

The inventory utility itself is not a privileged installer, immutable storage
mechanism, atomic filesystem security boundary, or live-process authenticator.
It does not inventory host libraries outside the supplied tree or constrain JIT.
Electron Builder adds files after afterPack, and package installation can alter
sandbox permissions, so the final intended generation must be inventoried rather
than assuming an earlier packaging-hook snapshot is complete.

`native/linux-managed-payload` supplies the next local-only preparation step. A
trusted operator can stage an already approved inventory into a private
root-managed store on an SELinux-enforcing host:

```sh
sudo aiden-managed-payload stage \
  --store /var/lib/aiden-managed-payload/store \
  --source /absolute/trusted/extracted-payload \
  --inventory /absolute/protected/inventory.json \
  --approval /absolute/protected/local-staging-approval.json
```

The approval must use schema version 1 and kind `local-staging-only`, and bind
the exact inventory-file SHA-256. The stager validates protected ancestry and
metadata, copies into fresh root-owned inodes through descriptor-relative paths,
sets the store's exact SELinux creation context, verifies every copied entry,
restores the process creation context, and publishes the inventory-digest-named
generation without replacement. Its receipt deliberately records
`releaseAuthenticated`, `runtimeAdmission`, and `kernelImmutable` as false.

This command neither authenticates release attestations nor activates, launches,
or confines the generation. Do not treat a locally staged generation as
production Computer Use admission. Production still needs authenticated release
acceptance, root-managed active-generation selection, exact-generation launch,
complete process and loader confinement, live process-incarnation supervision,
and an accepted GNOME capture/input driver.

### Linux driver trust-boundary blockers (audited through `cua-driver` 0.36.0)

GNOME compatibility itself is no longer the primary blocker (`winrects@cua` API 10 declares Shell 45–50 and supports per-actor capture); Aiden's trust boundary is what keeps Linux Computer Use disabled:

- **Unauthenticated session-bus helper:** `org.cua.WinRects` exposes window geometry, activation, and occluded-window capture (`CaptureWindow`/`CaptureWindowPreview`) on the D-Bus session bus without caller/sender authentication, so any reachable same-UID process could invoke it directly.
- **User-writable extension install:** Upstream's `wayland-helper/install.sh` installs into user-writable `~/.local/share/gnome-shell/extensions` (and shares the `winrects@cua` UUID with other ACP hosts), rather than a protected root-owned install.
- **Opt-in Wayland & open portal/renderer gaps:** The Wayland route requires `CUA_DRIVER_RS_ENABLE_WAYLAND`, GNOME Electron/Tauri renderer coverage remains open upstream, and an `xdg-desktop-portal` (`RemoteDesktop`/`ScreenCast`) route does not yet supply exact-target window activation/geometry parity.
- **Next gate before admission:** Either land authenticated sender enforcement + protected system-wide extension install (or a reviewed portal route) alongside complete SELinux/launcher confinement and run an app-owned GTK/Electron/Tauri acceptance matrix on GNOME.
