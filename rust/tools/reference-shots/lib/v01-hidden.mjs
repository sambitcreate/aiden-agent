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

/** Settings pages `SettingsCapabilities::v0_1()` shows (`V0_1_PORTED` in aiden-settings-core). */
export const V01_SETTINGS_PAGES = ["Providers", "Approvals", "Appearance", "Keyboard shortcuts", "About"];

/** Slash commands v0.1 runs (`V0_1_ACTIVE_COMMANDS` in aiden-slash `catalog.rs`). */
export const V01_SLASH_COMMANDS = ["new", "model", "settings", "hotkeys", "name", "copy", "delete", "compact"];

/**
 * Installed with `page.addInitScript`: marks the hidden surfaces with `data-v01-hidden` on every
 * DOM change (portaled menus and dialogs included) and exposes `window.__aidenHideV01()`.
 * Runs in the page, so it only uses its own argument.
 */
export function installV01Hidden({ settingsPages, slashCommands }) {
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
    // Sidebar: Scheduled (8.2; SidebarCaps.scheduled), the Profile button (8.2, D10;
    // SidebarCaps.profile) and the Device connections popover (8.2 "Remote UI in the desktop app").
    for (const button of sidebarButtons) {
      if (text(button) === "Scheduled" && button.closest("nav[aria-label='Primary']")) mark(button);
      if (text(button) === "Profile" && !button.closest("nav")) mark(button);
      if (label(button).startsWith("Device connections")) mark(button);
    }
    // Chat top bar: v0.1 is the title menu and the workspace chip only (8.1(2); aiden-shell
    // `top_bar`): the workspace tools (terminal, browser, Quick View, Changes, Files,
    // Environment, design mode) are 8.2.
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
    // The chat title menu offers Rename… and Copy title only ("Duplicate chat" is 8.2).
    for (const item of all("[role=menuitem]")) if (text(item) === "Duplicate chat") mark(item);
    // Composer slash palette: v0.1 offers only the commands it runs end to end
    // (aiden-slash `V0_1_ACTIVE_COMMANDS`, filtered in aiden-feature-composer `views/shell.rs`);
    // the rest of the catalog (side question, clone, fork, goals, worktrees, ...) is 8.2 / later.
    for (const option of all("[role=listbox][aria-label='Slash commands'] [role=option][id^='slash-option-command-']")) {
      if (!V01_SLASH_COMMANDS.has(option.id.slice("slash-option-command-".length))) mark(option);
    }
    // Composer: the context bar's git branch chip (`GitBranchPicker`'s `.composer-branch-trigger`)
    // and the local-model reasoning visibility switch are M2 (transcript.md 5.2 "context bar chips
    // (git branch, PR, started chats)", "reasoning visibility control"); aiden-feature-composer
    // `views/shell.rs` draws only the workspace chip and the v0.1 thinking control.
    for (const control of all("button.composer-branch-trigger, [role=switch][aria-label$=' local model reasoning']")) {
      mark(control);
    }
    // Transcript fork actions and composer voice input (8.2: chat fork, dictation/voice).
    for (const button of all("button[aria-label='Edit in fork'], button[aria-label='Fork from here'], button[aria-label='Start voice input']")) {
      mark(button);
    }

    // Settings nav: only the v0.1 pages, and a group with none of them left goes too.
    for (const nav of all("nav[aria-label='Settings']")) {
      for (const button of all("button", nav)) {
        const title = text(button.lastElementChild ?? button);
        if (!allowedPages.has(title)) mark(button);
      }
      for (const group of [...nav.children]) {
        const buttons = all("button", group);
        if (buttons.length > 0 && buttons.every((b) => b.hasAttribute("data-v01-hidden"))) mark(group);
      }
    }
    // Approvals: the v0.1 page is the What changed note and "When Aiden asks" (aiden-settings
    // `approvals.rs`); Controls in chat, Advanced and the workspace rules are v0.2, and a page
    // left with one tab shows no tab strip (`availableSettingsPages` merge).
    for (const tablist of all("[role=tablist]")) {
      if (all("[role=tab]", tablist).some((tab) => text(tab) === "Controls in chat")) mark(tablist);
    }
    if (isPage("Approvals")) {
      for (const title of ["Also decides what runs", "Advanced", "Always allow", "Always ask", "Blocked"]) {
        for (const group of groupTitled(title)) if (group) mark(group);
      }
    }
    // About: Application and Usage data only; Reset, Diagnostics and What's sent are v0.2
    // (aiden-settings `about.rs`).
    if (isPage("About")) {
      for (const title of ["Diagnostics", "Reset"]) for (const group of groupTitled(title)) if (group) mark(group);
      for (const row of fieldLabelled("What’s sent")) mark(row);
    }
    // Onboarding: the usage-data row's "What’s sent" link opens the usage-data sheet, which is
    // v0.2 like About's (settings.md 5.6; aiden-feature-onboarding `usage_row` draws no link).
    for (const button of all("[data-onboarding-active] button")) if (text(button) === "What’s sent") mark(button);
    // Keyboard shortcuts is read-only in v0.1 (settings.md 5.5; aiden-settings `shortcuts.rs`):
    // the Enable/Disable switches go, and each "Change shortcut for …" recorder stays on screen
    // as its chord chip but leaves the accessibility tree (aria-hidden keeps React's own DOM).
    if (isPage("Keyboard shortcuts")) {
      for (const toggle of all("[role=switch][aria-label^='Disable '], [role=switch][aria-label^='Enable ']")) mark(toggle);
      for (const recorder of all("button[aria-label^='Change shortcut for ']")) {
        if (recorder.getAttribute("aria-hidden") !== "true") recorder.setAttribute("aria-hidden", "true");
      }
    }
    // Appearance: Links, Inline visuals, Quick Chat, the Window group (D23) and the Inbox view
    // are not in v0.1 (aiden-settings `appearance.rs`).
    // (The appearance-page story mounts the page alone, without the Settings nav.)
    const appearanceAlone =
      !document.querySelector("nav[aria-label='Settings']") && document.querySelector("[role=radiogroup][aria-label='Theme mode']");
    if (isPage("Appearance") || appearanceAlone) {
      for (const title of ["Quick Chat", "Window", "Links"]) for (const group of groupTitled(title)) if (group) mark(group);
      for (const name of ["Inline visuals", "Open chat links in"]) for (const row of fieldLabelled(name)) mark(row);
      for (const radio of all("[role=radio][aria-label='Inbox (Beta)']")) mark(radio);
      // A group whose every row went is gone as well.
      for (const group of all("section.settings-group")) {
        const rows = all(".settings-field", group);
        if (rows.length > 0 && rows.every((row) => row.hasAttribute("data-v01-hidden"))) mark(group);
      }
    }
    // Providers: Connect Tailscale server (8.2 Tailscale), Chat title provider/generation and the
    // Apple Foundation Models row (D10, D27) are not in v0.1 (aiden-feature-providers `page.rs`).
    if (document.querySelector(".providers-settings")) {
      for (const button of all(".providers-settings button")) if (text(button) === "Connect Tailscale server") mark(button);
      for (const name of ["Chat title provider", "Chat title generation"]) for (const row of fieldLabelled(name)) mark(row);
      for (const refresh of all("button[aria-label='Refresh Apple Foundation Models status']")) mark(refresh.parentElement);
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
