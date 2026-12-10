import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import path from "node:path";
import { normalizeAccelerator } from "../../renderer/shared/keybindings.js";
import { linuxDesktopBusEnvironment } from "./linux-desktop-bus-environment.js";

export function resolveDictationPortalHelper(): string {
  return process.resourcesPath && !process.defaultApp
    ? path.resolve(process.resourcesPath, "..", "Helpers", "aiden-global-shortcuts-portal")
    : path.resolve(process.cwd(), "build/native/aiden-global-shortcuts-portal");
}

export interface DictationPortalCallbacks {
  activated(): void;
  deactivated(): void;
  lost(): void;
}

const DESKTOP_ENTRY = "com.sambitcreate.aiden-agent.desktop";
const DEFAULT_XDG_DATA_DIRS = ["/usr/local/share", "/usr/share"] as const;

export function linuxDictationDesktopEntryCandidates(
  env: NodeJS.ProcessEnv = process.env,
): string[] {
  const dataDirs: string[] = [];
  const xdgDataHome = env.XDG_DATA_HOME?.trim();
  if (xdgDataHome && path.isAbsolute(xdgDataHome)) {
    dataDirs.push(xdgDataHome);
  } else if (env.HOME && path.isAbsolute(env.HOME)) {
    dataDirs.push(path.join(env.HOME, ".local", "share"));
  }
  const configuredDirs = (env.XDG_DATA_DIRS ?? "")
    .split(":")
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0 && path.isAbsolute(entry));
  dataDirs.push(...(configuredDirs.length > 0 ? configuredDirs : DEFAULT_XDG_DATA_DIRS));
  return [...new Set(dataDirs.map((dir) => path.join(dir, "applications", DESKTOP_ENTRY)))];
}

export function linuxDictationDesktopEntryAvailable(
  home = process.env.HOME,
  exists: (candidate: string) => boolean = existsSync,
  env?: NodeJS.ProcessEnv,
): boolean {
  const effectiveEnv: NodeJS.ProcessEnv =
    env ??
    (home === process.env.HOME
      ? process.env
      : { ...process.env, HOME: home, XDG_DATA_HOME: undefined });
  return linuxDictationDesktopEntryCandidates(effectiveEnv).some(exists);
}

const XDG_PORTAL_MODIFIER_MAP: Record<string, string> = {
  // In Aiden's canonical keybinding format, Command is the primary modifier
  // (Ctrl on Linux) and Control is the secondary modifier (Super/Logo on Linux).
  Command: "CTRL",
  Control: "LOGO",
  Alt: "ALT",
  Shift: "SHIFT",
};

const XDG_PORTAL_MODIFIER_ORDER = ["CTRL", "ALT", "SHIFT", "LOGO"] as const;

const XDG_PORTAL_KEYSYM_MAP: Record<string, string> = {
  Space: "space",
  Return: "Return",
  Escape: "Escape",
  Up: "Up",
  Down: "Down",
  Left: "Left",
  Right: "Right",
  ",": "comma",
  ".": "period",
  "/": "slash",
  ";": "semicolon",
  "'": "apostrophe",
  "[": "bracketleft",
  "]": "bracketright",
  "\\": "backslash",
  "-": "minus",
  "=": "equal",
  "`": "grave",
};

const VALID_PORTAL_TRIGGER_ASCII = /^[\x20-\x7e]{1,128}$/;

function isValidPortalTrigger(value: string): boolean {
  return VALID_PORTAL_TRIGGER_ASCII.test(value);
}

/**
 * Convert an Aiden canonical accelerator (e.g. `Command+Shift+D`, `Control+Alt+Space`)
 * to the FreeDesktop XDG GlobalShortcuts `preferred_trigger` syntax
 * (e.g. `CTRL+SHIFT+d`, `ALT+LOGO+space`). Returns `null` when invalid.
 */
export function acceleratorToXdgPortalTrigger(
  accelerator: string | null | undefined,
): string | null {
  const normalized = normalizeAccelerator(accelerator);
  if (!normalized) return null;
  const parts = normalized.split("+");
  if (parts.length < 2) return null;
  const rawKey = parts[parts.length - 1];
  const modifierSet = new Set<string>();
  for (let i = 0; i < parts.length - 1; i += 1) {
    const mapped = XDG_PORTAL_MODIFIER_MAP[parts[i]];
    if (!mapped) return null;
    modifierSet.add(mapped);
  }
  if (modifierSet.size === 0) return null;

  let keysym: string | null = null;
  if (XDG_PORTAL_KEYSYM_MAP[rawKey]) {
    keysym = XDG_PORTAL_KEYSYM_MAP[rawKey];
  } else if (/^[A-Z]$/.test(rawKey)) {
    keysym = rawKey.toLowerCase();
  } else if (/^[0-9]$/.test(rawKey) || /^F(?:[1-9]|1[0-9]|2[0-4])$/.test(rawKey)) {
    keysym = rawKey;
  }
  if (!keysym) return null;

  const trigger = [
    ...XDG_PORTAL_MODIFIER_ORDER.filter((modifier) => modifierSet.has(modifier)),
    keysym,
  ].join("+");
  return isValidPortalTrigger(trigger) ? trigger : null;
}

