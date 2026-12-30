/* global document, window, requestAnimationFrame, MutationObserver, HTMLElement */
// The v0.1 surface of the React app, for the per-package references.
//
// The Rust app hides what v0.1 does not ship (plan 8.2 "Not in v0.1 (hidden, never stubbed)",
// D10, D23): through `SidebarCaps`, `SettingsCapabilities::v0_1()` (`V0_1_PORTED`) and pages
// that build only their v0.1 part. Electron has no switch for most of these, so the React
// references would keep surfaces the Rust goldens can never match. Every non-design capture
// therefore removes exactly the surfaces below from layout and from the accessibility tree
// (`display: none`, the same as the Rust side never building them) before the shot, the rects
// and tree.json. Nothing else is touched. Each rule names where the Rust side drops it; keep
// this list in step with those, and never use it to hide a v0.1 surface the port lacks.
//
// The design shard never runs this (its references stay byte-identical).

/** Settings pages v0.1 shows (`SettingsCapabilities::v0_1()`). */
export const V01_SETTINGS_PAGES = [
  "Providers",
  "Approvals",
  "Appearance",
  "Keyboard shortcuts",
  "About",
];

/** Settings pages v0.2 shows (`hosts/settings.rs` `settings_capabilities`: v0.1 + Agent Slider + Context & Limits + Skills + Connectors + Web Search + Memory + Connections). */
export const V02_SETTINGS_PAGES = [
  "Providers",
  "Agent Slider",
  "Context & Limits",
  "Skills",
  "Connectors",
  "Web Search",
  "Memory",
  "Approvals",
  "Connections",
  "Appearance",
  "Keyboard shortcuts",
  "About",
];

/**
 * Settings pages v0.3 shows (`hosts/settings.rs` `settings_capabilities`: v0.2 + Hooks, Scheduled
 * tasks, Voice, Storage, and Connections' "Apps using Aiden" tab). React's "Voice & Speech" keeps
 * only its Voice tab in v0.3 (Text to Speech and Aiden Live are v0.5, plan §10), so the page takes
 * that tab's title, as `availableSettingsPages` does for a merged page left with one tab.
 */
export const V03_SETTINGS_PAGES = [
  "Providers",
  "Agent Slider",
  "Context & Limits",
  "Skills",
  "Connectors",
  "Hooks",
  "Web Search",
  "Memory",
  "Approvals",
  "Scheduled tasks",
  "Voice & Speech",
  "Connections",
  "Appearance",
  "Keyboard shortcuts",
  "Storage",
  "About",
];

/** Settings tabs that ship after v0.3 (plan §10: peers v0.4; Telegram, TTS, Aiden Live v0.5). */
export const V03_LATER_SETTINGS_TABS = ["Control other devices", "Telegram", "Text to Speech", "Aiden Live"];

/**
 * Settings pages v0.4 shows (`hosts/settings.rs` `settings_capabilities_for`: v0.3 + Subagents
 * (models, agents, watchdog), Computers & VMs (Computer Use; macOS only) and Connections' "Control
 * other devices" tab). Bot computers is v0.5, so "Computers & VMs" keeps one tab and takes its
 * title, "Computer Use", as `availableSettingsPages` does.
 */
export const V04_SETTINGS_PAGES = [
  "Providers",
  "Agent Slider",
  "Context & Limits",
  "Subagents",
  "Skills",
  "Connectors",
  "Hooks",
  "Web Search",
  "Memory",
  "Approvals",
  "Scheduled tasks",
  "Computers & VMs",
  "Voice & Speech",
  "Connections",
  "Appearance",
  "Keyboard shortcuts",
  "Storage",
  "About",
];

/** Settings tabs that ship after v0.4 (plan §10 v0.5: Telegram, TTS, Aiden Live, Bot computers). */
export const V04_LATER_SETTINGS_TABS = ["Telegram", "Text to Speech", "Aiden Live", "Bot computers"];

/**
 * Settings pages v1.0 shows (`kernel_features` `PORTED_SETTINGS_SECTIONS` through
 * `available_settings_pages`): every page of main's `SETTINGS_PAGES`
 * (renderer/shared/settings-section.ts:582). A page that can be left with one tab is here with
 * that tab's title too ("Devices & Bots"/"Computer Use"), because React renames it itself from the
 * stub's capabilities (`availableSettingsPages`); v1.0 hides no tab, so it renames nothing.
 */
