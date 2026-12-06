import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

function source(relativePath: string): string {
  return readFileSync(new URL(relativePath, import.meta.url), "utf8");
}

function between(value: string, start: string, end: string): string {
  const startIndex = value.indexOf(start);
  const endIndex = value.indexOf(end, startIndex + start.length);
  assert.notEqual(startIndex, -1, `Missing ${start}`);
  assert.notEqual(endIndex, -1, `Missing ${end}`);
  return value.slice(startIndex, endIndex);
}

test("downloaded updates appear immediately above Profile in the sidebar footer", () => {
  const sidebar = source("./chat-sidebar.tsx");
  const footer = between(sidebar, "footer={", "\n        }");
  const updateIndex = footer.indexOf("<UpdateReadyBanner");
  const profileIndex = footer.indexOf('title="Profile"');
  const settingsIndex = footer.indexOf('title="Settings"');

  assert.notEqual(updateIndex, -1);
  assert.ok(updateIndex < profileIndex, "the temporary update status should lead the footer");
  assert.ok(profileIndex < settingsIndex, "Profile and Settings should keep their stable order");
});

test("update banner reports progress, failure recovery, and a guarded restart action", () => {
  const sidebar = source("./chat-sidebar.tsx");
  const banner = between(
    sidebar,
    "function UpdateReadyBanner",
    "\n}\n\nfunction GeneratedTitleReveal",
  );

  assert.match(banner, /Update ready/u);
  assert.match(banner, /Downloading update/u);
  assert.match(banner, /Update download failed/u);
  assert.match(banner, /Aiden Agent \{displayedVersion\}/u);
  assert.match(banner, /Restart to finish installing\./u);
  assert.match(banner, /"Later"/u);
  assert.match(banner, /Try again/u);
  assert.match(banner, /appUpdatesApi\.check\(\)/u);
  assert.match(banner, /Update and restart/u);
  assert.match(banner, /appUpdatesApi\.restart\(\)/u);
  assert.match(banner, /disabled=\{!open \|\| restarting \|\| Boolean\(blockedReason\)\}/u);
});

test("a stale initial update-state response cannot overwrite a newer notification", () => {
  const hook = source("../lib/use-app-update-snapshot.ts");

  assert.match(hook, /let notificationRevision = 0;/u);
  assert.match(hook, /notificationRevision \+= 1;\s+applySnapshot\(next\);/u);
  assert.match(hook, /const requestedAtRevision = notificationRevision;/u);
  assert.match(hook, /if \(notificationRevision === requestedAtRevision\) applySnapshot\(next\);/u);
});

test("About exposes the observable updater lifecycle and retry in the initiating surface", () => {
  const about = source("./settings/about-settings.tsx");

  assert.match(about, /label="Software update"/u);
  assert.match(about, /useAppUpdateSnapshot\(\)/u);
  assert.match(about, /appUpdatesApi\.check\(\)/u);
  assert.match(about, /appUpdatesApi\.restart\(\)/u);
  assert.match(about, /Check for updates/u);
  assert.match(about, /Downloading…/u);
  assert.match(about, /Try again/u);
  assert.match(about, /Update and restart/u);
});

