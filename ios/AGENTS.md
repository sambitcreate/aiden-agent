# AGENTS.md — Aiden On The Go working agreement

Aiden On The Go is the native SwiftUI iPhone/iPad companion for the Aiden Agent Electron app in this repository. The desktop app is the execution and persistence authority. The imported Hermex project is an implementation foundation, not a product/API compatibility requirement.

## Sources of truth

Read these before changing mobile behavior or contracts:

1. `../AGENTS.md` for repository-wide requirements.
2. `PROJECT_SPEC.md` for the approved mobile product contract.
3. `../docs/aiden-on-the-go-remote-access.md` and `../docs/bot-*.md` for current desktop/mobile feature guides.
4. `../docs/aiden-remote-api-v1.md` and `../protocol/aiden-remote/v1/openapi.json` for protocol behavior and exact wire shapes.
5. `../protocol/aiden-remote/v1/fixtures/contract.json` for cross-platform contract fixtures.

If documents disagree, stop at the narrower safety boundary and resolve them together against code. Do not consult or preserve Hermes WebUI endpoints as a fallback.

## Delivery rules

- Keep the shipped mobile foundation and durable Bot behavior stable; new work follows `PROJECT_SPEC.md` and the current Remote contract revision.
- Add or update focused XCTest and cross-platform contract coverage with every behavioral slice.
- Run the applicable full suites and perform direct source-and-test review before merging; distinguish simulator regression checks from signed physical-device acceptance.
- Preserve unrelated user changes and imported MIT attribution.
- New third-party dependencies require explicit approval. Prefer Apple frameworks and the dependencies already locked by the imported project.
- Use terminal-based `xcodebuild`/`xcrun` verification against an explicitly selected simulator or physical device. Simulator builds and XCTest execution are authorized for development and regression verification. Record the destination and distinguish simulator results from physical-device acceptance. Use a connected, unlocked physical device for hardware-dependent behavior (including real audio routes and interruption handling), manual Keychain/entitlements checks, and release acceptance; an unsupported device proves the Image Playground-unavailable fallback, not a successful Apple Intelligence generation flow. A `CODE_SIGNING_ALLOWED=NO` build is compile/test-only and is not valid manual Keychain or entitlements evidence.

## Protocol and security rules

- Never invent endpoints or JSON shapes in Swift. Change the normative Aiden contract, shared fixture, TypeScript tests, and Swift tests together.
- Decode additive response fields tolerantly, but fail closed when required identity, authentication, capability, ownership, revision, sequence, expiry, or mutation-precondition fields are missing or invalid.
- Do not send or persist Aiden credentials in URLs, App Group data, App Intents, logs, Live Activities, fixtures, or source control. Device credentials belong in Keychain.
- LAN production traffic uses hostname/certificate validation plus the QR-pinned P-256 SPKI SHA-256 fingerprint. A matching pin alone never bypasses normal trust evaluation.
- The client never sends a free-form desktop path. Workspace-browser selections and workspace-file identities use separate opaque, server-issued capabilities.
- TCP/SSE loss never retries a turn creation or abandons server-owned work. Reconcile by stable IDs and sequence.
- Workspace remote controls cannot mint Assistant/unattended authority, enable Computer Use, add a terminal, or widen a Workspace chat's stored permission/tool contract.
- Bots use a separate main-owned Full/Custom policy. Full Access is the default Bot policy (no notice wall since the Bots rework); Custom reduces access per Bot from Edit → What it can use. OS permissions, global disables, existing approvals, and Computer Use's existing explicit opt-in remain authoritative.
- Do not expose a generic terminal or client-supplied shell-command endpoint. The desktop-owned bot runtime may use its existing shell tool when the effective Bot policy allows it; commands start in the bot's managed home and are still subject to Aiden's ordinary safety gates.

## Product boundaries

