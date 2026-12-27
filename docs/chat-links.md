# Chat links and cross-workspace search

## Searching chats across workspaces

**Search chats** (`⇧⌘F`, or `⌘K` → **Chats**) searches every workspace on this
computer, not only the active one. Each chat row shows its title, workspace
name and last-updated date; chats in a hidden No workspace folder are grouped
under **Chats** (see [Chats without a workspace](no-workspace-chats.md)).

- Search matches chat titles, workspace display names, exact chat IDs, and
  chat IDs of four or more characters typed as a prefix. Dates are not
  searchable, so a day number does not match every chat from that day.
- Chats in the active workspace win ties ahead of chats in other workspaces;
  otherwise newer chats come first and stronger title matches win.
- Paste an `aiden://chat/<id>` link into the search box to jump straight to its
  chat. If no saved chat on this computer matches the link, the palette says so
  instead of showing an empty list.
- Long results paginate with **Show more**.

Assistant threads, Bot chats, feature-owned chats and chats whose workspace was
removed are not listed or openable in the main window's chat search.

## Copying a chat link

Use **Copy chat link** from `⌘K` or the **Chat** menu (you can assign a shortcut
in **Settings → Keyboard shortcuts**) to copy `aiden://chat/<id>` for the open
chat. The command is available only for saved ordinary chats in an existing
workspace. Temporary (Floating Quick Chat) chats, Assistant threads, Bot chats,
Design Studio chats and chats in a removed workspace have no link; save or
attach a Temporary chat first if you want one.

## Opening `aiden://chat/<id>` links

The packaged desktop app registers `aiden://chat/<id>` as its OS URL handler on
macOS and Linux (including the `.deb`, `.rpm` and AppImage installs). Opening a
link brings Aiden to the front, starting it if needed, and opens the matching
chat in the main window.

- Only `aiden://chat/<id>` links are accepted. The parser is an explicit
  allowlist: the scheme must be `aiden:`, the host must be `chat`, the path must
  be one safe chat ID segment (letters, digits, `.`, `_`, `:`, `-`, at most 160
  characters, NFKC-normalized), and the URL must not contain query parameters,
  a fragment, percent-encoding, credentials, a port, extra path segments, or
  backslashes. Everything else is rejected.
- A link opens only an existing saved ordinary chat in an existing workspace.
  Missing or deleted chats, Assistant threads, Bots, feature-owned chats,
  Temporary chats and chats in a removed workspace show a **Chat not found**
  toast without changing the current view.
- Links only navigate. They cannot run prompts or commands, approve actions,
  change settings, read a chat back to the caller, or trigger network or
  analytics traffic. Opening the app from a rejected malformed link merely
  focuses Aiden.
- Development runs (`npm run dev`) do not register the OS `aiden://` handler by
  default, so they do not steal links from an installed Aiden Agent. Set
  `AIDEN_DEV_DEEP_LINK_PROTOCOL=1` only when a development or E2E run
  intentionally needs the OS handler; see [Development and architecture](development.md).

## Privacy and security

Because the OS URL handler can be invoked by any local app or web page, Aiden
treats every incoming URL as untrusted input. Validation happens in the main
process before any renderer navigation: invalid URLs are logged and dropped
with no navigation side effect, and well-formed links are checked against the
local chat and workspace stores before a route is chosen. The link carries only
a chat ID, and nothing about the chat is returned to the app or page that
opened it. See [Privacy and trust](privacy.md).
