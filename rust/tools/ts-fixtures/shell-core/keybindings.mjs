// Keymap goldens for aiden-keymap: every command id with its catalog data, the effective default
// chord, and how macOS and Linux spell it (Electron accelerator, label, aria), plus the native
// application menu for both platforms. Read by rust/crates/aiden-keymap/tests/golden/main.rs.
// Read-only over the repo; writes one fixture. No network.

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { tsRootFor } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

// Both modules import nothing outside renderer/shared and main/services.
const root = tsRootFor(["tsx"]);
const ts = (path) => import(pathToFileURL(join(root, path)).href);

const keybindings = await ts("renderer/shared/keybindings.ts");
const menuCore = await ts("main/services/application-menu-core.ts");
const {
  COMMAND_IDS,
  COMMANDS,
  effectiveBindings,
  electronAcceleratorForPlatform,
  prettyAcceleratorForPlatform,
  ariaKeyShortcutForPlatform,
} = keybindings;

const effective = effectiveBindings(undefined);
const commands = COMMANDS.map((definition) => {
  const binding = effective[definition.id];
  return {
    id: definition.id,
    title: definition.title,
    category: definition.category,
    scope: definition.scope,
    global: definition.global,
    defaultBinding: definition.defaultBinding,
    defaultEnabled: definition.defaultEnabled ?? null,
    nativeMenu: definition.nativeMenu ?? null,
    requiresCapability: definition.requiresCapability ?? null,
    showInPalette: definition.showInPalette,
    showInSettings: definition.showInSettings,
    effective: binding,
    darwin: {
      electron: binding ? electronAcceleratorForPlatform(binding, "darwin") : null,
      pretty: prettyAcceleratorForPlatform(binding, "darwin"),
      aria: ariaKeyShortcutForPlatform(binding, "darwin") ?? null,
    },
    linux: {
      electron: binding ? electronAcceleratorForPlatform(binding, "linux") : null,
      pretty: prettyAcceleratorForPlatform(binding, "linux"),
      aria: ariaKeyShortcutForPlatform(binding, "linux") ?? null,
    },
  };
});

function menu(platform) {
  let delivered = null;
  const actions = {
    checkForUpdates() {
      delivered = "action:checkForUpdates";
    },
    deliverCommand(commandId) {
      delivered = commandId;
    },
    reload(ignoreCache) {
      delivered = `action:reload:${ignoreCache}`;
    },
  };
  const template = menuCore.applicationMenuTemplate({ platform, appName: "Aiden Agent", bindings: effective, actions });
  const simplify = (items) =>
    items.map((item) => {
      delivered = null;
      if (typeof item.click === "function") item.click({}, undefined, { triggeredByAccelerator: false });
      return {
        label: item.label ?? null,
        role: item.role ?? null,
        separator: item.type === "separator",
        accelerator: item.accelerator ?? null,
        registerAccelerator: item.registerAccelerator ?? null,
        enabled: item.enabled ?? null,
        click: delivered,
        submenu: Array.isArray(item.submenu) ? simplify(item.submenu) : null,
      };
    });
  return simplify(template);
}

const written = writeFixture("shell-core", "keybindings.json", fileURLToPath(import.meta.url), {
  commandIds: [...COMMAND_IDS],
  commands,
  menus: { darwin: menu("darwin"), linux: menu("linux") },
});
console.log(written);
