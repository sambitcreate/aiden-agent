# Aiden Desktop entry and workspace journey

This round starts from accepted build 5 source `205eb981ce3069a21fd56bde4172d36d88562813`. Root owns automatic local startup, controller/lifecycle, persistence and packaging. UI owns presentation in `ui.rs`, a new `ui_desktop.rs`, focused Runtime cases and offline fixtures. No broad Settings redesign or provider network fetch on read is part of this round.

The actual Desktop router starts with its persistent chat shell. `RootView` overlays the original onboarding flow. `ChatIndex` opens the latest chat for the authoritative active workspace, or creates an unsaved draft there. Folder selection creates/registers a workspace, refreshes its catalog and opens the new draft only after acknowledgment. Workspace menus separately offer existing projects, Open folder, Clone repository and Scratch chat.

Desktop No workspace is a hidden `noWorkspace: true` record with global settings and its own per-chat lifecycle. It is not the existing visible scratch workspace. This native round will not fabricate that identity or call scratch folderless New chat. Supported creation is explicitly labelled New temporary workspace, while Open folder and acknowledged existing workspace selection form the project journey. Original folderless No workspace semantics remain a backend gap. Clone is not advertised without an implementation.

## Agreed root/UI contract

- `UiState.desktop_mode: bool`, default false for legacy/offline fixtures; normal app setup sets true and starts the local runtime once under root ownership.
- `UiState::show_desktop_conversations() -> bool` requires Desktop mode, Local, Ready, connected and no onboarding. It opens the app shell without workspace/model gates. Send retains its authoritative workspace/model/busy/owner guards.
- UI owns a private Settings presentation flag. Settings is explicit and can return to the Desktop shell without a configured workspace/model. Remote connection is an explicit advanced choice while the local runtime is stopped/failed and unowned.
- `UiAction::CreateScratchWorkspace` is emitted only for an explicitly labelled New temporary workspace action. Root uses the original private operation and exact acknowledged ID. Existing AddLocalWorkspace handles Open folder; neither path locally invents a saved workspace.
- The normal route is app startup/retry, original onboarding when supplied by root, then workspace/chat. Run here, Connect host and Start server are not first-run prerequisites.

The initial API commit intentionally precedes the presentation implementation so root can compose lifecycle independently. Heavy builds/captures are held during the assigned TLS runtime window. GUI/design reference review, Desktop screenshots, meaningful click/keyboard tests, light/dark/default/actual-minimum captures and a fresh immutable GPT-6.1 Sol high review are required before handoff. Existing question, auth, approval, transcript and hidden-view guards remain in force. No Desktop parity score is inferred from the API seam or isolated stills.
