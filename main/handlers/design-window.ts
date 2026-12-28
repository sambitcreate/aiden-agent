import { BrowserWindow, createTrustedIpc, screen, systemPreferences } from "../platform.js";
import { noArgs } from "../trusted-ipc-core.js";
import { designModeEnabled } from "../services/studio/feature-flags.js";
import {
  canWidenForDesign,
  widenWindowForDesign,
  type Rectangle,
} from "../windows/design-window-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { DESIGN_WINDOW_IPC_GROUP } from "./core-lazy-groups.js";

const workAreaFor = (bounds: Rectangle) => screen.getDisplayMatching(bounds).workArea;

/** macOS's Reduce Motion setting; other platforms always animate. */
function prefersReducedMotion(): boolean {
  if (process.platform !== "darwin") return false;
  try {
    return systemPreferences.getAnimationSettings().prefersReducedMotion === true;
  } catch {
    return false;
  }
}

/** Design mode asks to widen the window it is shown in when it is too narrow. */
export function registerDesignWindowHandlers(): void {
  bindTrustedIpcGroup(DESIGN_WINDOW_IPC_GROUP, createTrustedIpc(), {
    "app:widenForDesign": {
      decode: noArgs,
      handle: (event) => {
        if (!designModeEnabled()) throw new Error("Design mode is not available.");
        return widenWindowForDesign(BrowserWindow.fromWebContents(event.sender), workAreaFor, {
          reduceMotion: prefersReducedMotion(),
        });
      },
    },
    "app:designWindowCanWiden": {
      decode: noArgs,
      handle: (event) => {
        if (!designModeEnabled()) return { canWiden: false };
        return {
          canWiden: canWidenForDesign(BrowserWindow.fromWebContents(event.sender), workAreaFor),
        };
      },
    },
  });
}
