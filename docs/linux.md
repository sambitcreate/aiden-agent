# Linux desktop support

Aiden Agent's release pipeline produces native x64 and arm64 Linux builds as
AppImage, Debian, and RPM packages, published with every release. The `.deb` and `.rpm` formats are
recommended because the distro package manager installs Electron's runtime
libraries and owns replacement or removal. AppImage is the portable fallback.

## Install

The cross-platform installer detects macOS or Linux, the native architecture,
and common Debian or RPM distribution families (other distributions, including
Arch and Omarchy, get the AppImage):

```sh
curl -fsSL https://raw.githubusercontent.com/sambitcreate/aiden-agent/main/install.sh | sh
```

Linux installations (and macOS installations for releases after `v0.70.0`)
require a current trusted GitHub CLI so the selected archive—and `SHA256SUMS`
for releases after `v0.70.0`—can be checked against Aiden's main-branch
release-workflow attestation before mounting a DMG or installing a package.
Releases through `v0.70.0` predate macOS DMG and `SHA256SUMS` attestations, so
Linux still verifies package provenance on those releases while macOS verifies
checksums plus Apple `codesign`/Gatekeeper and rejects `--expected-commit`. The
installer needs `gh` 2.68 or newer and stops with an OS-specific install or
upgrade hint otherwise; Linux distribution archives can be much older (Ubuntu
26.04 ships 2.46, which has no `gh attestation` command), so install `gh` from
the [GitHub CLI package repository](https://github.com/cli/cli/blob/trunk/docs/install_linux.md)
on Linux (`sudo pacman -S github-cli` on Arch-family hosts, or `brew install gh` /
`https://cli.github.com` on macOS) when the
installed copy is missing or rejected. Pass an independently reviewed release
commit for the strictest path:

```sh
curl -fsSL https://raw.githubusercontent.com/sambitcreate/aiden-agent/main/install.sh | \
  sh -s -- --expected-commit REPLACE_WITH_APPROVED_40_CHARACTER_COMMIT
```

Without that option, the installer pins verification to the exact commit in the
GitHub release record and says so. This is convenient release authentication,
not approval for the separate Computer Use runtime boundary. Use `--user` for a
writable AppImage under `~/.local/share/aiden-agent`, or `--download-only DIR`
to retain the verified package without installing it. `--plan --version X.Y.Z`
prints the platform decision without network access.

An AppImage install also writes
`applications/com.sambitcreate.aiden-agent.desktop` (launching
`~/.local/bin/aiden-agent`) and, when the AppImage carries one, the icon at
`icons/hicolor/512x512/apps/aiden-agent.png` under `$XDG_DATA_HOME` (default
`~/.local/share`), then refreshes the
desktop and icon caches when `update-desktop-database` or
`gtk-update-icon-cache` is installed. It refuses symlinked or directory
destinations, and skips the desktop entry when the home path contains `=` or a control
character such as a tab, which desktop entries cannot launch. When neither `fusermount3` nor
`fusermount` is found, it prints how to install FUSE (`sudo pacman -S fuse3` on
Arch) or use `--appimage-extract-and-run`. `--plan` and `--download-only` never
touch these files.

You can also download the package for your architecture manually from
[GitHub Releases](https://github.com/sambitcreate/aiden-agent/releases):

Debian, Ubuntu, Linux Mint, Pop!\_OS, and related distributions:

```sh
sudo apt install ./Aiden-Agent-*-linux.deb
```

Fedora, RHEL, Rocky Linux, and other RPM-based distributions:

```sh
sudo dnf install ./Aiden-Agent-*-linux.rpm
```

Portable AppImage:

```sh
chmod +x Aiden-Agent-*-linux.AppImage
./Aiden-Agent-*-linux.AppImage
```

The AppImage uses a pinned static launcher, so it does not depend on the legacy
FUSE 2 userspace library. A container, locked-down host, or other environment
without a usable FUSE mount can still use AppImage's extraction fallback:

```sh
./Aiden-Agent-*-linux.AppImage --appimage-extract-and-run
```

## Desktop requirements

- A glibc 2.34 or newer x64 or arm64 desktop distribution supported by
  Electron. This includes RHEL/Rocky Linux 9, Debian 12, Ubuntu 22.04, and newer
  releases in those families.
- A working graphical session under X11 or Wayland.
- A Secret Service or KWallet credential backend when saving provider, MCP,
  ChatGPT, or model-data credentials. GNOME Keyring, KDE Wallet, and compatible
  desktop keyrings provide this on common desktop installations.
- `tar` (plus `bzip2` for `.tar.bz2` sherpa-onnx archives) for on-device
  speech-model installation, and `openssl` (`/usr/bin/openssl` or on `PATH`)
  only when the optional nearby Aiden On The Go listener creates its local TLS
  identity.
- Tailscale only when the optional private-tailnet remote route is selected.
- `gio` (GLib's `libglib2.0-bin` on Debian and Ubuntu, `glib2` on Fedora and
  RHEL) only for design mode's live apps, whose Adopt, Move page file to
  Trash, and undo of a Duplicate page as variant move a file to the Trash.
  Without it, Adopt and Move page file to Trash leave files and frames as they
  were, and undoing a copy leaves the copy on disk.

Aiden deliberately refuses to save secrets when Electron reports the Linux
`basic_text` backend. Unlock or configure the desktop keyring and restart Aiden;
the app will not silently downgrade credentials to reversible local storage.
Chromium only picks a keyring on desktops it recognizes (GNOME, KDE, Xfce,
Cinnamon and similar), so on others, such as Hyprland, sway, or niri, Aiden
checks the local session D-Bus once at launch for an active or activatable
`org.freedesktop.secrets` (then `org.kde.kwalletd6` or `org.kde.kwalletd5`) and
passes the matching `--password-store` (`gnome-libsecret`, `kwallet6`, or
`kwallet5`). An explicit `--password-store` always wins. On those desktops, run
`gnome-keyring-daemon` (or another Secret Service provider) in the session, or
launch Aiden with `--password-store=gnome-libsecret`.
The stores don't share secrets. On one machine with both KDE Plasma and
Hyprland, Plasma sessions use `kwallet6`, while a Hyprland session that answers
on `org.freedesktop.secrets` gets `gnome-libsecret`, so keys saved in one
session aren't there in the other. If you switch between them, launch Aiden
with the same `--password-store` in both.
Keyless local connections such as LM Studio and Ollama do not use secret
storage and remain available when no keyring session is running.

## On-device dictation

Settings → Voice & Speech lists the sherpa-onnx models (Parakeet TDT 0.6B v3
and v2, Canary, Whisper, SenseVoice and Moonshine) and, on x64 and arm64, the two streaming
GGUF models: **Parakeet Unified English 0.6B** and **Nemotron 3.5 Streaming
0.6B**. A model downloads only when you choose Download. The streaming models run
through transcribe.cpp, which ships unpacked in every Linux package
(`@transcribe-cpp/linux-<arch>-cpu-vulkan`, about 64 MB on x64 and 52 MB on
arm64, plus `koffi`).

transcribe.cpp uses the GPU through Vulkan when the system has a Vulkan loader
(`libvulkan.so.1`) and a working driver. ggml loads the Vulkan backend at run
time, so a host without the loader runs the same models on the CPU instead. If
a model fails to load or decode on the GPU, Aiden reloads it on the CPU and
keeps the speech worker there until it restarts. The libraries need glibc 2.27
or newer, below the app's own baseline.

## Tailscale remote access

Tailscale installs its CLI at `/usr/bin/tailscale` on mainstream Linux
packages. After signing in, grant your desktop user one-time permission to
manage Serve routes:

```sh
sudo tailscale set --operator=$USER
```

Aiden changes only its scoped `/api/aiden/v1` HTTPS Serve path and preserves
unrelated Serve configuration. Without the operator grant, status remains
readable but Aiden reports the permission requirement instead of claiming an
uncertain connection. On a headless server, `aiden remote check` lists each
Tailscale step (including this operator grant) with its fix, and
`aiden service install` in a terminal offers to run the grant for you when
Tailscale refuses it.

## Platform behavior

The workspace agent, providers, local models, MCP, skills, Web Search,
web page reading with extract mode,
schedules, terminal, Git, file editor, generative UI artifacts, workspace
artifacts, Design mode (including live app dev servers and Vite/Next.js React component card boards), coding follow-through (background jobs, followed pull requests,
`/until` checks and check-backs), [chats that run other chats](chats-that-run-chats.md), diagnostics,
Gemini voice transcription, remote access, notifications, profile, themes, and
native subagents and [hooks](hooks.md) use the same contracts as macOS. Linux-specific integrations include:

- Aiden's own title bar: no separate desktop title bar or menu bar strip.
  Minimize, maximize/restore and close sit at the right end of Aiden's top bar,
  the main menu button (☰) at the left opens the File, Edit, View, Go, Chat,
  Window and Help menus, their keyboard shortcuts keep working, and dragging or
  double-clicking empty top-bar space moves or maximizes the window. Turn on
  **Settings → Appearance → Window → Use system title bar** to get the
  desktop's own title bar and the classic menu bar back after a restart. Tiling
  window managers (sway, Hyprland, i3, niri and similar) use the system title
  bar unless you turn that switch off; there the classic menu bar stays hidden
  until you press Alt, and the ☰ main menu button sits at the left of Aiden's
  top bar instead. Aiden's buttons always sit on the right and do not follow
  the desktop's button-layout setting;
- Ctrl-based app and global shortcuts, including the Wayland Global Shortcuts
  portal on desktops that implement it;
- Vulkan disabled on Wayland sessions to avoid Chromium's Ozone incompatibility
  warning (pass `--ozone-platform=x11` to keep the default feature set). This,
  the screen-share picker, and floating-window placement follow the
  `--ozone-platform` Chromium actually selected: an explicit switch wins,
  otherwise `XDG_SESSION_TYPE=wayland` selects Wayland;
- editor and terminal discovery through `PATH`, Snap command locations,
  JetBrains Toolbox scripts, and common Flatpak application IDs — including
  Antigravity, T3 Code, Linux terminals (`xdg-terminal-exec` preferred on
  Omarchy, plus `foot`, `ghostty`, `alacritty`, `kitty`, and `wezterm`), and
  terminal-backed TUI launchers (`nvim` and `yazi`) launched via the detected
  terminal with direct argv (no shell interpolation);
- opening folders with the default desktop file manager, and revealing files
  via `org.freedesktop.FileManager1` with an automatic fallback to opening the
  parent folder when no D-Bus file manager service is available;
- browser cookie import for Chrome, upstream Chromium (`~/.config/chromium`,
  `Chromium Safe Storage`), Brave, Edge, Vivaldi, Opera, Helium, and Firefox;
- a minimal `StatusNotifierItem` tray icon (`Open Aiden` / `Quit Aiden`) shown
  when Aiden Remote keeps the app running after all desktop windows are closed;
- desktop notifications (including keep-going goal settle notices) routed
  through Electron's main-process `Notification` API;
- profile snapshot export through a Save dialog;
- bundled Node mDNS publication for nearby Aiden On The Go discovery, without
  requiring Apple's `dns-sd` utility;
- the Inbox (Beta) sidebar's Needs you count on the app icon through
  `app.setBadgeCount`, shown by launchers that read the Unity launcher API
  (for example Ubuntu's Dock or KDE's task manager) and ignored elsewhere. Settings →
  Appearance → Sidebar names it **Show Needs you count on the app icon**;
- keeping the computer awake while Aiden works (Settings → Scheduled tasks →
  While you're away → **Keep this computer awake while Aiden works**) asks the
  desktop's inhibit service over D-Bus through Electron's power-save blocker.
  It is best-effort: GNOME and KDE honour it, while a minimal window manager
  with no inhibit service can still suspend on its own timer. Check that the
  hold took effect with `systemd-inhibit --list` while a chat answers. Closing
  a laptop's lid still follows the desktop's lid setting. A check-back or Bot
  wake-up due within the hour holds only on AC power; Linux sends Electron no
  plug or unplug events, so while one is due Aiden reads the power source
  again every 5 minutes.

Bots use the same roster, definitions, access controls, conversations, and
schedules as macOS. Their native authority helper requires an
unlocked Secret Service collection (for example GNOME Keyring, or a KDE Wallet
that exposes the Secret Service API). KWallet support for Electron credentials
alone does not establish this requirement. Bot authority and rollback anchors
never fall back to files or plaintext. If the helper or keyring is unavailable,
Bot operations fail closed while ordinary workspace chat remains available;
unlock or configure the keyring and restart Aiden to restore Bot access.

[Open work](bot-open-work.md) is available on the Linux desktop and its paired phones, with the same records, Undo and linked Stop controls as macOS. [Connected-app watches](bot-routines.md#connected-app-watches) and their tour tile are also available wherever Linux Bots are supported. Choose an existing Google Calendar account through Composio and an explicit calendar; desktop and paired phones can preview, save, edit, pause/resume, run or remove the watch. Connect Composio in the foreground first and grant this Bot Schedules and its Composio service allowance. Checks reuse that approved live connection and never sign in or reconnect in the background. iMCP Mail remains Mac-only, and the standalone CLI does not advertise watch management.

[Routine models](bot-routine-models.md), thinking and explicitly chosen fallback are also available wherever Linux Bots are enabled. The owning host binds each accepted run’s selection across queues and recovery; phones manage choices through the negotiated `bot:routine-models` surface. Unconfirmed provider cost requires the same explicit Resume confirmation as on macOS.

Aiden Live (voice) works on Linux: talking, captions, chat by voice, voice
approvals and moving through Aiden's own window behave as on macOS. Linux has
no app microphone permission, so Live's setup shows the microphone as ready and
Live uses the input chosen in Settings → Voice & Speech → Aiden Live (or the
system default). Live can't act in other apps on Linux, because that needs
Computer Use. Screen share works: on Wayland, **Choose…** opens the desktop's
own screen-sharing picker (the xdg-desktop-portal dialog, which needs PipeWire
and your desktop's portal backend); on X11, Aiden shows its own picker of
screens and windows. Either way Live sees one frame a second, only while it
runs.

Computer Use and Apple Foundation Models are not included in the Linux
build. Their settings, navigation, onboarding promises, helper bundles, and
chat controls are omitted. Bot computers (a Debian Linux VM per Bot) need a Mac with
Apple silicon, so on Linux the Settings → Bots → Computers tab, the Bot
settings Computer section, the Bot panel's Computer card and view and the
Capabilities gallery's Bot computers tile do not appear, and no Lume code runs. Connectors
served by a Mac app (iMCP) are not offered: Settings → Connectors leaves out
their cards, and a saved one carried over from a Mac never runs. Global dictation remains available when the desktop can register its
shortcut. It pastes into the focused app with a keystroke tool instead of the
macOS Accessibility transaction (see [Dictation paste](#dictation-paste)), and
copies the transcript when no tool works. To use hold-to-dictate, choose Hold
in Settings → Voice & Speech and assign a shortcut in your desktop’s Global Shortcuts
portal. Hold setup requires the package's desktop entry to be installed under a
system or user applications directory (`$XDG_DATA_HOME/applications`, default
`~/.local/share/applications`, or an `applications` directory under
`$XDG_DATA_DIRS`); the installer writes it for AppImage installs, while
development runs and AppImages run without the installer retain toggle
dictation. Setup is explicit for each app session; startup never opens a permission
dialog. Aiden suggests its own dictation shortcut (for example `CTRL+SHIFT+d`)
as the preferred trigger when the portal can express it. The desktop may assign
a different trigger, which Aiden displays. If
the session ends, or shortcuts are edited, Aiden returns to toggle behavior.
Desktops without this portal keep toggle dictation. Wayland compositors own final
placement of floating auxiliary windows (the dictation pill and the Floating Quick
Chat window), so exact screen coordinates may vary under Wayland. These windows
have fixed titles for window rules: `Aiden Dictation`, `Aiden Quick Chat`,
`Aiden Browser Popup` (sign-in and other web popups) and
`Browser Picture in Picture`. On Wayland tiling window managers the Quick Chat
window is sized to its card, with no transparent shadow margin for the
compositor to border or blur. Floating Quick
Chat (`Ctrl+Shift+Space` by default) registers through Aiden's standard global
shortcut mechanism (`globalShortcut`, like toggle dictation — not the
hold-to-dictate Global Shortcuts portal) and can be rebound or disabled in
Settings → Keyboard shortcuts.

Provider inventories may refresh only from the provider services the user has configured,
except the pinned pi.dev model overlay, which Aiden revalidates at launch and then hourly.
Descriptive model metadata uses the bundled release snapshot or a validated device-local
display cache. The explicit **Update model catalogs** action in Settings → Providers →
Advanced may refresh that cache; models.dev, image catalogs, and ordinary reads stay manual-only.

### Rust app differences

The Rust app follows this page except where its own parts replace Electron's:

- **Keyring.** Without `--password-store`, a session whose desktop is not one Chromium
  knows (Hyprland, sway, niri) uses the first of `org.freedesktop.secrets`,
  `org.kde.kwalletd6` and `org.kde.kwalletd5` that the session bus lists. The lookup
  runs once at launch, only on a local bus address, and gives up after half a second.
  The Rust app reads only the Secret Service: with a KWallet choice it reports that
  secure storage is unavailable instead of saving anything. Start a Secret Service
  provider, or pass `--password-store=gnome-libsecret`.
- **Window system.** Rune picks Wayland or X11 itself, so `--ozone-platform` and the
  Vulkan switch have no effect. Quick Chat fills its window without a shadow margin on
  tiling Wayland desktops. Window rules can match `Aiden Dictation` and
  `Aiden Quick Chat`; sign-in popups open as browser tabs, so there is no
  `Aiden Browser Popup` window.
- **Closed windows.** While Aiden Remote runs, closing the last window leaves a tray
  icon with **Open Aiden** and **Quit Aiden**. Without Aiden Remote, closing it quits.
- **Show in folder.** Aiden asks `org.freedesktop.FileManager1` over `gdbus` or
  `dbus-send`, and opens the folder that holds the file when no file manager answers.
- **Keep-going goals.** A goal that finishes, needs you or stops shows a desktop notice
  unless that chat is open in the focused window. Clicking a notice does not open the
  chat yet, on any platform.
- **Hold-to-dictate.** The portal request carries your dictation shortcut as the
  preferred trigger when the portal can express it. While the desktop asks, **Press to
  toggle** takes the question back, and a new dictation shortcut wins over the one the
  desktop was asked for. If the session ends during a dictation, Aiden cancels it.
- **Clipboard for dictation.** Aiden writes the transcript with `wl-copy`, `xclip` or
  `xsel` when one is installed, else to the clipboard itself. When neither takes it, Aiden
  sends no paste keys and says so. History, when it is on, keeps the transcript.
- **Bots that can't start.** When something other than the keyring stops the Bots from
  starting, **Try again** in their list starts them again without a restart.

### Dictation paste

After a dictation, Aiden puts the transcript on the clipboard and sends the
paste keys with the first keystroke tool that works. It looks for the tools in
the directories on `PATH` (never through a shell) and tries them in this order:

| Session                                 | Tools, in order                        | Install                                              |
| --------------------------------------- | -------------------------------------- | ---------------------------------------------------- |
| X11                                     | `xdotool`, then `ydotool`              | `sudo apt install xdotool`                           |
| Wayland (Sway, Hyprland, other wlroots) | `wtype`, then `dotool`, then `ydotool` | `sudo apt install wtype` (or `sudo pacman -S wtype`) |
| GNOME or KDE on Wayland                 | `dotool`, then `ydotool`               | `dotool` or `ydotool` (below)                        |

GNOME (Mutter) and KDE (KWin) on Wayland do not offer the virtual-keyboard
protocol `wtype` needs, so only the tools that type through the kernel's
`uinput` device work there:

- **dotool** needs your user in the `input` group:
  `sudo usermod -aG input $USER`, then log out and back in.
- **ydotool** needs its daemon, `ydotoold`, running (for example
  `systemctl --user enable --now ydotoold` where the package ships that unit).
  Aiden finds the daemon's socket through `YDOTOOL_SOCKET`, or in
  `$XDG_RUNTIME_DIR/.ydotool_socket`, `/tmp/.ydotool_socket` or
  `/run/ydotoold/socket` when that variable is unset; it uses a socket only if
  root or you own it. Aiden reads `ydotool key --help` to tell the 1.x raw
  keycode syntax from the older `ctrl+v` syntax.

If a tool is installed but fails (no daemon, no `uinput` access, a compositor
without the protocol), Aiden tries the next one. If none works, the transcript
stays on the clipboard and the dictation pill names a tool to install. A tool
that does not finish within a few seconds is stopped; Aiden then leaves the
transcript on the clipboard and does not try another tool, because the paste
may already have happened. Settings → Voice & Speech → Voice shows the tool
Aiden found under **Paste tool**.

**Paste method** in the same place chooses how the transcript arrives:

- **Ctrl+V** (default) pastes it, then puts your previous clipboard text back
  after half a second, but only if the clipboard still holds the transcript.
  Linux apps read pasted text only when they handle the keys, so restoring
  sooner would paste the old text. A paste that fails never restores.
- **Ctrl+Shift+V** is the same for terminals that paste with those keys.
- **Shift+Insert** also puts the transcript on the primary selection, which
  many terminals paste from, and restores that too.
- **Super+V** is the same as Ctrl+V with the Super key, for setups such as
  Omarchy that bind Super+V to a universal paste.
- **Type the text** types the transcript key by key with the same tools and
  leaves the clipboard alone. It is slower, and some characters may not type.
  `kwtype` is not used, because it accepts the text only as a command-line
  argument.
- **Copy only** never sends keys.

On Wayland, Aiden writes the clipboard with `wl-copy` when it is on `PATH`
(`sudo apt install wl-clipboard`), so the copy still lands while another app
has focus, and falls back to its own clipboard otherwise. The transcript is
never passed as a command-line argument, where other programs could read it
from the process list; `wl-copy` gets it on standard input. Typing sends it on the tool's
standard input. `xdotool` clears modifiers a hold-to-dictate shortcut may still
hold, and Aiden waits 60 ms before sending the paste keys.

## Arch Linux & Omarchy

Arch Linux and [Omarchy](https://omarchy.org/) (`quattro` and standard Hyprland
setups) are supported through either the AUR package or the portable AppImage.

### Install on Arch Linux & Omarchy

**AUR (`aiden-agent-bin`) — recommended:**

```sh
yay -S aiden-agent-bin
# or: paru -S aiden-agent-bin
```

`aiden-agent-bin` installs the verified release build under `/opt/Aiden Agent/`,
records `pacman` package ownership (`resources/package-type` set to `pacman`),
and omits the `.deb`/`.rpm` `pkexec` updater helper. Update Aiden normally with
your AUR helper (`yay -Syu` / `paru -Syu`) instead of in-app self-update.

**AppImage fallback (`fuse3`):**

Arch Linux ships FUSE 3 rather than legacy FUSE 2. Install `fuse3` to run the
AppImage directly:

```sh
sudo pacman -S fuse3
chmod +x Aiden-Agent-*-linux.AppImage
./Aiden-Agent-*-linux.AppImage
```

If FUSE mounts are unavailable (for example in a container or restricted
namespace), use `./Aiden-Agent-*-linux.AppImage --appimage-extract-and-run`.

### Arch & Omarchy runtime dependencies

Install the packages that match the Aiden features you use:

```sh
# Core keyring, Bot Secret Service authority (libsecret-1.so.0), and speech-model extraction
sudo pacman -S gnome-keyring libsecret tar bzip2

# Wayland dictation paste (Hyprland / wlroots), GPU speech decoding, and screen-share / global-shortcuts portal
sudo pacman -S wtype vulkan-icd-loader xdg-desktop-portal-hyprland pipewire wireplumber

# Optional: nearby LAN `.local` resolution for headless `aiden serve`
sudo pacman -S avahi nss-mdns && sudo systemctl enable --now avahi-daemon
```

- **`gnome-keyring` and `libsecret`:** Aiden refuses Electron's plaintext
  `basic_text` credential store and Bot authority storage links directly
  against `libsecret-1.so.0`. Ensure GNOME Keyring is unlocked for your session
  (for example via PAM `pam_gnome_keyring.so` or
  `gnome-keyring-daemon --start --components=secrets`). If a minimal Wayland
  launcher leaves `DBUS_SESSION_BUS_ADDRESS` unset while `XDG_RUNTIME_DIR` is
  set, Aiden derives `unix:path=$XDG_RUNTIME_DIR/bus` when that socket exists.
  If your keyring is locked, not running, or `libsecret-1.so.0` is missing,
  Bots fail closed and show the specific recovery step in the Bots view.
- **`wtype` and Omarchy `Super+V`:** `wtype` provides zero-daemon Wayland
  paste on Hyprland. Omarchy uses `Super+V` for its universal paste shortcut in
  many setups while individual apps and terminals accept `Ctrl+V` or
  `Ctrl+Shift+V`. Choose **Super+V**, **Ctrl+V**, **Ctrl+Shift+V**,
  **Shift+Insert**, **Type the text**, or **Copy only** under **Settings →
  Voice & Speech → Voice → Paste method** to match your workflow.
- **`vulkan-icd-loader`:** Enables GPU-accelerated streaming dictation through
  `transcribe.cpp` (install your GPU's ICD alongside it, such as
  `vulkan-radeon`, `vulkan-intel`, or `nvidia-utils`). Without it, Aiden falls
  back automatically to CPU decoding.
- **`bzip2` (with `tar`):** Required to unpack downloaded sherpa-onnx
  `.tar.bz2` speech-model archives.
- **`xdg-desktop-portal-hyprland`:** Required for Wayland screen sharing in
  Aiden Live and for hold-to-dictate via the Global Shortcuts portal.
- **Omarchy defaults:** Aiden automatically discovers `xdg-terminal-exec` (plus
  `foot`, `ghostty`, `alacritty`, `kitty`, and `wezterm`), launches `nvim` and
  `yazi` inside the detected terminal (`xdg-terminal-exec` preferred), imports
  cookies from upstream Chromium (`~/.config/chromium`, `Chromium Safe Storage`),
  falls back to opening the parent folder if `org.freedesktop.FileManager1` is
  not installed, and shows a minimal `StatusNotifierItem` tray icon when Aiden
  Remote keeps the app running after closing all windows.

### Hyprland & Omarchy window rules

Aiden uses the desktop class `com.sambitcreate.aiden-agent`. Add the rules
below so the floating auxiliary windows (`Aiden Dictation`, `Aiden Quick Chat`,
and `Browser Picture in Picture`) float cleanly without tiling borders, and so
the dictation pill never steals focus from the window you are dictating into.

**Omarchy `quattro` (Lua):** add these `o.window` calls below the "personal
Hyprland configuration" line at the end of `~/.config/hypr/hyprland.lua`, which
Omarchy loads after its defaults. Omarchy's built-in picture-in-picture rule
already floats and pins `Browser Picture in Picture`, so it needs no rule here.

```lua
-- Aiden Agent floating auxiliary windows
o.window({ class = "^com\\.sambitcreate\\.aiden-agent$", title = "^Aiden Dictation$" }, {
  float = true,
  pin = true,
  no_initial_focus = true,
  no_focus = true,
  border_size = 0,
})
o.window({ class = "^com\\.sambitcreate\\.aiden-agent$", title = "^Aiden Quick Chat$" }, {
  float = true,
  center = true,
  border_size = 0,
})
```

**Standard Hyprland (`~/.config/hypr/hyprland.conf`):**

```ini
# Aiden Agent floating auxiliary windows
windowrule {
  name = aiden-dictation
  match:class = ^(com\.sambitcreate\.aiden-agent)$
  match:title = ^(Aiden Dictation)$
  float = on
  pin = on
  no_initial_focus = on
  no_focus = on
  border_size = 0
}

windowrule {
  name = aiden-quick-chat
  match:class = ^(com\.sambitcreate\.aiden-agent)$
  match:title = ^(Aiden Quick Chat)$
  float = on
  center = on
  border_size = 0
}

windowrule {
  name = aiden-browser-pip
  match:class = ^(com\.sambitcreate\.aiden-agent)$
  match:title = ^(Browser Picture in Picture)$
  float = on
  pin = on
  no_initial_focus = on
  border_size = 0
}
```

If you also load the `hyprbars` plugin on standard Hyprland, add
`hyprbars:no_bar = on` inside each `windowrule` block above (or use the legacy
`windowrulev2 = plugin:hyprbars:nobar, class:^(com\.sambitcreate\.aiden-agent)$, title:^(Aiden Dictation|Aiden Quick Chat|Browser Picture in Picture)$`
form on older Hyprland releases).

## Updates and troubleshooting

Aiden checks for updates in the background and from Settings → About on these
Linux installations:

- `.deb` and `.rpm` packages installed by `apt`, `dnf` or the install command.
  Aiden downloads the package for your architecture in the background. **Update and
  restart** then shows the desktop's password prompt (pkexec) and installs it with
  `apt-get` or `dnf`, which the package manager records as an ordinary upgrade.
  Closing the prompt leaves the running version open and the update ready for
  later; Aiden never installs a package on an ordinary quit. The prompt runs the
  package's own `/opt/Aiden Agent/Helpers/aiden-package-install` as root, which
  copies the download into a root-only folder, checks that copy's SHA-512 digest
  and that it is the `aiden-agent` package at the announced version, and installs
  only that copy. Aiden reads the installed version back before restarting. This needs `pkexec` (Ubuntu, Debian, Fedora and most
  desktops have it) and a `/opt/Aiden Agent` owned by the package. Version 0.67.0
  and earlier cannot update a `.deb` or `.rpm` in-app, so install the first release
  after 0.67.0 once by hand.
- Writable production AppImages mounted by their launcher. Updates retain the
  current AppImage filename.

Downloads are verified against the SHA-512 digest in the architecture-specific
GitHub release feed (`latest-linux.yml` or `latest-linux-arm64.yml`, which list the
AppImage, `.deb` and `.rpm`). Unlike macOS releases, this does not provide Apple
code-signing verification; `install.sh` and the manual `gh attestation verify`
command (see [Release artifact provenance](releasing.md#linux-package-provenance))
remain the way to authenticate the publisher.

```sh
approved_commit=REPLACE_WITH_APPROVED_40_CHARACTER_COMMIT
for subject in Aiden-Agent-*.AppImage Aiden-Agent-*.deb Aiden-Agent-*.rpm latest-linux*.yml install.sh SHA256SUMS; do
  gh attestation verify "$subject" \
    --hostname github.com \
    --repo sambitcreate/aiden-agent \
    --source-ref refs/heads/main \
    --source-digest "$approved_commit" \
    --signer-digest "$approved_commit" \
    --deny-self-hosted-runners \
    --predicate-type https://slsa.dev/provenance/v1 \
    --format json
done
```

Native subagent file replacement preserves metadata or fails closed. On an
SELinux host, Aiden preserves a non-default `security.selinux` label when the
active policy permits the user-owned helper to copy it. If the kernel denies
copying that label or Linux file capabilities, Aiden leaves the original file
unchanged and reports the mutation as unavailable. Restore a normal workspace
label or apply denied privileged metadata outside the subagent transaction
before retrying.

Installations Aiden cannot update itself, such as `pacman`/AUR installs, a
`.deb` or `.rpm` without `pkexec`, a read-only AppImage, or an extraction-mode
launch, use manual replacement: install the newer package through the package
manager that owns the installation. Settings → About links to GitHub Releases
for these installations.

If a global shortcut is unavailable, check the desktop's shortcut portal or
conflicts with another application and assign another chord under Settings →
Keyboard shortcuts. If an AppImage does not start, prefer the native distro
package or use the extraction command above. When reporting a Linux issue,
include the distribution, architecture, desktop environment, X11/Wayland
session type, package format, and the exact error shown by Aiden.

### Headless server

On a Linux box with no display, build and run the headless server (`aiden serve`) from a clone and pair your phone or Mac with it; see [the server guide](../packages/cli/README.md). It has no interactive terminal UI. To do one task from a script instead, use [`aiden run`](../packages/cli/README.md#run-one-task). `aiden service install` runs it as a systemd user service that starts at boot, reachable on the local network, over Tailscale, or both.

Server workspace chats and scheduled inference use Aiden's file tools, including workspace path checks and secret-read refusals. Full access also offers `run_command`, a bounded shell that starts in the workspace and retains the server user's OS filesystem access. These inference runs use a five-minute awake-time inactivity deadline refreshed by model and tool events (OS sleep does not count, and late timers still consume awake time), plus an independent six-hour absolute wall-clock limit. See [workspace tools and generation limits](../packages/cli/README.md#workspace-tools-and-generation-limits).

The server supports an explicit `aiden bots enable-durable` migration followed by a daemon restart. It preserves legacy chats and journals, requires the existing profile/credential authority, and exposes only the supported Remote capabilities. See [migration, recovery and capability limits](cli-durable-bots.md).
