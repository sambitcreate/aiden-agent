# ~/.aiden

This folder is yours. Aiden creates it on first run and re-reads it whenever the
window regains focus, so you can edit anything here by hand and the app picks the
change up without a restart.

## config.json

Your portable configuration. Copy it to another computer to take your setup with
you.

| Field | What it holds |
| --- | --- |
| `providers` | Custom provider connections: `id`, `kind`, `label`, `baseUrl`, `needsKey`, `defaultModel`, `deployment`. |
| `providerIdAliases` | Append-only record of provider IDs Aiden has renamed. Leave it alone unless you know why it exists. |
| `mcpServers` | MCP server definitions. Environment and header values, and a custom server's OAuth client secret, are not stored here: each keeps an `aiden-secret:v1:…` marker and the value lives in the keychain. A value typed here by hand is moved to encrypted storage when Aiden ingests the file, even while launch is pending. If secure storage is unavailable, the local connector stays blocked. Local commands added by hand run only after explicit review and approval in Settings → Skills & Connectors → Connectors. |
| `skills` | Inline skills: `name`, `description`, `instructions`, `enabled`. |
| `agentSlider` | The Agent Slider: `version` (1), `stops` (3 to 7, left to right, each with an `id`, a `label` of up to 24 characters, an optional `providerId` and `model` given together, and an optional `thinkingLevel`) and `homeStopId`. A stop with no model reads as "Choose a model". If the slider is malformed it is ignored until you fix it or change it in the app. |

Aiden rewrites this file when you change those settings in the UI, so it round
trips in both directions. Invalid JSON is ignored in favour of the built-in
defaults, and nothing is written back until you next change one of these settings
from the UI.

On macOS and Linux this directory is private (0700), and configuration and
migration/recovery files are owner-only (0600). The directory may be a symlink
(for example from a dotfile manager) when the link, the folder holding it and the
folder it points to all belong to you; that folder is then made private. A
symlinked or hard-linked config file, or foreign ownership, blocks access. Use a dedicated
owned directory for AIDEN_CONFIG_DIR, never your home or a shared directory.
Windows permissions depend on its ACLs; chmod is not an equivalent guarantee.

## What is deliberately not here

**API keys and OAuth tokens, plus MCP environment and header values.** They are
encrypted against this computer's keychain and stay in Aiden's application-support
folder. After copying `config.json` to a new computer your providers appear with no
key attached and MCP servers ask for their values again; re-enter them there.
The generic launch card keeps saved values masked. Review and approve opens the
exact command, arguments and stored environment overrides in a native confirmation;
Cancel is the default, and changed values require a fresh review.

**Model lists.** `providers[].models` is discovery output rather than
configuration, so it is cached per computer and refilled when you refresh a
provider's models.

**Workspaces, UI preferences, and chat history.** Workspaces point at absolute
folder paths and git worktrees that exist on one computer only, so they stay
on that computer along with your theme, sidebar, and window state.

## skill/ and skills/

Folder-based Agent Skills, one folder per skill with a `SKILL.md` inside:

```
~/.aiden/skills/my-skill/SKILL.md
```

These are separate from the `skills` array in `config.json`. The array holds
skills typed into Aiden's UI; these folders hold skills that live as files and can
be version-controlled. Both are offered to the agent.

## scripts/

Executables that scheduled tasks may run by name.