test("update-ready banner uses the Aiden mark and shared compact-surface motion", () => {
  const sidebar = source("./chat-sidebar.tsx");
  const styles = source("../styles.css");
  const banner = between(
    sidebar,
    "function UpdateReadyBanner",
    "\n}\n\nfunction GeneratedTitleReveal",
  );

  assert.match(sidebar, /const AIDEN_MARK_URL = new URL\("\.\.\/\.\.\/resources\/app-icon\.png"/u);
  assert.match(banner, /<img src=\{AIDEN_MARK_URL\} alt="" className="size-8 shrink-0" \/>/u);
  assert.doesNotMatch(sidebar, /CircleArrowUp/u);
  assert.match(banner, /data-state=\{open \? "open" : "closed"\}/u);
  assert.match(
    styles,
    /@keyframes aiden-app-update-banner-in[\s\S]*translateY\(4px\) scale\(var\(--motion-popup-scale\)\)/u,
  );
  assert.match(
    styles,
    /:root\[data-reduce-motion="false"\] \.app-update-banner\[data-state="closed"\][\s\S]*var\(--motion-exit-duration\) var\(--motion-decelerate-easing\)/u,
  );
});

test("chat pane toolbar no longer exposes a duplicate new-chat control", () => {
  const pane = source("../main/chat-pane.tsx");
  assert.doesNotMatch(pane, /SquarePen/u);
  assert.doesNotMatch(pane, /aria-label="New chat"/u);
  assert.doesNotMatch(pane, /\bnewChat\b/u);
});

test("workspace outline expands groups without creating or opening chats", () => {
  const sidebar = source("./chat-sidebar.tsx");
  assert.match(sidebar, /useAllRegularChats\(workspaces\.length > 0\)/u);
  assert.match(sidebar, /expandedWorkspaceIds\.has\(workspace\.id\)/u);
  assert.doesNotMatch(
    between(sidebar, "const toggleWorkspace", "const revealWorkspace"),
    /chatsApi\.create|navigate\(/u,
  );
  assert.match(sidebar, /title="New chat"[\s\S]{0,400}newAgentInWorkspace/u);
  assert.match(sidebar, /isReady: workspaceRegistryReady/u);
  assert.match(sidebar, /if \(!workspaceRegistryReady\) return;/u);
  assert.match(sidebar, /chats\.isLoading/u);
  assert.match(sidebar, /chats\.isError/u);
  assert.match(sidebar, /Open latest chat/u);
  const latestChatAction = between(sidebar, "Open latest chat", "</DropdownMenuItem>");
  assert.doesNotMatch(latestChatAction, /enterWorkspace|chatsApi\.create/u);
});

test("workspace actions and destructive confirmations disambiguate duplicate names", () => {
  const sidebar = source("./chat-sidebar.tsx");
  const modals = source("./sidebar/sidebar-modals.tsx");
  assert.match(sidebar, /useWorkspacePathPreferences/u);
  assert.match(source("../lib/workspace-path-display.ts"), /function workspaceSecondaryLabel/u);
  assert.match(
    sidebar,
    /ariaLabel=\{`Actions for \$\{workspaceAccessibleName\(workspace, pathPreferences, workspaces\)\}`\}/u,
  );
  assert.match(
    modals,
    /Target:(?:\{" "\}|\s+)+\{deletingWorktree\.folderPath \?\? deletingWorktree\.name\}/u,
  );
  assert.match(modals, /removingWorkspace\.folderPath \?\? removingWorkspace\.name/u);
});

// Placement past the sidebar's edge is covered by sidebar/sidebar-overflow-menu.test.ts.
test("sidebar overflow menus name what they act on", () => {
  const sidebar = source("./chat-sidebar.tsx");
  assert.match(sidebar, /ariaLabel="Organize sidebar"/u);
  assert.match(sidebar, /ariaLabel="Add workspace"[\s\S]{0,240}triggerIcon=\{<FolderPlus \/>\}/u);
  assert.match(
    sidebar,
    /ariaLabel=\{`Actions for \$\{workspaceAccessibleName\(workspace, pathPreferences, workspaces\)\}`\}/u,
  );
});

test("successful chat deletion removes the exact transcript cache before list refresh", () => {
  const modals = source("./sidebar/sidebar-modals.tsx");
  const deletion = between(modals, "const commitDelete = async () => {", "\n  };");
  const remove = deletion.indexOf("await chatsApi.remove(deleting.id)");
  const purge = deletion.indexOf("await removeDeletedChatFromCache(qc, deleting.id)");
  const refresh = deletion.indexOf("await qc.invalidateQueries({ queryKey: queryKeys.chats })");

  assert.ok(remove >= 0);
  assert.ok(purge > remove);
  assert.ok(refresh > purge);
});

test("managed worktrees expose only the recovery-aware delete action", () => {
  const sidebar = source("./chat-sidebar.tsx");
  assert.match(
    sidebar,
    /workspace\.managedWorktree[\s\S]+Delete worktree…[\s\S]+!workspace\.managedWorktree[\s\S]+Remove “\{workspace\.name\}”/u,
  );
});

test("settings reuses the chat sidebar width so the chrome does not jump", () => {
  const settings = source("../main/settings-view.tsx");
  const chat = source("../main/chat-layout.tsx");
  assert.match(chat, /storageKey="aiden-agent"/u);
  assert.match(chat, /sidebarSize=\{\{ default: 272, min: 236, max: 340 \}\}/u);
  assert.match(settings, /storageKey="aiden-agent"/u);
  assert.match(settings, /sidebarSize=\{\{ default: 272, min: 236, max: 340 \}\}/u);
  assert.doesNotMatch(settings, /aiden-agent-settings/u);
});

test("sidebar collapse keeps shared chrome geometry on one synchronized motion curve", () => {
  const ui = `${source("./ui-split-view.tsx")}\n${source("./ui-scroll-area.tsx")}`;
  assert.match(
    ui,
    /bg-sidebar transition-\[width,opacity\] duration-300 ease-emphasized motion-reduce:transition-none/u,
  );
  assert.match(
    ui,
    /scroll-area-header[\s\S]{0,180}transition-\[padding\] duration-300 ease-emphasized motion-reduce:transition-none/u,
  );
  // Collapsed-header clearance of the leading cluster is measured in
  // tests/e2e/chat-top-bar.spec.ts.
});

test("sidebar breakpoint hands layout width through an animated spacer", () => {
  const ui = source("./ui-split-view.tsx");
  assert.match(ui, /const reservedSidebarWidth = !compact && !collapsed \? width : 0;/u);
  assert.match(ui, /absolute inset-y-0 left-0 z-10[\s\S]{0,120}transition-\[width,opacity\]/u);
  assert.match(
    ui,
    /aria-hidden="true"[\s\S]{0,180}transition-\[width\] duration-300 ease-emphasized motion-reduce:transition-none[\s\S]{0,120}reservedSidebarWidth/u,
  );
  assert.doesNotMatch(ui, /compact && !collapsed && "absolute inset-y-0/u);
});

test("compact split view starts collapsed before first paint", () => {
  const ui = source("./ui-split-view.tsx");
  assert.match(
    ui,
    /useState\(\s*\(\) => window\.innerWidth < 700 \|\| localStorage\.getItem\(collapseKey\) === "1"/u,
  );
});

test("allocated composer and settings widths drive their compact layouts", () => {
  const composer = source("./composer.tsx");
  const settings = source("../main/settings-view.tsx");
  const styles = source("../styles.css");
  assert.match(composer, /className="composer-responsive pointer-events-auto relative isolate"/u);
  assert.match(settings, /className="settings-responsive mx-auto w-full max-w-5xl/u);
  assert.match(styles, /\.composer-responsive\s*\{\s*container: composer \/ inline-size;/u);
  assert.match(styles, /@container composer \(max-width: 520px\)/u);
  assert.match(
    source("../main/settings/settings.css"),
    /\.settings-responsive\s*\{\s*container: settings-content \/ inline-size;/u,
  );
});

// Workspace layout is covered by Electron geometry checks in workspace-panel.spec.ts
// and focus/interaction checks in environment-focus.spec.ts.

test("terminal drawer keeps its exit surface until the shared motion completes", () => {
  const terminal = source("./terminal-drawer.tsx");
  const styles = source("../styles.css");
  assert.match(terminal, /const TERMINAL_DRAWER_EXIT_MS = 120;/u);
  assert.match(terminal, /data-state=\{open \? "open" : "closed"\}/u);
  assert.match(terminal, /reduceMotion \? 0 : TERMINAL_DRAWER_EXIT_MS/u);
  assert.match(
    styles,
    /\.terminal-drawer\[data-state="closed"\][\s\S]*opacity: 0;[\s\S]*transform: translateY\(16px\);/u,
  );
  assert.match(styles, /:root\[data-reduce-motion="true"\] \.terminal-drawer/u);
});

test("sidebar list items use a fill focus state instead of a focus ring", () => {
  const ui = source("./ui-split-view.tsx");
  const item = ui.slice(ui.indexOf("export function SidebarListItem"));
  assert.match(item, /focus-visible:bg-list-selection/u);
  assert.doesNotMatch(item, /focus-visible:ring/u);
});

test("shared controls use theme fills for text entry and focus states", () => {
  const ui = [source("./ui-core.tsx"), source("./ui-form.tsx"), source("./ui-split-view.tsx")].join(
    "\n",
  );
  const button = between(ui, "export function Button", "\n\nexport function Input");
  const input = between(ui, "export function Input", "type TextareaProps");
  const textarea = between(ui, "export function Textarea", "type TextProps");
  const selectTrigger = between(
    ui,
    "export function SelectTrigger",
    "export function SelectContent",
  );
  assert.match(button, /focus-visible:bg-list-selection/u);
  assert.match(button, /focus-visible:bg-control-active/u);
  assert.match(button, /focus-visible:bg-fill-accent-hover/u);
  assert.doesNotMatch(button, /focus-visible:ring/u);
  for (const control of [input, textarea]) {
    assert.doesNotMatch(control, /focus:border-focus-ring/u);
    assert.doesNotMatch(control, /focus:ring-/u);
  }
  assert.doesNotMatch(selectTrigger, /focus-visible:ring-/u);
  assert.match(source("../styles.css"), /outline: 2px solid var\(--focus-ring\) !important/u);
  assert.doesNotMatch(selectTrigger, /focus:border-focus-ring/u);
  assert.match(ui, /focus-within:bg-control/u);
  assert.doesNotMatch(ui, /focus-within:border-focus-ring/u);
  assert.doesNotMatch(ui, /focus:ring-focus-ring/u);
});

test("toasts use elevation without a colored border or outline", () => {
  const styles = source("../styles.css");
  assert.match(styles, /--elevation-toast: 0 4px 12px/u);
  for (const token of ["normal", "success", "error", "info", "warning"]) {
    assert.match(styles, new RegExp(`--${token}-border: transparent !important;`, "u"));
  }
  assert.match(
    styles,
    /\[data-sonner-toast\] \{\s*border: 0 !important;[\s\S]*outline: 0 !important;/u,
  );
  assert.doesNotMatch(styles, /--elevation-toast: 0 0 0/u);
});

test("chat sidebar gates Apple Foundation Models probe until a chat menu opens", () => {
  const sidebar = source("./chat-sidebar.tsx");
  assert.match(
    sidebar,
    /useFoundationModelsConnection\(\s*capabilities\.appleFoundationModels && hasOpenedChatMenu,/u,
  );
  assert.match(sidebar, /onMenuOpen=\{handleChatMenuOpen\}/u);
});
