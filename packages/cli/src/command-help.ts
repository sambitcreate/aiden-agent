/**
 * Every first word `dispatchCommand` handles. A word missing here is refused
 * before dispatch, so add a new command to this list, its `case` in
 * `commands.ts` and `aiden help` together (tests/runtime.test.mjs checks the
 * list against help).
 */
export const CLI_COMMANDS: readonly string[] = [
  "serve",
  "run",
  "service",
  "remote",
  "apps",
  "auth",
  "provider",
  "workspace",
  "mcp",
  "hooks",
  "schedule",
  "bots",
  "speech",
  "app",
  "catalog",
  "web-search",
  "search",
  "import",
  "export",
  "files",
  "git",
  "worktree",
  "telemetry",
  "help",
];

// Kept free of imports: the entry prints this for `aiden help` (and bare
// `aiden`) before any of the runtime is loaded.
export const CLI_COMMAND_HELP = `Aiden commands:
  serve [--no-remote] [--pair lan|tailscale|--no-pair] [--daemon] | stop | status
                                            Server for phones and other clients (Remote on by default)
  run --provider <id> --model <id> [--thinking <level>] [--json] < task.md
                                            Do one task in the current folder with Full access, then exit
  service install [--network local|tailscale|both] [--no-pair] | uninstall | status
                                            Run the server at login and boot (systemd or launchd)
  remote status|devices|pair lan|tailscale|pair-status|pair-cancel <id>|revoke <id>|roots|approve-root <path>
  remote network local|tailscale|both        Who can reach the server; Tailscale is set up for you
  remote check                               Check each step a phone needs to reach the server, with fixes
  remote remove-root <id>|mode lan|tailscale|both|tailscale-connect|tailscale-disconnect|tailscale-review|tailscale-takeover <token>|tailscale-reconcile
                                            Advanced Remote roots and Tailscale controls
  apps list|connect <name> [--access read|supervised]|revoke <id>|on|off
                                            Outside apps (Claude Code, Codex) on the local /mcp endpoint
  auth list|login|logout                     Provider credentials (OAuth or API key)
  provider list|import <models.json>         Custom OpenAI-compatible/Ollama/LM Studio providers
  workspace list|add|remove|access|scratch    Workspace registry and tool approval tiers
  mcp list|presets|add|preset|login|logout|remove  MCP servers and browser OAuth
  hooks list|approve <id> <digest>|disable <id>|enable <id>|test <id> <digest>|pause|resume
                                            Commands Aiden runs on chat, Bot and routine events
  schedule list|status|save <file>|validate <file>|preview <cron> [timezone]|runs|notifications [since-ms]|test|run|pause|resume|remove <id>
  bots list|get|catalog|notice|acknowledge|create|update|access|chat|chat-access|pause|unpause <id>
  bots enable-durable                       Back up legacy Bot history; restart daemon to switch
  bots session|send|resume|dismiss|stop|delete|approvals|approve
  speech status|download|select|delete <id>|transcribe <pcm16-file> <model-id>
  app help|status|get <topic>|set <control> <value> <revision> [operation-id]
  catalog refresh|models-dev fetch|models-dev status
  web-search show|import <settings.json>     Provider routing; keys from environment
  search <query>                            Search all session titles/previews
  import <desktop-journal|aiden-chat.json>   Copy a conversation into a new local session (search, export)
  export <session.jsonl> [output.aiden-chat.json]
  files list|read <relative-path>           Inspect bounded workspace files
  git status|review|branches|worktrees
  worktree list|create <branch>|remove <path>
  telemetry status|on|off                   Anonymous usage and crash data
  help | --version
`;