- Retain native Hermex UI/behavior only where `PROJECT_SPEC.md` maps it to Aiden 1:1.
- Do not reintroduce Kanban or any Hermes-only panel, profile/personality concept, generic voice-note upload path, or Cloudflare-specific onboarding. Permitted remote speech paths are explicit composer dictation to the paired Mac's local model and the user-approved desktop-configured Read Aloud `tts-v1` contract. Mobile TTS settings remain read-only; credentials stay on the Mac.
- Workspace permission belongs in Workspace Settings opened from the conversation-toolbar ellipsis, never in the composer.
- App Intents are App-Group-cache-only navigation. Live Activities are bounded last-known state without cloud push. Dictation may use native on-device recognition or the explicitly selected paired-Mac local model; Read Aloud uses native playback with the desktop-owned `tts-v1` setup; mobile enablement/configuration is deferred.
- The iPhone/iPad app is one three-tab shell (owner decision 2026-11-27): Chats (whose root is Home), Bots, and Workspaces, plus a leading drawer (top search field, five navigation rows — All chats, Needs you, Scheduled, Usage, Computers — pins, and bottom New chat + Settings) that overlays the content at every width. The Inbox is a page titled **Needs you** over Home at compact width (from Home's or the drawer's Needs you, with Back, Catch up, and Put away rows for Snoozed and Done) and the Chats tab's All / Inbox filter beside a list, never a fourth visible tab, while preserving its own list and navigation stack (internally `AidenAppTab.inbox`, mapped to `.chats` on the bar, with Chats reopening on the one last shown). Never hide a tab; a tab that can't be used says why. Mac UI redesign is deferred; Mac changes in this scope are runtime/persistence integration and canonical bot-photo display in existing surfaces.
- Durable Bot sessions (`bot-durable-session-v1`) use `AidenBotSessionChatView`/`AidenBotSessionModel`; Workspace and legacy Bot chats use `AidenChatDetailView`. Share components between them (attachment picker, transcript rows, streaming reveal, justified inline images, approval/question cards, avatar views, `AidenSendArrivalTracker`, and `AidenChatScrollPolicy`) instead of adding a third conversation implementation. Keep approval cards in the transcript with the composer visible (never docked over the composer), keep Workspace chat headers as a centred glass title capsule in the top navigation bar (title + coloured status words, opening the native chat actions Menu with no trailing avatar or `...` button; durable Bots keep the capsule under their face, top-down Bot tint wash over `palette.canvas`, and action sheet), use `AidenQuietLine` for run folds/tool groups/notices, collapse run changes to a single row opening Git review, keep settled-row diffing O(1) via `messagesRevision`/`entriesRevision` (including `lhs.model === rhs.model`), and route all view/model haptics through `AidenHapticCenter` / `AidenHapticEmitting` (never bare `.sensoryFeedback` or `UIFeedbackGenerator`).
- Give every bot exactly one hidden Aiden-managed home. It is not initialized as a Git repository, shell starts there, and ordinary artifacts are saved there. Under Full Access, the bot may inspect other OS-accessible desktop locations when the task needs it. Only the desktop resolves and injects the private path and operating instructions.
- Use a `TabView` with `.sidebarAdaptable` for the three visible tabs (`AidenAppTab.barTabs`: Chats, Bots, Workspaces). Decide layout by size class through `AidenTabChrome.besideList`, never by device idiom: regular width and height gets a list-and-detail `NavigationSplitView`; elsewhere each list area (Home, the Inbox, Bots, Workspaces) keeps one `NavigationStack` in `AidenAppNavigation`, and only the current container writes its path. With the dock, `AidenTabDeck` keeps each stack built and hidden once visited, so a tab or Inbox switch only uncovers it (a system tab view took views out and put them back, 100–180 ms before the first frame); a hidden stack with a pushed screen is let go and rebuilt from its path. A view that must follow its tab uses `aidenTabTask(id:warms:)`, `aidenOnTabShown` or `AidenTabPresence.isShowing`, never bare `task`/`onAppear` or a tab-dependent environment value, and a repeating animation reachable from a tab root pauses while hidden. On a stack, `AidenDock` draws the three tabs in each screen's bottom `safeAreaBar`; keep its tab-bar and selected traits, the needs-you count, Voice Control names, large content viewer, and `AidenAppNavigation.selectFromDock` routing. `AidenDockHost` opens that tab's recents on a second tap from plain values, building them only when opened. At compact width, Home (menu, Search) and the Inbox (Back, Catch up) draw their own headers in place of the navigation bar; give every toolbar item a `Label`. Build iPhone Duo work with Xcode 27.1 (see `DEVELOPMENT.md`). Do not introduce another custom UI system for branding.
- Use the system Image Playground sheet when supported. Private Cloud Compute is acceptable; after explicit **Use this image**, upload only the accepted normalized image to the paired Mac as the canonical bot photo. Keep the semantic avatar path fully usable on unsupported devices.

## Approved Apple identity

- Automatic signing team: `5WP229CBB8`
- Main bundle: `sbtbiswas.AidenOnTheGo`
- Live Activity widget: `sbtbiswas.AidenOnTheGo.LiveActivityWidget`
- App Group: `group.sbtbiswas.AidenOnTheGo`
- Keychain service: `sbtbiswas.AidenOnTheGo.pairing`
- URL scheme: `aiden-otg`

The shipping project, target, and scheme are `AidenOnTheGo`. Old Hermes project, target, scheme, bundle, service, and asset identifiers are not approved and must not be restored.
