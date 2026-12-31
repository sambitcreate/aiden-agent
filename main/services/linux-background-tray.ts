/**
 * Minimal Linux StatusNotifierItem tray shown only when Aiden Remote keeps the
 * app alive after all desktop windows are closed, so users without a macOS Dock
 * can still reopen Aiden or quit cleanly.
 */

export interface BackgroundTrayMenuItem {
  label?: string;
  type?: "separator";
  click?: () => void;
}

export interface BackgroundTrayHandle {
  setToolTip(toolTip: string): void;
  setContextMenu(menu: unknown): void;
  on(event: "click", listener: () => void): void;
  isDestroyed(): boolean;
  destroy(): void;
}

export interface LinuxBackgroundTrayDependencies<MenuType = unknown> {
  platform?: NodeJS.Platform;
  createTray: () => BackgroundTrayHandle;
  buildMenu: (template: BackgroundTrayMenuItem[]) => MenuType;
  onOpen: () => void;
  onQuit: () => void;
  onError?: (error: unknown) => void;
}

export interface LinuxBackgroundTrayController {
  show(): boolean;
  hide(): void;
  dispose(): void;
  readonly active: boolean;
}

export const LINUX_BACKGROUND_TRAY_TOOLTIP = "Aiden Agent — Remote Access running";

/**
 * Returns true when Linux should surface the minimal background keep-alive
 * tray: Aiden Remote is keeping the app alive, shutdown has not started, and
 * no non-auxiliary desktop windows remain open (hidden auxiliary windows like
 * the dictation pill or Quick Chat may still be alive).
 */
export function shouldShowLinuxBackgroundTray(input: {
  platform: NodeJS.Platform;
  backgroundServiceRunning: boolean;
  shuttingDown: boolean;
  remainingWindows: readonly { auxiliary: boolean }[];
}): boolean {
  return (
    input.platform === "linux" &&
    input.backgroundServiceRunning &&
    !input.shuttingDown &&
    input.remainingWindows.every((window) => window.auxiliary)
  );
}

export function createLinuxBackgroundTrayController<MenuType = unknown>(
  deps: LinuxBackgroundTrayDependencies<MenuType>,
): LinuxBackgroundTrayController {
  const platform = deps.platform ?? process.platform;
  let tray: BackgroundTrayHandle | null = null;

  const destroyCurrent = (): void => {
    const current = tray;
    tray = null;
    if (!current || current.isDestroyed()) return;
    try {
      current.destroy();
    } catch (error) {
      deps.onError?.(error);
    }
  };

  return {
    get active(): boolean {
      return Boolean(tray && !tray.isDestroyed());
    },

    show(): boolean {
      if (platform !== "linux") return false;
      if (tray && !tray.isDestroyed()) return true;
      try {
        const instance = deps.createTray();
        instance.setToolTip(LINUX_BACKGROUND_TRAY_TOOLTIP);
        instance.setContextMenu(
          deps.buildMenu([
            { label: "Open Aiden", click: () => deps.onOpen() },
            { type: "separator" },
            { label: "Quit Aiden", click: () => deps.onQuit() },
          ]),
        );
        instance.on("click", () => deps.onOpen());
        tray = instance;
        return true;
      } catch (error) {
        deps.onError?.(error);
        return false;
      }
    },

    hide(): void {
      destroyCurrent();
    },

    dispose(): void {
      destroyCurrent();
    },
  };
}
