# Privacy and trust

Aiden Agent is built around explicit local ownership, OS-backed credential isolation, and narrow permission boundaries.

## Local configuration and storage

- **Portable configuration permissions** — On macOS and Linux, portable configuration uses an owned private directory (`0700`) and config and migration/recovery files use `0600`. `~/.aiden` may itself be a symlink to a folder you own (such as a dotfile-manager target), and that folder is made private; other symlinks, foreign ownership, and linked config files block access rather than replacing data. A dedicated `AIDEN_CONFIG_DIR` may override `~/.aiden` (do not point it at `$HOME` or a shared directory).
- **Local data** — Aiden stores chats, settings, workspace metadata, and downloaded speech models locally. Each picture in a chat is stored once beside the chats (chats showing the same picture share it); after a chat is deleted or cleared, unreferenced pictures unused for a day are removed.
- **Dictation history** — Dictations from the global shortcut are kept on this device in `<userData>/dictation-history/` (an `index.json` plus an `audio/` folder; the folder is `0700`, files `0600`, every write atomic). Settings → Voice & Speech → History sets how long: Off, 1, 7 (default), 30 or 90 days; starred entries stay until you delete them, and there is a hard cap of 500 entries and 1 GB of recordings (oldest unstarred recordings go first). **Keep recordings** chooses None, Failed only (default: the audio of failed dictations, so they can be retried) or All. Choosing Off deletes every saved entry and recording at once and stops saving; pruning also runs when History is opened, after each save and when the settings change, never on a timer. History never leaves the device: it is not synced to paired phones, exported with portable config, or sent in usage data. Retrying a saved recording sends it to a cloud provider only when that provider is the one dictation uses now. Composer dictation lands in the chat and is not recorded.
- **Custom Words** — The dictation vocabulary (Settings → Voice & Speech → Vocabulary → Custom words, plus each dictionary rule's written form) is stored in settings. It is sent to OpenAI (as the transcription `prompt`) or Gemini (as `custom_vocabulary`) together with the audio, only when that provider transcribes the recording. On-device models use it locally.
- **MCP tool catalog cache** — Aiden keeps a regenerable `0600` on-disk cache (`<userData>/mcp-tool-catalog-cache.json`, 30-day TTL, preserved across quit) of fingerprinted MCP server tool metadata and server instructions so turns and Settings can show tools before live connections finish. Raw secrets and tokens are never written to the cache; provider-authenticated servers are excluded, OAuth servers are keyed by a non-secret grant marker, and local stdio caches are only served while launch approval remains valid. Entries are evicted on configuration, credential, or OAuth-grant changes, disconnect, or **Reset connections**.
- **Encrypted credentials** — On the desktop app, provider credentials, MCP OAuth sessions, and custom MCP environment/header values use the operating system's encrypted credential storage (on Linux, Aiden refuses to store secrets if only Electron's reversible `basic_text` backend is available, and Bot authority specifically requires an unlocked Secret Service provider). The headless CLI (`packages/cli`) encrypts `auth.json` and `credentials/insights.json` (MCP sign-ins) with AES-256-GCM using an owner-private wrapping key (`0600`), and Antigravity ACP tokens / Bot VM guest SSH keys (`0600`) live in private profile directories.
- **Sealed pending connectors** — Pending local connectors are sealed before launch approval; copying portable config copies only their markers. In Settings, **Review and approve** opens an explicit review of the exact command, arguments, and saved environment overrides, then rechecks the effective launch before granting consent.
- **Renderer isolation** — The Electron renderer is sandboxed, has no direct Node.js access, and communicates with the main process only through an allowlisted context bridge.
- **`aiden://` links** — The packaged desktop app registers itself as the OS handler for `aiden://chat/<id>`. Any local app or web page can invoke that URL, so Aiden treats it as untrusted input: Aiden allows only strict `aiden://chat/<id>` links (one safe chat ID segment; no other host, path, query, fragment, credentials, port, percent-encoding, or non-NFKC ID) and opens only an existing saved ordinary chat in an existing workspace. A link only navigates the main window — it cannot run prompts, commands or approvals, change settings, return chat data to the caller, or cause network/analytics traffic; rejected links do nothing beyond focusing Aiden. Development runs do not register the OS handler unless `AIDEN_DEV_DEEP_LINK_PROTOCOL=1` is set. See [Chat links and cross-workspace search](chat-links.md).

## Network boundaries

Apart from release update checks and the anonymous usage data described below, network access happens only when a feature you enabled needs it:

- **Hosted models** receive the conversation content sent to them.
- **Cloud transcription** receives selected audio when used.
- **Web Search & page fetch** send search queries to the configured search provider, plain page requests to public URLs the agent reads (never to this computer or private networks), and page text plus field names to Cloudflare when opt-in extract mode is on.
- **Remote MCP servers** receive tool requests you allow.
- **Model downloads** (such as speech models or explicitly installed runtimes) contact their pinned upstream host.
- **Pull request follow-through** (`/follow`) reads PR state from GitHub every few minutes until the follow ends.

A fully local session can run with a local model (Ollama or LM Studio), on-device voice (Parakeet or Nemotron), no remote MCP servers, and web search disabled.

## Anonymous usage data and crash reports

Release builds of the desktop app send anonymous usage data to PostHog (`https://us.i.posthog.com`): app launches, daily use, setup, updates, feature usage, and sanitized crash reports, keyed by a random install ID — never chats, files, user paths, or keys (crash stack traces retain only app-bundle-relative `app:///…` paths).

It is on by default and can be turned off in **Settings → About → Usage data**, with `DO_NOT_TRACK=1`, or with `AIDEN_ANALYTICS=0` (on the headless server, setting `CI` also disables sending). You can inspect every event and field Aiden can send under **What's sent** in Settings and in [Usage data and crash reports](analytics.md). Development builds and headless servers built from a clone never send; distributed server builds have their own switch (`aiden telemetry off`), and `aiden run` never sends any.

## macOS Computer Use

On macOS, Computer Use is an opt-in beta with a global switch, permission checks, and exact target binding. The model's first Computer Use call in a chat raises an explicit access card (**Deny**, **Allow in this chat**, or **Always allow** from its menu), and Settings can revoke permissions at any time. Computer Use is omitted from Linux builds. See [Computer Use integration](computer-use-integration.md) for the complete boundary.