export const V10_SETTINGS_PAGES = [
  "Models & Providers",
  "Subagents",
  "Memory",
  "Skills & Connectors",
  "Web & Media",
  "Voice & Speech",
  "Approvals & Automation",
  "Devices & Bots",
  "Computer Use",
  "Connections",
  "Preferences",
  "Notifications",
  "Experiments",
  "Storage & About",
];

/** Slash commands v0.1/v0.2 run (`V0_1_ACTIVE_COMMANDS` in aiden-slash `catalog.rs`). */
export const V01_SLASH_COMMANDS = ["new", "model", "settings", "hotkeys", "name", "copy", "delete", "compact"];
export const V02_SLASH_COMMANDS = V01_SLASH_COMMANDS;
/** v0.3 still runs the v0.1 set (`V0_1_ACTIVE_COMMANDS` is unchanged in aiden-slash `catalog.rs`). */
export const V03_SLASH_COMMANDS = V01_SLASH_COMMANDS;
/** v0.4 still runs the v0.1 set (`V0_1_ACTIVE_COMMANDS` is unchanged in aiden-slash `catalog.rs`). */
export const V04_SLASH_COMMANDS = V01_SLASH_COMMANDS;

/**
 * v1.0 runs the whole catalog (aiden-feature-composer `active_commands_for` with
 * `supports_argument_slash_commands`, which the desktop host answers true). `/design` needs
 * design mode, which the stub's capabilities leave off.
 */
export const V10_SLASH_COMMANDS = [
  ...V01_SLASH_COMMANDS,
  "visualize",
  "btw",
  "compact-LLM",
  "compact-VCC",
  "clone",
  "export",
  "fork",
  "worktree",
  "goal",
  "until",
  "follow",
  "session",
  "resume",
  "login",
  "logout",
  "providers",
  "assistant",
  "terminal",
  "environment",
  "quick-view",
  "review",
  "sidebar",
  "editor",
  "access",
  "connectors",
  "skills",
  "theme",
];

/** The milestone the references are captured for when `--milestone` is not given. */
export const DEFAULT_MILESTONE = "v1.0";

/** Returns the options object passed to `installV01Hidden` for a milestone (`v0.1` to `v0.4`, `v1.0`). */
export function hiddenOptionsForMilestone(milestone = DEFAULT_MILESTONE) {
  if (milestone === "v0.1") {
    return { milestone, settingsPages: V01_SETTINGS_PAGES, slashCommands: V01_SLASH_COMMANDS };
  }
  if (milestone === "v0.2") {
    return { milestone, settingsPages: V02_SETTINGS_PAGES, slashCommands: V02_SLASH_COMMANDS };
  }
  if (milestone === "v0.3") {
    return {
      milestone,
      settingsPages: V03_SETTINGS_PAGES,
      slashCommands: V03_SLASH_COMMANDS,
      laterSettingsTabs: V03_LATER_SETTINGS_TABS,
    };
  }
  if (milestone === "v0.4") {
    return {
      milestone,
      settingsPages: V04_SETTINGS_PAGES,
      slashCommands: V04_SLASH_COMMANDS,
      laterSettingsTabs: V04_LATER_SETTINGS_TABS,
    };
  }
  if (milestone === "v1.0") {
    return { milestone, settingsPages: V10_SETTINGS_PAGES, slashCommands: V10_SLASH_COMMANDS };
  }
  throw new Error(`unknown --milestone ${JSON.stringify(milestone)} (expected "v0.1", "v0.2", "v0.3", "v0.4" or "v1.0")`);
}

/**
 * Installed with `page.addInitScript`: marks the hidden surfaces with `data-v01-hidden` on every
 * DOM change (portaled menus and dialogs included) and exposes `window.__aidenHideV01()`.
 * Runs in the page, so it only uses its own argument.
 */
