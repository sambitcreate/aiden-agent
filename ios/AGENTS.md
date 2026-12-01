# AGENTS.md — Aiden On The Go working agreement

Aiden On The Go is the native SwiftUI iPhone/iPad companion for the Aiden Agent Electron app in this repository. The desktop app is the execution and persistence authority. The imported Hermex project is an implementation foundation, not a product/API compatibility requirement.

## Sources of truth

Read these before changing mobile behavior or contracts:

1. `../AGENTS.md` for repository-wide requirements.
2. `../docs/superpowers/specs/2026-10-07-bots-rework-design.md` for current Bot scope (it supersedes the completed `../docs/plans/bot-first-aiden-on-the-go-plan.md`, which is now history).
3. `../docs/plans/aiden-on-the-go-plan.md` for the shipped mobile foundation and its still-open release gates.
4. `PROJECT_SPEC.md` for the approved mobile product contract.
5. `../docs/aiden-remote-api-v1.md` and `../protocol/aiden-remote/v1/openapi.json` for protocol behavior and exact wire shapes.
6. `../protocol/aiden-remote/v1/fixtures/contract.json` for cross-platform contract fixtures.

For bot behavior, the bot-first plan supersedes the older plan only where it says so explicitly; the older plan continues to govern the existing Workspace experience and unrelated security rules. If these disagree elsewhere, stop at the narrower safety boundary and resolve the documents together. Do not consult or preserve Hermes WebUI endpoints as a fallback.

## Delivery rules

- Keep the completed phases 0–12 foundation stable. Keep the completed bot-first phases 0–9 stable; new Bot work follows the Bots rework spec and the current Remote contract revision.
- Add or update focused XCTest and cross-platform contract coverage with every behavioral slice.
- Before advancing a bot-first phase, satisfy its evidence gate in `../docs/testing/aiden-on-the-go/`, run the applicable full suites, and have a different subagent perform a direct source-and-test review. Fix every P0/P1 finding, rerun affected checks, and repeat review until the phase is clear. The owner explicitly requested phased subagent implementation and review on August 22, 2026.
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
- Bots use a separate main-owned Full/Custom policy. Full Access is the default Bot policy (no notice wall since the Bots rework); Custom reduces access per Bot from its Advanced settings. OS permissions, global disables, existing approvals, and Computer Use's existing explicit opt-in remain authoritative.
- Do not expose a generic terminal or client-supplied shell-command endpoint. The desktop-owned bot runtime may use its existing shell tool when the effective Bot policy allows it; commands start in the bot's managed home and are still subject to Aiden's ordinary safety gates.

## Product boundaries

