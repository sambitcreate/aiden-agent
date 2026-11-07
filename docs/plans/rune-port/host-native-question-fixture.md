# Native managed-question composition fixture

This root-assigned manual acceptance fixture is separate from the completed ordinary daemon question feature. It changes only `packages/cli/tests/fixtures/rune-native-question.mjs` and dedicated documentation/notes. It is not registered in the canonical CLI script because that suite does not ship a matching native binary. Root owns registration, the Rust driver, patched SDK build, production capability gate and packaging acceptance.

Run from the host lane with pinned Node 22.23.4 after root releases the runtime hold:

```sh
node packages/cli/tests/fixtures/rune-native-question.mjs --binary /absolute/path/to/matching-native-binary
```

The script requires an executable absolute path. It launches the current matching `packages/cli/dist/app/embedded-host.js`, a synthetic OpenAI-compatible provider and the native driver with `--verify-managed-question <private-json-file>`. All children use a disposable HOME, agent/config and XDG directories. The JSON contains only `{connection: ready.connection, credential: ready.credential, workspaceId: scratch.result.id}`, is created exclusively with mode 0600 inside the owned temporary directory, and is never printed. Child output and caught exceptions are never forwarded. Successful cleanup reaps owned children, closes the provider and deletes the private directory. Failure retention is described below.

The Node parent creates exactly one scratch workspace through the private host channel. It checks the sole authenticated HTTPS workspace DTO has the exact ID returned by `workspace.scratch` and `hasFolder: true`, no chat exists, the configured provider/model is `question-process` / `fixture`, and provider startup calls remain zero. The Rust driver selects that workspace/model, creates its own chat and uses the actual Runtime and Controller. Root's driver contract selects the exact supplied workspace ID and preserves Aiden's recommended initial answer. It covers Ready state, keyboard and accessibility focus on option zero, digit 1 followed by Command-Enter, final reply, pending-question removal and clearing the original typed durable guard. Driver exit zero is required; Node does not substitute API submissions for these interactions.

After the driver exits, independent Node checks require exactly two provider requests, the declared question tool, literal tool answer `1. Choose a route.\nAnswer: Safe (Recommended)`, final authoritative chat text `Question complete`, and exactly one answered recap with display answer `Safe`. Strict HTTPS uses the embedded ready frame's private CA. The parent ends the owned host's stdin, requires clean exit zero and persisted private-device revocation, and confirms no additional provider call. The outer deadline stays 60 seconds; native execution stays 15 seconds. There are no retries or deadline overrides.

Current validation: syntax plus three argument rejection cases passed under Node 22.23.4. These checks launch no provider, daemon or native binary. Actual composition execution is held until root supplies its matching driver and reviewed SDK build. A fresh Sol/high source review is required before final acceptance. This fixture cannot establish signing, installed-app behavior, real-provider access, current-profile migration, physical-device acceptance or release readiness.

Source review of `0d5d737a5` found one P2 in the provider counter: requests with no valid JSON body were omitted. The correction records every arrival before parsing and requires POST, the completion path and the fixture model on both expected requests. Syntax and all three rejection checks remain green. The deadline race also observes its already-created operation if cancellation has just fired. Correction re-review and actual composition execution remain pending; runtime is still held.


## Private failure retention

At root's request, the fixture retains bounded diagnostics on failure before any actual composed run. Native stdout/stderr, host stderr and the fixture exception are captured in memory with a separate 64 KiB cap per stream. Success writes none of them. Failure creates a mode-0700 diagnostic directory inside the owned temporary root, then writes exclusive mode-0600 log files and stage/exit/cleanup metadata. Only a generic retained-directory path is printed; raw diagnostics are private, are not committed and must not be copied into public receipts without redaction.

Cleanup ends host stdin to allow revocation, with a separate bounded five-second cleanup grace before killing/reaping a remaining host. The acceptance deadlines remain 60 seconds overall and 15 seconds for the native journey. Metadata reports actual exit outcomes and whether persisted private-device revocation was observed. All disposable credential, key, native state and profile material is removed before retaining diagnostics. The retained directory contains only bounded logs, metadata and public certificates.

The existing TLS observer writes directly into the shared build directory and prints immediately, so this fixture adapts its public CA/peer observation locally. Up to four failed strict Node HTTPS requests retain their exact request CA and at most eight peer certificates each. Bounded copies of the owned public CA/leaf are also retained and clearly labeled as the owned identity, not proof of a native client's actual peer. No private key is copied, and native TLS assertion details stay in private native diagnostics. Root can inspect a targeted private error without a blind rerun.

Syntax and the three argument rejection checks pass after this change. No provider, embedded host or native process has been launched. Diagnostic behavior and actual composition remain unexercised while root's matching driver/SDK binary is pending; source review is pending for this extension.


## First composed attempt and scratch provenance correction

Root released one run against native binary SHA-256 `69e59f20fefbba3328ec490d45b14db8098bf2166dcb3592b6550889f31ba69e`, with all 15 supplied source manifest hashes verified first. The run failed before native launch at the fixture assertion that scratch meant `noWorkspace: true`. Provider calls stayed zero. Host EOF cleanup exited zero, private-device revocation was observed, and all profile material was removed. The retained diagnostic directory is private mode 0700 and its files are mode 0600; only metadata and a generic path are included in [the failed-run receipt](evidence/native-question/first-failure.json).

Root inspected the targeted private assertion and attributed the failure to the fixture seam, not the backend question path. `createScratch` creates a managed folder; optional `noWorkspace` identifies a separate hidden per-chat workspace. The correction preserves a stronger provenance check: the parent-channel scratch ID must equal the sole authenticated workspace DTO ID, and that DTO must have a folder. Private JSON now passes the exact `workspaceId` so the rebuilt driver selects that authenticated match. No production workspace contract changes. There was no unmodified rerun, native call or TLS request failure. Syntax and three argument rejection checks pass; correction review and the rebuilt driver's source/hash release are pending before any further composition run.
