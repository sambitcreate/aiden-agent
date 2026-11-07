# Aiden Desktop entry and workspace journey

This round starts from accepted build 5 source `205eb981ce3069a21fd56bde4172d36d88562813`. Root owns automatic local startup, controller/lifecycle, persistence and packaging. UI owns presentation in `ui.rs`, a new `ui_desktop.rs`, focused Runtime cases and offline fixtures. No broad Settings redesign or provider network fetch on read is part of this round.

The actual Desktop router starts with its persistent chat shell. `RootView` overlays the original onboarding flow. `ChatIndex` opens the latest chat for the authoritative active workspace, or creates an unsaved draft there. Folder selection creates/registers a workspace, refreshes its catalog and opens the new draft only after acknowledgment. Workspace menus separately offer existing projects, Open folder, Clone repository and Scratch chat.

Desktop No workspace is a hidden `noWorkspace: true` record with global settings and its own per-chat lifecycle. It is not the existing visible scratch workspace. This native round will not fabricate that identity or call scratch folderless New chat. This round omits native scratch creation. Open folder and acknowledged existing workspace selection form the project journey. Original folderless No workspace semantics remain a backend gap. Clone is not advertised without an implementation.

## Agreed root/UI contract

- `UiState.desktop_mode: bool`, default false for legacy/offline fixtures; normal app setup sets true and starts the local runtime once under root ownership.
- `UiState::show_desktop_conversations() -> bool` requires Desktop mode, Local, Ready, connected and no onboarding. It opens the app shell without workspace/model gates. Send retains its authoritative workspace/model/busy/owner guards.
- UI owns a private Settings presentation flag. Settings is explicit and can return to the Desktop shell without a configured workspace/model. Remote connection is an explicit advanced choice while the local runtime is stopped/failed and unowned.
- Existing AddLocalWorkspace handles Open folder and waits for the exact acknowledged ID. No new scratch action or local saved-workspace identity is introduced.
- The normal route is app startup/retry, original onboarding when supplied by root, then workspace/chat. Run here, Connect host and Start server are not first-run prerequisites.

The initial API commit intentionally precedes the presentation implementation so root can compose lifecycle independently. Heavy builds/captures are held during the assigned TLS runtime window. GUI/design reference review, Desktop screenshots, meaningful click/keyboard tests, light/dark/default/actual-minimum captures and a fresh immutable GPT-6.1 Sol high review are required before handoff. Existing question, auth, approval, transcript and hidden-view guards remain in force. No Desktop parity score is inferred from the API seam or isolated stills.

## Presentation source checkpoint

The source implementation routes normal Desktop startup to an app status/retry surface, then the existing onboarding and chat shell. Settings and remote connections remain explicit. The new workspace chooser uses actual catalog IDs, path-aware search and the native folder dialog. Stable controls are `desktop-workspaces` then `desktop-picker-open-folder`; `desktop-open-folder` is also available on the unselected-workspace body. Native cancel leaves draft/selection untouched. A chosen path emits only AddLocalWorkspace and waits for root's exact acknowledgment before adopting a workspace.

The actual frozen Desktop screenshot and `chat-pane.tsx` ScrollArea footer confirm that the composer remains at the bottom even when empty. The welcome headline/actions therefore occupy the transcript area; the existing composer dock, gutters and 64/147 px editor limits remain in place. Send still requires authoritative workspace/model state. Draft editing before folder choice is supported without claiming Desktop's hidden No workspace lifecycle. Root retains the separate New chat escape from uncertain history in an acknowledged workspace; project retargeting and old-chat Send remain blocked during pending discovery.

Nine focused Desktop Runtime cases pass, including real folder-dialog cancellation/pick, duplicate-name ID selection, draft preservation, hidden Settings input/actions and actual 680 px footer reachability. The affected UI suite passes 85 tests, zero failures, in 10.38 seconds on this source checkpoint. Root's separately authored additional test file is not part of this checkpoint until its owner reports it ready. Source review, captures and integrated lifecycle/Node journey acceptance follow; this checkpoint is not a delivery or full parity claim.
