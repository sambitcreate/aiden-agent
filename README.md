<p align="center">
  <a href="https://chatwithaiden.com">
    <img src="resources/app-icon.png" width="88" alt="Aiden Agent app icon">
  </a>
</p>

<h1 align="center">Aiden Agent</h1>

<p align="center">
  A native-feeling desktop workspace for chatting with local or hosted AI models, running autonomous Bots, and working safely inside the folders you choose.
</p>

<p align="center">
  <a href="https://chatwithaiden.com"><strong>Website</strong></a> ·
  <a href="https://github.com/sambitcreate/aiden-agent/releases">Releases</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="packages/cli/README.md">Server CLI</a> ·
  <a href="ios/README.md">iOS</a> ·
  <a href="android/README.md">Android</a>
</p>

<p align="center">
  <img src="docs/assets/aiden-agent-app.png" width="100%" alt="Aiden Agent on a Mac with a playable holiday cup designer in the chat, the Gemini model picker and an opening-day run of show in Artifacts, next to Aiden On The Go on two iPhones: Home with the same chats and the run still in progress, and the Bots tab with Chief, Inventory Scout, Social Editor and Shift Planner">
</p>

Aiden runs on the [Pi](https://github.com/earendil-works/pi) agent runtime and gives it a restrained desktop workspace for macOS and Linux—with folder-scoped permissions, built-in Git and review, Design mode, voice sessions, autonomous Bots, and paired iPhone, iPad, and Android apps.

## Install

### Desktop app

```sh
curl -fsSL https://raw.githubusercontent.com/sambitcreate/aiden-agent/main/install.sh | sh
```

The installer selects the native package for your machine, checks its published SHA-256 checksum, verifies SLSA build provenance with `gh` (on Linux, and on macOS releases after `v0.70.0`), and verifies Apple signing/Gatekeeper on macOS.

| Surface                    | Install                                            | Notes                                                                                                                                                                               |
| -------------------------- | -------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **macOS** (Apple silicon)  | `brew install --cask sambitcreate/tap/aiden-agent` | Download `Aiden-Agent-Beta-arm64.dmg` from [Releases](https://github.com/sambitcreate/aiden-agent/releases) (signed Intel x64 DMGs are not published yet)                           |
| **Linux** (x64 & arm64)    | `.deb`, `.rpm`, or `AppImage`                      | Download via `install.sh` or [Releases](https://github.com/sambitcreate/aiden-agent/releases); see the [Linux guide](docs/linux.md)                                                 |
| **Headless server**        | Build `aiden serve` from clone                     | Runs chats, Bots, and schedules over SSH; see [Server guide](packages/cli/README.md)                                                                                                |
| **iOS / iPadOS & Android** | TestFlight / CI debug APK                          | Dev & test guides in [ios/README.md](ios/README.md) and [android/README.md](android/README.md); see [distribution notes](docs/development.md#companion-clients-and-headless-server) |

### First run

1. **Identity & Theme** — Enter your name, pick your appearance mode (`System`, `Light`, `Dark`) and theme preset with live preview, and review anonymous usage data.
2. **Connect AI** — Sign in with **ChatGPT** or **Google Antigravity**, paste an API key (**Anthropic**, **OpenAI**, **Google**, **OpenRouter**, or **More providers & custom endpoints**), or connect a local server (**LM Studio** or **Ollama**). You can also choose **Skip provider** and configure models later in **Settings → Providers**.
3. **Project & Safety** — Optionally pick a starter project folder and choose starter workspace approvals (`Auto`, `Ask`, `Never ask`, or `Chat only`), then start right in the composer with a dismissible **Get started** strip (**Open folder**, **Try a Bot**, and **Explore capabilities**).

In **Never ask**, Aiden runs commands, changes workspace files, uses Computer Use and goes ahead with purchases without a prompt. Passwords and codes still come to you, and your Block rules, hand-off rules and hooks that require approval still apply.

## What you get

- **Workspaces, Git, and follow-through** — Work inside folder workspaces (`Work in this folder` or `Chat only`), scratch workspaces, [No workspace](docs/no-workspace-chats.md) chats, or isolated Git worktrees under `Auto`, `Ask`, or `Never ask` approval modes. Inspect diffs, run a terminal beside the chat, delegate up to four native subagents per call (up to eight per reply) — including background subagents, multi-stage pipelines, sandboxed scripted workflows with 24-hour auto-resume on reopen, and custom Markdown agents — and read partial findings or follow up with the same helper in its [helper chat](docs/helpers.md), and use `/follow` or `/until` so Aiden watches PR checks, review-bot comments, and failing tests, or promises to check back in a chat later ([coding follow-through](docs/coding-follow-through.md)). Give a chat a goal with `/goal` and Aiden [keeps going in rounds](docs/keep-going-goals.md) until it's done or needs you; let a chat [start and follow other chats](docs/chats-that-run-chats.md), each in its own worktree if you like; and have a task made in a chat post its runs there or [run when a page or script changes](docs/scheduled-task-triggers.md) (with [bound scheduled scripts](docs/scheduled-scripts.md) that pin the reviewed Workspace or Global file selection). The computer stays awake while Aiden works.
- **Autonomous Bots & Bot computers** — Create durable Bots with [scheduled routines](docs/bot-routines.md), [plain-language rules](docs/bot-rules.md), [open-work tracking](docs/bot-open-work.md), [peer collaboration](docs/bot-peers.md), [chats they start in your workspaces](docs/bots-start-chats.md), and connected-app watches (Google Calendar; iMCP Mail on macOS). On Apple silicon (macOS 14+), Bots can optionally use a shared-by-default or dedicated Linux VM (Debian 13 + XFCE) ([Bot computers](docs/bot-computers.md)).
- **Design mode, Inline visuals & Artifacts** — Turn a workspace or No workspace chat into an infinite canvas beside the conversation (`⇧⌘L` on macOS, `Ctrl+Shift+L` on Linux, or `/design`). Run your web app's routes and `*.canvas.tsx` component cards (Vite-family and Next.js React apps) live on the canvas (macOS and Linux, localhost-only after approval) or add a small Vite + React design app for non-web workspaces, inspect real values and tokens, keep `DESIGN.md` (with clickable component card links) and Styles frames in sync, compare live directions and adopt one, work alongside static files, notes, shapes, and flows ([Design mode](docs/design-mode.md)), render [inline visuals](docs/pi-gui-artifacts.md) inside chat replies, or keep live [workspace artifacts](docs/workspace-artifacts.md) beside your chat.
- **Agent Slider & plain-words approvals** — Dial between your configured model and thinking-level stops directly in the composer (synced to iPhone/iPad via Remote revision 70), and review shell commands on plain-words approval cards with risk/calm tags and one-click flip to the raw command.
- **Simulator devices (macOS)** — Boot and inspect iOS Simulators and Android Emulators beside your chat with a 3D device viewer, SSH host forwarding, and mobile live streaming ([Simulator devices](docs/devices.md)).
- **Aiden Live & on-device voice** — Start a voice session with **Aiden Live (Beta)** to talk through tasks, navigate Aiden, and answer approvals by voice, or dictate locally with **Parakeet** or **Nemotron**: on Apple silicon and Linux, streaming models write your words while you speak, on the GPU (Metal, or Vulkan on Linux) with a CPU fallback. Dictation keeps an on-device **History** (7 days by default, adjustable or off) where failed dictations keep their recording so you can retry them; the pill offers **Retry** right away. On iPhone, a **Live** call from Home talks to Aiden through a paired desktop, which holds the Google key and the session.
- **Bot bubbles** — Shrink any Bot chat into a floating head (`⌥⌘B`, the chat header's bubble button, or Bubble in the Bot menu) that shows unread replies and opens a mini chat with approvals beside it. On macOS heads float over every app; on Linux they stay inside the Aiden window ([guide](docs/bot-bubbles.md)).
- **Floating Quick Chat** — Summon a floating chat starter from any app (`⌘⇧Space` on macOS, `Ctrl+Shift+Space` on Linux) that morphs into a streaming mini-modal with tool approvals, expands into the main window mid-stream, and starts as a Temporary chat you can save or attach in-place to a workspace.
- **Aiden On The Go & headless server** — Pair iPhone, iPad, Android, or another Mac over your local Wi-Fi or Tailscale ([remote access guide](docs/aiden-on-the-go-remote-access.md)), or run [`aiden serve`](packages/cli/README.md) on a headless Linux/macOS box.
- **Extensibility & local-first privacy** — Bring your own hosted or local models, use `/commands`, `$skills` ([skills](docs/skills.md)), [hooks](docs/hooks.md), MCP connectors (including [Composio](docs/composio.md)), an embedded browser with live React/DOM element grab (`⇧⌘G` / `Ctrl+Shift+G`) ([browser guide](docs/environment-browser.md)), and **Apps using Aiden** ([local MCP server](docs/aiden-mcp-server.md)). Chats stay local on disk and secrets live in OS encrypted storage; see [Privacy and trust](docs/privacy.md) and [Usage data](docs/analytics.md).

## Why Aiden

I don't come from a coding background. Bouncing between coding agents, each one had a piece of what I wanted—**Codex** for its restrained desktop UX, **OpenCode** for letting me bring any model and provider, **Cursor** for its nimbleness, and **Claude Code** for the models—while **Pi** (by Mario Zechner) had the extensible runtime I kept coming back to, just without a GUI.

After a brief native SwiftUI attempt, the project moved to Electron so I could pair Pi's agent runtime with a native-feeling desktop workspace, explicit permissions, and mobile companion apps.

## Documentation

- [All docs index](docs/README.md)
- [Linux install and compatibility guide](docs/linux.md)
- [Privacy and trust](docs/privacy.md)
- [Keyboard shortcuts & command palette](docs/keyboard.md)
- [Plans and roadmap](docs/plans/README.md)

## Development & Contributing

```bash
npm install
npm run dev
```

- [Development and architecture guide](docs/development.md) — requirements, verification commands, packaging, and release pipelines.
- [Contributing](CONTRIBUTING.md) — bug fixes are welcome; open a Feature Request issue to align before sending feature PRs.
- [Security policy](SECURITY.md) — threat model and private vulnerability reporting via GitHub Security Advisories.
- [License](LICENSE) — MIT.