- Retain native Hermex UI/behavior only where `PROJECT_SPEC.md` maps it to Aiden 1:1.
- Remove Kanban and every Hermes-only panel, profile/personality concept, generic voice-note upload path, and Cloudflare-specific onboarding during the designated cleanup phases. Permitted remote speech paths are explicit composer dictation to the paired Mac's local model and the user-approved desktop-configured Read Aloud `tts-v1` contract. Mobile TTS settings remain read-only; credentials stay on the Mac.
- Workspace permission belongs in Workspace Settings opened from the conversation-toolbar ellipsis, never in the composer.
- App Intents are App-Group-cache-only navigation. Live Activities are bounded last-known state without cloud push. Dictation may use native on-device recognition or the explicitly selected paired-Mac local model; Read Aloud uses native playback with the desktop-owned `tts-v1` setup; mobile enablement/configuration is deferred.
- The iPhone/iPad app is one three-tab shell (owner decision 2026-11-27): Chats (whose root shows Home and an All / Inbox filter), Bots, and Workspaces, plus a leading drawer (search, pins, recents, Scheduled/Usage/Computers, Settings) that overlays the content at every width. Inbox is exposed through the Chats tab's All / Inbox filter rather than as a fourth visible tab, while preserving its own list and navigation stack (internally `AidenAppTab.inbox`, mapped to `.chats` on the bar, with Chats reopening on the last chosen filter). Never hide a tab; a tab that can't be used says why. Mac UI redesign is deferred; Mac changes in this scope are runtime/persistence integration and canonical bot-photo display in existing surfaces.
- Durable Bot sessions (`bot-durable-session-v1`) use `AidenBotSessionChatView`/`AidenBotSessionModel`; Workspace and legacy Bot chats use `AidenChatDetailView`. Share components between them (attachment picker, transcript rows, avatar views) instead of adding a third conversation implementation.
- Give every bot exactly one hidden Aiden-managed home. It is not initialized as a Git repository, shell starts there, and ordinary artifacts are saved there. Under Full Access, the bot may inspect other OS-accessible desktop locations when the task needs it. Only the desktop resolves and injects the private path and operating instructions.
- Use a `TabView` with `.sidebarAdaptable` showing the three visible tabs (`AidenAppTab.barTabs`: Chats, Bots, and Workspaces). Decide layout by size class, never by device idiom, through `AidenTabChrome.besideList`: the list sits beside its detail only at regular width and regular height, so an iPhone held sideways (a Plus or Pro Max is regular width there) keeps its stack and dock. Elsewhere each list area (Chats' All and Inbox filters, Bots, and Workspaces) is one `NavigationStack`; regular width and height puts Chats (either filter, each with its own path), Bots, and Workspaces in a list-and-detail `NavigationSplitView`. Both containers read and write that area's one path in `AidenAppNavigation`, and only the container for the current layout writes it. With the dock (`AidenTabChrome.dock`), the stacks for Chats' All and Inbox filters, Bots, and Workspaces sit in `AidenTabDeck`, not in the `TabView`: a root stays built and hidden once visited or pre-built, so choosing a tab or switching the Chats All / Inbox filter only uncovers it (a system tab view took its views out of the window and put them back, 100 to 180 ms before the first frame). A hidden stack with a screen pushed is let go and rebuilt from its path. A view that must follow its tab uses `aidenTabTask(id:warms:)`, `aidenOnTabShown` or `AidenTabPresence.isShowing`, never bare `task`/`onAppear` (they run once for a kept tab), and never an environment value that changes on a switch (it redraws every list row of both tabs). A repeating animation reachable from a tab's root list pauses while `AidenTabPresence.isShowing` is false: nothing else stops it in a hidden tab, and the app never comes to rest. At regular width and height the system sidebar-adaptable `TabView` is the tab chrome. On a stack (iPhone in either orientation, closed iPhone Duo) the system tab bar is hidden and `AidenDock` draws the three visible tabs in each stack screen's bottom `safeAreaBar` (owner decision 2026-11-25); keep its tab-bar accessibility (tab-bar and selected traits, the needs-you count in the Chats tab's name, Voice Control names, large content viewer) and route its taps through `AidenAppNavigation.selectFromDock`. `AidenDockHost` wraps it: a tap on the chosen tab with its list showing opens that tab's recents (`AidenDockRecents`, at most four rows built from the Inbox snapshots and the machines' workspace lists on that tap, never fetched or kept). Give the dock plain values, not stores, so a shell redraw doesn't redraw it, and build nothing for the recents until they open. At compact width, the Chats root and its Inbox filter draw their own shared header (menu, All / Inbox filter, compose) in place of the navigation bar; beside the list the filter sits in the list's navigation bar, and every other screen keeps the system navigation bar. Give every toolbar item a title and symbol (`Label`) so iPhone Duo's vertical rail can show it. Build iPhone Duo work with Xcode 27.1 (see `DEVELOPMENT.md`). Do not introduce any other custom UI system for branding.
- Use the system Image Playground sheet when supported. Private Cloud Compute is acceptable; after explicit **Use this image**, upload only the accepted normalized image to the paired Mac as the canonical bot photo. Keep the semantic avatar path fully usable on unsupported devices.

## Approved Apple identity

- Automatic signing team: `5WP229CBB8`
- Main bundle: `sbtbiswas.AidenOnTheGo`
- Live Activity widget: `sbtbiswas.AidenOnTheGo.LiveActivityWidget`
- App Group: `group.sbtbiswas.AidenOnTheGo`
- Keychain service: `sbtbiswas.AidenOnTheGo.pairing`
- URL scheme: `aiden-otg`

The shipping project, target, and scheme are `AidenOnTheGo`. Old Hermes project, target, scheme, bundle, service, and asset identifiers are not approved and must not be restored.