export function installV01Hidden({ milestone, shard, settingsPages, slashCommands, laterSettingsTabs = [] }) {
  const isV01 = milestone === "v0.1";
  // v0.1 and v0.2 do not ship the v0.3 surfaces (Scheduled, voice input, Inline visuals, ...).
  const beforeV03 = milestone === "v0.1" || milestone === "v0.2";
  // v0.1-v0.3 do not ship the v0.4 surfaces (Browser, child chats, the link opener, ...).
  const beforeV04 = beforeV03 || milestone === "v0.3";
  // v0.1-v0.4 do not ship the v0.5-v0.7 surfaces (Profile, Read aloud, Bot messaging, Reset, ...).
  const beforeV10 = beforeV04 || milestone === "v0.4";
  const allowedPages = new Set(settingsPages);
  const V01_SLASH_COMMANDS = new Set(slashCommands);
  const text = (el) => (el.textContent ?? "").replace(/\s+/gu, " ").trim();
  const label = (el) => el.getAttribute("aria-label") ?? "";
  const mark = (el) => {
    if (el instanceof HTMLElement && !el.hasAttribute("data-v01-hidden")) el.setAttribute("data-v01-hidden", "");
  };
  const all = (selector, root = document) => [...root.querySelectorAll(selector)];
  /** A Settings `FieldSet` (or a page section) by its heading. */
  const groupTitled = (title) =>
    all("h2, h3")
      .filter((h) => h.closest("main, [data-reference-story], #root") && text(h) === title)
      .map((h) => h.closest("section.settings-group") ?? h.closest("section") ?? h.parentElement);
  /** A Settings `Field` row by its label. */
  const fieldLabelled = (name) =>
    all(".settings-field[role=group]").filter((row) => {
      const id = row.getAttribute("aria-labelledby");
      const labelEl = id ? document.getElementById(id) : null;
      return labelEl && text(labelEl) === name;
    });

  function apply() {
    if (!document.head || !document.body) return;
    if (!document.getElementById("v01-hidden-style")) {
      const style = document.createElement("style");
      style.id = "v01-hidden-style";
      style.textContent = "[data-v01-hidden] { display: none !important; }";
      document.head.append(style);
    }
    const sidebarButtons = all("[data-sidebar] button");
    // Sidebar: Scheduled before v0.3 (plan §10 v0.3 "scheduled tasks"; SidebarCaps.scheduled),
    // the Profile button before v1.0 (8.2, D10; SidebarCaps.profile) and the Device connections
    // popover before v1.0 (8.2 "Remote UI in the desktop app"). The shell-view stories hide the
    // popover at every milestone: it is drawn by aiden-feature-peers into a slot of the sidebar
    // footer (`ShellHost::remote_connection_accessory`), which the aiden-shell golden host leaves
    // empty; the desktop stories show it.
    const devicePopover = !beforeV10 && shard !== "shell-view";
    for (const button of sidebarButtons) {
      if (beforeV03 && text(button) === "Scheduled" && button.closest("nav[aria-label='Primary']")) mark(button);
      if (beforeV10 && text(button) === "Profile" && !button.closest("nav")) mark(button);
      if (!devicePopover && label(button).startsWith("Device connections")) mark(button);
    }
    // Chat top bar: v0.1 is the title menu and the workspace chip only (8.1(2); aiden-shell
    // `top_bar`). In v0.2, the workspace tools (Quick View, terminal, Files, More workspace
    // tools, Environment) are rendered; Browser ships in v0.4 (plan §10: CEF sidecar on explicit use).
    if (isV01) {
      for (const header of all("header[data-toolbar]")) {
        const actions = header.lastElementChild;
        if (
          actions &&
          actions.querySelector(
            "button[aria-label='More workspace tools'], button[aria-label$=' terminal'], button[aria-label$=' Browser'], button[aria-label$=' Quick View']",
          )
        ) {
          mark(actions);
        }
      }
      // The v0.1 chat title menu offers Rename… and Copy title only ("Duplicate chat" ships in v0.2).
      for (const item of all("[role=menuitem]")) if (text(item) === "Duplicate chat") mark(item);
    } else if (beforeV04) {
      // Browser is v0.4 (plan §10): remove its top-bar toggle and overflow menu row in v0.2-v0.3.
      for (const button of all("header[data-toolbar] button[aria-label$=' Browser']")) mark(button);
      for (const item of all("[role=menuitem]")) if (text(item) === "Browser") mark(item);
    }
    // Composer slash palette: v0.1/v0.2 offer only the commands run end to end
    // (aiden-slash `V0_1_ACTIVE_COMMANDS`, filtered in aiden-feature-composer `views/shell.rs`);
    // the rest of the catalog (side question, clone, fork, goals, worktrees, ...) is later.
    for (const option of all("[role=listbox][aria-label='Slash commands'] [role=option][id^='slash-option-command-']")) {
      if (!V01_SLASH_COMMANDS.has(option.id.slice("slash-option-command-".length))) mark(option);
    }
    // Composer: the context bar's git branch chip (`GitBranchPicker`'s `.composer-branch-trigger`)
    // is v0.2 (desktop `hosts/composer.rs` `context_bar_summary`, `workspace_folder.rs`
    // `composer_branch_control`), so it is hidden in v0.1 only. The local-model reasoning
    // visibility switch ships in v0.2 (`aiden-feature-models` `thinking.rs`), so it stays.
    if (isV01) for (const control of all("button.composer-branch-trigger")) mark(control);
    // Read aloud (TTS) is v0.5 (plan §10 "Bots and media"): the reply's speaker control and its
    // pause/stop companions (`read-aloud-button.tsx`, one inline wrapper) go before v1.0.
    const READ_ALOUD_LABELS = [
      "Set up read aloud",
      "Read response aloud",
      "Retry reading aloud",
      "Resume reading aloud",
      "Pause reading aloud",
      "Stop reading aloud",
      "Cancel speech generation",
    ];
    for (const button of beforeV10 ? all("button[aria-label]") : []) {
      if (READ_ALOUD_LABELS.includes(button.getAttribute("aria-label"))) {
        const wrapper = button.parentElement;
        mark(wrapper?.tagName === "SPAN" ? wrapper : button);
      }
    }
    // Composer voice input ships in v0.3 (plan §10 "voice and dictation"; aiden-feature-composer
    // `voice_button`). Transcript fork actions shipped in v0.2.
    if (beforeV03) {
      for (const button of all("button[aria-label='Start voice input']")) {
        mark(button);
      }
    }
    if (isV01) {
      for (const button of all("button[aria-label='Edit in fork'], button[aria-label='Fork from here']")) {
        mark(button);
      }
    }

    // Settings nav: only the milestone's pages, and a group with none of them left goes too.
    // A merged page left with one tab takes that tab's title (`availableSettingsPages`):
    // v0.2 ships only the RemoteAccess tab of Connections (PeerHosts, OtherApps, Telegram are
    // v0.3-v0.5); v0.3 ships only the Voice tab of Voice & Speech (TTS, Aiden Live are v0.5).
    // v0.4 ships Computer Use only of Computers & VMs (Bot computers is v0.5).
    const renames =
      milestone === "v0.2"
        ? { Connections: "Control this device" }
        : milestone === "v0.3"
          ? { "Voice & Speech": "Voice" }
          : milestone === "v0.4"
            ? { "Voice & Speech": "Voice", "Computers & VMs": "Computer Use" }
            : {};
    const renamed = new Set(Object.values(renames));
    for (const nav of all("nav[aria-label='Settings']")) {
      for (const button of all("button:not([role=option])", nav)) {
        const labelEl = button.lastElementChild ?? button;
        const title = text(labelEl);
        if (!allowedPages.has(title) && !renamed.has(title)) {
          mark(button);
        } else if (renames[title]) {
          labelEl.textContent = renames[title];
        }
      }
      for (const group of [...nav.children]) {
        const buttons = all("button", group);
        if (buttons.length > 0 && buttons.every((b) => b.hasAttribute("data-v01-hidden"))) mark(group);
      }
    }
    // Approvals: the v0.1 page is the What changed note and "When Aiden asks" (aiden-settings
    // `approvals.rs`); Controls in chat, Advanced and the workspace rules are v0.2, and a page
    // left with one tab shows no tab strip (`availableSettingsPages` merge).
    // The desktop ships Controls in chat (`SettingsSection::AppControls`) from v0.2 on; v0.3
    // captures keep the tab strip (v0.1/v0.2 references predate that and keep hiding it).
    if (beforeV03) {
      for (const tablist of all("[role=tablist]")) {
        if (all("[role=tab]", tablist).some((tab) => text(tab) === "Controls in chat")) mark(tablist);
      }
    }
    // v0.3: Settings page tabs of later milestones go; a strip left with one tab goes too.
    if (laterSettingsTabs.length > 0) {
      for (const tablist of all("[role=tablist]")) {
        const tabs = all("[role=tab]", tablist);
        for (const tab of tabs) if (laterSettingsTabs.includes(text(tab))) mark(tab);
        if (tabs.some((tab) => tab.hasAttribute("data-v01-hidden")) && tabs.filter((tab) => !tab.hasAttribute("data-v01-hidden")).length <= 1) {
          mark(tablist);
        }
      }
    }
    if (isPage("Approvals")) {
      // v0.2 adds the approval rules page (plan §10 v0.2 row; aiden-settings `approval_rules.rs`:
      // Always allow, Always ask, Blocked, Also decides what runs) and Advanced with its Approval
      // model row only (`approvals.rs` `advanced_group`); Bot messaging and legacy routines are
      // v0.5, child chats v0.4 (plan §10).
      if (isV01) {
        for (const title of ["Also decides what runs", "Always allow", "Always ask", "Blocked", "Advanced"]) {
          for (const group of groupTitled(title)) if (group) mark(group);
        }
      }
      if (!isV01) {
        const later = [
          ...(beforeV10 ? ["Bot messaging", "Routines go ahead without asking"] : []),
          ...(beforeV04 ? ["Chats can start other chats"] : []),
        ];
        for (const name of later) {
          for (const row of fieldLabelled(name)) mark(row);
        }
      }
    }
    // About: Application and Usage data only before v1.0, which draws Reset and Diagnostics;
    // What's sent ships in v0.2 (aiden-settings `about.rs`).
    if (isPage("About")) {
      for (const title of beforeV10 ? ["Diagnostics", "Reset"] : []) for (const group of groupTitled(title)) if (group) mark(group);
      if (isV01) for (const row of fieldLabelled("What’s sent")) mark(row);
    }
    // Onboarding: the usage-data row's "What’s sent" link opens the usage-data sheet, which is
    // v0.2 like About's (settings.md 5.6; aiden-feature-onboarding `usage_row`).
    if (isV01) for (const button of all("[data-onboarding-active] button")) if (text(button) === "What’s sent") mark(button);
    // Keyboard shortcuts is read-only in v0.1 (settings.md 5.5; aiden-settings `shortcuts.rs`):
    // the Enable/Disable switches go, and each "Change shortcut for …" recorder stays on screen
    // as its chord chip but leaves the accessibility tree (aria-hidden keeps React's own DOM).
    // v0.2 ships the editor (aiden-settings `shortcuts.rs`), so nothing is hidden there.
    if (isV01 && isPage("Keyboard shortcuts")) {
      for (const toggle of all("[role=switch][aria-label^='Disable '], [role=switch][aria-label^='Enable ']")) mark(toggle);
      for (const recorder of all("button[aria-label^='Change shortcut for ']")) {
        if (recorder.getAttribute("aria-hidden") !== "true") recorder.setAttribute("aria-hidden", "true");
      }
    }
    // Appearance: Links, Inline visuals, Quick Chat, the Window group (D23) and the Inbox view
    // are not in v0.1 (aiden-settings `appearance.rs`). Quick Chat and the Inbox (Beta) sidebar
    // view radio ship in v0.2.
    // (The appearance-page story mounts the page alone, without the Settings nav.)
    const appearanceAlone =
      !document.querySelector("nav[aria-label='Settings']") && document.querySelector("[role=radiogroup][aria-label='Theme mode']");
    if (isPage("Appearance") || appearanceAlone) {
      for (const title of [...(isV01 ? ["Quick Chat"] : []), ...(beforeV10 ? ["Window", "Links"] : [])]) {
        for (const group of groupTitled(title)) if (group) mark(group);
      }
      // Inline visuals ships in v0.3 (plan §10 "generative UI"; aiden-settings `appearance.rs`
      // `INLINE_VISUALS`); the Links group is not drawn yet.
      // "Open chat links in" (the in-app browser's link opener) ships with the browser in v0.4.
      for (const name of [...(beforeV03 ? ["Inline visuals"] : []), ...(beforeV04 ? ["Open chat links in"] : [])]) for (const row of fieldLabelled(name)) mark(row);
      if (isV01) for (const radio of all("[role=radio][aria-label='Inbox (Beta)']")) mark(radio);
      // A group whose every row went is gone as well.
      for (const group of all("section.settings-group")) {
        const rows = all(".settings-field", group);
        if (rows.length > 0 && rows.every((row) => row.hasAttribute("data-v01-hidden"))) mark(group);
      }
    }
    // Providers: Connect Tailscale server (8.2 Tailscale) is not ported in any milestone
    // (aiden-feature-providers `lib.rs`); Chat title provider/generation and the Apple Foundation
    // Models row (D10, D27; `page.rs`) go before v1.0.
    if (document.querySelector(".providers-settings")) {
      for (const button of all(".providers-settings button")) if (text(button) === "Connect Tailscale server") mark(button);
      for (const name of beforeV10 ? ["Chat title provider", "Chat title generation"] : []) for (const row of fieldLabelled(name)) mark(row);
      for (const refresh of beforeV10 ? all("button[aria-label='Refresh Apple Foundation Models status']") : []) mark(refresh.parentElement);
    }
  }

  function isPage(title) {
    const current = document.querySelector("nav[aria-label='Settings'] button[aria-current='page']");
    return current ? text(current.lastElementChild ?? current) === title : false;
  }

  let queued = false;
  const schedule = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      apply();
    });
  };
  window.__aidenHideV01 = apply;
  new MutationObserver(schedule).observe(document, { childList: true, subtree: true, characterData: true });
}