/** A fresh process owns one explicit desktop permission request and session. */
export class LinuxDictationPortal {
  private generation = 0;
  private child: ChildProcess | null = null;
  private cancelPending: (() => void) | null = null;
  private bound = false;
  private pressed = false;
  constructor(
    private readonly callbacks: DictationPortalCallbacks,
    private readonly spawnHelper: (preferredTrigger?: string) => ChildProcess = (
      preferredTrigger,
    ) =>
      spawn(
        resolveDictationPortalHelper(),
        preferredTrigger ? ["bind", preferredTrigger] : ["bind"],
        { stdio: ["pipe", "pipe", "ignore"], env: linuxDesktopBusEnvironment() },
      ),
    private readonly timeoutMs = 120_000,
  ) {}
  get active(): boolean {
    return this.bound;
  }

  bind(preferredTrigger?: string | null): Promise<{ triggerDescription: string | null }> {
    this.close();
    const generation = ++this.generation;
    const sanitizedTrigger =
      typeof preferredTrigger === "string" && isValidPortalTrigger(preferredTrigger.trim())
        ? preferredTrigger.trim()
        : undefined;
    return new Promise((resolve, reject) => {
      let buffer = "";
      let settled = false;
      const timerRef: { current?: ReturnType<typeof setTimeout> } = {};
      const fail = (message: string) => {
        if (generation !== this.generation) return;
        const wasBound = this.bound;
        if (!settled) {
          settled = true;
          reject(new Error(message));
        }
        this.close();
        if (wasBound) this.callbacks.lost();
      };
      this.cancelPending = () => {
        clearTimeout(timerRef.current);
        if (!settled) {
          settled = true;
          reject(new Error("Desktop shortcut setup was cancelled."));
        }
      };
      timerRef.current = setTimeout(
        () => fail("Desktop shortcut setup timed out."),
        this.timeoutMs,
      );
      let child: ChildProcess;
      try {
        child = this.spawnHelper(sanitizedTrigger);
      } catch {
        fail("Desktop shortcuts are unavailable.");
        return;
      }
      this.child = child;
      child.stdout?.setEncoding("utf8");
      child.stdout?.on("data", (chunk: string) => {
        if (generation !== this.generation) return;
        buffer += chunk;
        if (buffer.length > 4096) {
          fail("Invalid desktop shortcut response.");
          return;
        }
        let newline: number;
        while ((newline = buffer.indexOf("\n")) >= 0) {
          const line = buffer.slice(0, newline);
          buffer = buffer.slice(newline + 1);
          let event: { type?: unknown; triggerDescription?: unknown };
          try {
            event = JSON.parse(line);
          } catch {
            fail("Invalid desktop shortcut response.");
            return;
          }
          if (!event || typeof event !== "object") {
            fail("Invalid desktop shortcut response.");
            return;
          }
          if (event.type === "bound" && !this.bound) {
            if (
              typeof event.triggerDescription !== "string" ||
              event.triggerDescription.length > 256
            ) {
              fail("Desktop shortcut did not report its assigned trigger.");
              return;
            }
            const triggerDescription = event.triggerDescription.trim() || null;
            this.bound = true;
            settled = true;
            clearTimeout(timerRef.current);
            resolve({ triggerDescription });
          } else if (event.type === "activated" && this.bound) {
            if (!this.pressed) {
              this.pressed = true;
              this.callbacks.activated();
            }
          } else if (event.type === "deactivated" && this.bound) {
            if (this.pressed) {
              this.pressed = false;
              this.callbacks.deactivated();
            }
          } else if (
            event.type === "bound" ||
            event.type === "activated" ||
            event.type === "deactivated" ||
            event.type === "error" ||
            event.type === "closed"
          ) {
            // An explicit end, or a known event out of order, fails closed.
            fail("Desktop shortcut session ended or became unavailable.");
            return;
          }
          // Any other event type is informational (a newer helper or portal); it must not drop the shortcut.
        }
      });
      child.stdin?.on("error", () => fail("Desktop shortcut session closed."));
      child.once("error", () => fail("Desktop shortcuts are unavailable."));
      child.once("exit", () => fail("Desktop shortcut session closed."));
    });
  }
  close(): void {
    ++this.generation;
    this.bound = false;
    this.pressed = false;
    this.cancelPending?.();
    this.cancelPending = null;
    const child = this.child;
    this.child = null;
    if (child) {
      child.stdin?.end();
      if (child.exitCode === null && !child.killed) child.kill();
      if (child.exitCode === null) {
        const escalation = setTimeout(() => {
          if (child.exitCode === null) child.kill("SIGKILL");
        }, 1_000);
        escalation.unref();
        child.once("exit", () => clearTimeout(escalation));
      }
    }
  }
}
