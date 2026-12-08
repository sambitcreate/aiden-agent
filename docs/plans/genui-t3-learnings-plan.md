# Generative UI: lessons from T3 Code

Status: In progress (2026-12-08) on `claude/genui-aiden-t3-comparison-637d66`, one PR. Against `main` `v0.73.0`, Remote API revision 74, Pi `1.8.0`.

## Background

On 2026-12-06 we compared Aiden's inline visuals (`render_artifact`, `render_ui`) with T3 Code's `html_render`, MCP Apps and Mermaid rendering. Aiden is stricter and better at drawing (no-network guest CSP, streaming drafts, a confirm chip for prompts the visual sends, an Inline visuals setting). T3 does better after the drawing: the model can see its page, phones render it live, every harness gets it, and MCP Apps work. This plan brings those over without loosening Aiden's sandbox.

## Ground rules

- Keep the guest sandbox as strict as it is: `sandbox="allow-scripts"`, `connect-src 'none'`, host libraries only from `aiden-genui://`. No lane loosens `GENERATIVE_UI_GUEST_CSP`.
- No new automatic network calls. MCP Apps may reach only the domains their server declares, and only after the person added that server.
- Keep the prompt prefix stable: no tool appears or disappears turn to turn (see `main/services/prompt-prefix-stability.test.ts`).
- Tests follow AGENTS.md → Tests; new test files are registered in `package.json` and `scripts/ci-test-registry.json` (`npm run test:ci-policy`).
- A mobile contract change bumps the Remote API revision and updates iOS, Android and fixtures together.
- Each lane updates the docs it changes (`docs/pi-gui-artifacts.md` at least).

## Lanes

| Lane | Item  | Scope                                                                                                                                                                                                                                                                                                                                                                                                             | Owns                                                                                                                                       |
| ---- | ----- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| A    | 1 + 5 | **Self-check and stable height.** A `preview_visual` tool returns a PNG snapshot (and measured height) of a visual the model drew this turn, so it can fix clipping or layout before the person reads on. Called on demand, never attached automatically. Persist each visual's last measured height so a reloaded chat opens it at the right size with no jump (exported pages fill their window and need none). | `generative-ui-extension.ts`, `visual-snapshot-*`, `generative-ui-artifact-store.ts`, `renderer/components/html-artifact-frame.tsx` sizing |
| B    | 2     | **Live visuals on phones.** iOS and Android render the visual live in the chat row with the existing self-contained viewer document (`visual-viewer-document.ts`), the snapshot PNG as a placeholder sized by its aspect ratio, and fallback text when the Mac offers no viewer.                                                                                                                                  | `ios/`, `android/`, `aiden-remote-*` visual routes, `visual-viewer-*`                                                                      |
| C    | 3     | **Visuals for every harness.** ACP harness agents (Claude Code, Codex, others) running inside Aiden get `render_artifact`, `render_ui` and `preview_visual` through the ACP MCP bridge (`main/services/acp/mcp-bridge.ts`), with the same limits, settings and on-request rules.                                                                                                                                  | `main/services/acp/`, `chat-turn-tool-policy.ts`                                                                                           |
| D    | 4     | **MCP Apps host.** Tools whose `_meta.ui.resourceUri` points at a `ui://` resource render that resource in a sandboxed frame. Per-app CSP opens only the server's declared domains; a tool call that is not read-only, a message to the chat, or a download needs the person's confirmation; full screen only after a user action. Phones show fallback text for now.                                             | new `main/services/mcp-apps-*`, new renderer frame, `mcp-client.ts` / `mcp-resources.ts` hooks                                             |

Lanes build in parallel in separate worktrees and merge back into the branch; each gets an adversarial review and a fix pass, then a final integration review.

Not in this plan: public share links (Aiden is private), loosening network for inline HTML.

## Outcome

To be filled as lanes land.

- **D (MCP Apps host):** built on `genui/lane-d`; desktop chats draw `ui://` apps below their MCP tool call under a per-app CSP, with confirmation for non-read-only tool calls, messages, full screen and downloads. Guide: [MCP Apps](../mcp/mcp-apps.md).
- **Lane B (live visuals on phones), built.** The viewer page now posts its natural height (`resize`) before `ready`; iOS and Android draw the visual live in its row from the viewer document, snapshot or skeleton first, at most two live web views per chat screen. No Remote revision bump: a page that says `ready` without a height (an older Mac) keeps the snapshot, and that Mac's rows stop fetching. Inline rows pass prompts and links only right after a touch, and Android hears only the main frame (`WebViewCompat` web message listener). See "Live rows on phones" in `docs/pi-gui-artifacts.md`.
