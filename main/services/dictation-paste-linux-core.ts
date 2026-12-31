// Linux dictation paste. Electron-free: the live wiring in
// dictation-paste-linux.ts supplies the clipboard, PATH probe and process
// runner. After the transcript is on the clipboard, the first working
// keystroke tool sends the paste keys; a tool that is installed but fails
// hands over to the next one. Tools are found by scanning PATH directories,
// never through a shell or `which`, and the transcript never goes in argv
// (other processes can read /proc/<pid>/cmdline): typing sends it on stdin.

import path from "node:path";
import type { DictationLinuxPasteMethod } from "../../renderer/shared/dictation-preferences.js";
import type { PasteDeliveryResult } from "./dictation-paste.js";

import {
  LINUX_PASTE_TOOLS,
  type LinuxDesktop,
  type LinuxPasteStatus,
  type LinuxPasteTool,
  type LinuxSessionType,
} from "../../renderer/shared/dictation-linux-paste.js";

export { LINUX_PASTE_TOOLS, type LinuxPasteStatus, type LinuxPasteTool };

export interface LinuxSession {
  type: LinuxSessionType;
  desktop: LinuxDesktop;
}

export type LinuxKeyChord = "ctrl-v" | "ctrl-shift-v" | "shift-insert" | "super-v";
export type YdotoolKeySyntax = "symbolic" | "raw";

export type LinuxRunResult =
  | { kind: "exit"; code: number | null; stdout: string; stderr: string }
  | { kind: "timeout" }
  | { kind: "spawn-error"; error: unknown };

export interface LinuxRunOptions {
  /** Written to the child's stdin, which is then closed. */
  stdin?: string;
  /** Added to the inherited environment. */
  env?: Record<string, string>;
  timeoutMs: number;
}

export type ClipboardKind = "clipboard" | "selection";

export interface LinuxPasteDeps {
  env: () => Record<string, string | undefined>;
  /** True for an existing regular file this user may execute. */
  isExecutableFile: (filePath: string) => Promise<boolean>;
  /** Run a program directly (no shell); kills it at the timeout. */
  run: (file: string, args: string[], options: LinuxRunOptions) => Promise<LinuxRunResult>;
  readClipboard: (kind: ClipboardKind) => string;
  writeClipboard: (text: string, kind: ClipboardKind) => void | Promise<void>;
  /** Owner uid of the Unix socket at a path, or null when there is none. */
  socketOwner: (socketPath: string) => Promise<number | null>;
  uid: () => number;
  now: () => number;
  sleep: (ms: number) => Promise<void>;
  setTimer: (callback: () => void, ms: number) => unknown;
  clearTimer: (timer: unknown) => void;
  log?: (message: string, detail?: unknown) => void;
}

/**
 * Wait before the paste keys: the clipboard write settles, and modifiers of a
 * hold-to-talk shortcut released at stop are up before the synthetic chord
 * lands. xdotool also clears held modifiers itself.
 */
export const PRE_KEYSTROKE_DELAY_MS = 60;
/**
 * Linux apps fetch pasted text from the clipboard owner only when they handle
 * the key, so restoring too soon pastes the old content.
 */
export const RESTORE_DELAY_MS = 500;
export const KEY_TOOL_TIMEOUT_MS = 3_000;
export const HELP_PROBE_TIMEOUT_MS = 1_500;
export const TOOL_CACHE_MS = 30_000;
export const CHECK_FIELD_MESSAGE = "Check the field — transcript copied.";

/** Typing is paced per character (xdotool waits 12 ms per key by default). */
export function typingTimeoutMs(text: string): number {
  return Math.min(60_000, 5_000 + 25 * text.length);
}

function lowerTokens(value: string | undefined): string[] {
  return (value ?? "")
    .toLowerCase()
    .split(/[:;]/)
    .map((part) => part.trim())
    .filter(Boolean);
}

export function detectLinuxSession(env: Record<string, string | undefined>): LinuxSession {
  const declared = (env.XDG_SESSION_TYPE ?? "").trim().toLowerCase();
  const type: LinuxSessionType =
    declared === "wayland" || declared === "x11"
      ? declared
      : env.WAYLAND_DISPLAY
        ? "wayland"
        : env.DISPLAY
          ? "x11"
          : "unknown";
  const desktops = [
    ...lowerTokens(env.XDG_CURRENT_DESKTOP),
    ...lowerTokens(env.XDG_SESSION_DESKTOP),
  ];
  const desktop: LinuxDesktop = desktops.some((name) => name === "kde" || name === "plasma")
    ? "kde"
    : desktops.some((name) => name === "gnome" || name.startsWith("gnome-"))
      ? "gnome"
      : "other";
  return { type, desktop };
}

/**
 * The order tools are tried in. wtype needs the virtual-keyboard protocol,
 * which KWin and Mutter do not offer, so KDE and GNOME Wayland rely on the
 * uinput tools (dotool, ydotool).
 */
export function linuxToolOrder(session: LinuxSession): LinuxPasteTool[] {
  if (session.type === "x11") return ["xdotool", "ydotool"];
  if (session.type === "wayland") {
    return session.desktop === "other" ? ["wtype", "dotool", "ydotool"] : ["dotool", "ydotool"];
  }
  return ["ydotool"];
}

/** The tool to suggest when none of the session's tools is installed. */
export function linuxInstallHint(session: LinuxSession): LinuxPasteTool {
  return linuxToolOrder(session)[0] ?? "ydotool";
}

const KEY_LABEL: Record<LinuxKeyChord, string> = {
  "ctrl-v": "Ctrl+V",
  "ctrl-shift-v": "Ctrl+Shift+V",
  "shift-insert": "Shift+Insert",
  "super-v": "Super+V",
};

export function chordForMethod(method: DictationLinuxPasteMethod): LinuxKeyChord | null {
  if (method === "auto") return "ctrl-v";
  if (method === "ctrl-shift-v" || method === "shift-insert" || method === "super-v") return method;
  return null;
}

/** Classify `ydotool key --help` without relying on version or distro metadata. */
export function classifyYdotoolKeySyntax(help: string): YdotoolKeySyntax | null {
  const text = help.toLowerCase();
  if (
    text.includes("syntax: <keycode>:<pressed>") ||
    text.includes("[keycodes]") ||
    text.includes("using raw keycodes")
  ) {
    return "raw";
  }
  if (
    text.includes("separated by plus (+)") ||
    (text.includes("<key sequence>") && text.includes("alt+r"))
  ) {
    return "symbolic";
  }
  return null;
}

/** Arguments (and stdin) that send one paste chord with a tool. */
export function pasteKeyCommand(
  tool: LinuxPasteTool,
  chord: LinuxKeyChord,
  ydotoolSyntax: YdotoolKeySyntax = "raw",
): { args: string[]; stdin?: string } {
  switch (tool) {
    case "xdotool":
      return {
        args: [
          "key",
          "--clearmodifiers",
          {
            "ctrl-v": "ctrl+v",
            "ctrl-shift-v": "ctrl+shift+v",
            "shift-insert": "shift+Insert",
            "super-v": "super+v",
          }[chord],
        ],
      };
    case "wtype":
      return {
        args: {
          "ctrl-v": ["-M", "ctrl", "-k", "v", "-m", "ctrl"],
          "ctrl-shift-v": ["-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"],
          "shift-insert": ["-M", "shift", "-k", "Insert", "-m", "shift"],
          "super-v": ["-M", "logo", "-k", "v", "-m", "logo"],
        }[chord],
      };
    case "dotool":
      return {
        args: [],
        stdin: `key ${{ "ctrl-v": "ctrl+v", "ctrl-shift-v": "ctrl+shift+v", "shift-insert": "shift+insert", "super-v": "super+v" }[chord]}\n`,
      };
    case "ydotool":
      return ydotoolSyntax === "symbolic"
        ? {
            args: [
              "key",
              {
                "ctrl-v": "ctrl+v",
                "ctrl-shift-v": "ctrl+shift+v",
                "shift-insert": "shift+insert",
                "super-v": "super+v",
              }[chord],
            ],
          }
        : {
            // Linux input event codes: 29 LEFTCTRL, 42 LEFTSHIFT, 47 V, 110 INSERT, 125 LEFTMETA.
            args: [
              "key",
              ...{
                "ctrl-v": ["29:1", "47:1", "47:0", "29:0"],
                "ctrl-shift-v": ["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
                "shift-insert": ["42:1", "110:1", "110:0", "42:0"],
                "super-v": ["125:1", "47:1", "47:0", "125:0"],
              }[chord],
            ],
          };
  }
}

/**
 * Arguments (and stdin) for `wl-copy`. Transcript text is ALWAYS piped on
 * stdin — never placed in argv where other processes can read /proc/<pid>/cmdline.
 */
export function wlCopyCommand(
  text: string,
  kind: ClipboardKind,
): { args: string[]; stdin?: string } {
  const primary = kind === "selection" ? ["--primary"] : [];
  if (text.length === 0) return { args: [...primary, "--clear"] };
  return { args: primary, stdin: text };
}

export interface WaylandClipboardWriterDeps {
  env: () => Record<string, string | undefined>;
  isExecutableFile: (filePath: string) => Promise<boolean>;
  runWlCopy: (file: string, args: string[], options: LinuxRunOptions) => Promise<LinuxRunResult>;
  fallbackWrite: (text: string, kind: ClipboardKind) => void;
  log?: (message: string, detail?: unknown) => void;
}

/**
 * On Wayland, prefer `wl-copy` (piped via stdin) so clipboard writes succeed
 * even when Aiden is unfocused (where `wl_data_device.set_selection` is
 * rejected by the compositor), falling back cleanly to Electron's clipboard.
 */
export function createWaylandClipboardWriter(
  deps: WaylandClipboardWriterDeps,
): (text: string, kind: ClipboardKind) => Promise<void> {
  return async (text, kind) => {
    const env = deps.env();
    if (detectLinuxSession(env).type === "wayland") {
      const found = await findExecutables(env.PATH, ["wl-copy"], deps.isExecutableFile);
      const wlCopyPath = found.get("wl-copy");
      if (wlCopyPath) {
        const command = wlCopyCommand(text, kind);
        const result = await deps.runWlCopy(wlCopyPath, command.args, {
          timeoutMs: KEY_TOOL_TIMEOUT_MS,
          ...(command.stdin !== undefined ? { stdin: command.stdin } : {}),
        });
        if (result.kind === "exit" && result.code === 0) return;
        deps.log?.(
          `Dictation paste: wl-copy failed (${result.kind === "exit" ? `exit ${result.code}` : result.kind}); falling back to Electron clipboard.`,
        );
      }
    }
    deps.fallbackWrite(text, kind);
  };
}

/**
 * The dotool script that types `text`. dotool reads one command per line, so
 * each line becomes its own `type` command and line breaks are `key enter`;
 * otherwise text after a newline would run as dotool commands.
 */
export function dotoolTypeScript(text: string): string {
  let script = "";
  text.split("\n").forEach((rawLine, index) => {
    if (index > 0) script += "key enter\n";
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    if (line) script += `type ${line}\n`;
  });
  return script;
}

/** Arguments that type stdin with a tool. The text itself is only ever on stdin. */
export function typeCommand(tool: LinuxPasteTool, text: string): { args: string[]; stdin: string } {
  switch (tool) {
    case "xdotool":
      return { args: ["type", "--clearmodifiers", "--file", "-"], stdin: text };
    case "wtype":
      return { args: ["-"], stdin: text };
    case "dotool":
      return { args: [], stdin: dotoolTypeScript(text) };
    case "ydotool":
      return { args: ["type", "--file", "-"], stdin: text };
  }
}

/** Release every push modifier after xdotool's --clearmodifiers restore. */
export const XDOTOOL_MODIFIER_RELEASE = [
  "keyup",
  "Control_L",
  "Control_R",
  "Shift_L",
  "Shift_R",
  "Alt_L",
  "Alt_R",
  "Super_L",
  "Super_R",
];

/** First executable of each name in PATH order. Relative PATH entries are ignored. */
export async function findExecutables(
  pathValue: string | undefined,
  names: readonly string[],
  isExecutableFile: (filePath: string) => Promise<boolean>,
): Promise<Map<string, string>> {
  const dirs = [
    ...new Set((pathValue ?? "").split(":").filter((dir) => path.posix.isAbsolute(dir))),
  ];
  const found = new Map<string, string>();
  for (const name of names) {
    for (const dir of dirs) {
      const candidate = path.posix.join(dir, name);
      let ok = false;
      try {
        ok = await isExecutableFile(candidate);
      } catch {
        ok = false;
      }
      if (ok) {
        found.set(name, candidate);
        break;
      }
    }
  }
  return found;
}

export interface LinuxPaster {
  deliver(text: string, method: DictationLinuxPasteMethod): Promise<PasteDeliveryResult>;
  status(): Promise<LinuxPasteStatus>;
}

interface PendingRestore {
  transcript: string;
  previous: string;
  previousSelection: string | null;
  timer: unknown;
}

type Attempt = "ok" | "failed" | "ambiguous";

export function createLinuxPaster(deps: LinuxPasteDeps): LinuxPaster {
  let toolCache: { at: number; found: Map<string, string> } | null = null;
  let ydotoolSyntax: YdotoolKeySyntax | null = null;
  let pending: PendingRestore | null = null;
  const log = (message: string, detail?: unknown) => deps.log?.(message, detail);

  const invalidate = () => {
    toolCache = null;
    ydotoolSyntax = null;
  };

  const tools = async (): Promise<Map<string, string>> => {
    if (toolCache && deps.now() - toolCache.at < TOOL_CACHE_MS) return toolCache.found;
    const found = await findExecutables(deps.env().PATH, LINUX_PASTE_TOOLS, deps.isExecutableFile);
    toolCache = { at: deps.now(), found };
    return found;
  };

  const candidates = async (session: LinuxSession) => {
    const found = await tools();
    return linuxToolOrder(session).flatMap((tool) => {
      const file = found.get(tool);
      return file ? [{ tool, file }] : [];
    });
  };

  /**
   * ydotool talks to ydotoold over a socket. A launcher or autostart entry may
   * not set YDOTOOL_SOCKET, and distros put the socket in different places, so
   * look in the usual ones. /tmp is world-writable: only a socket owned by
   * root or by this user is trusted.
   */
  const ydotoolEnv = async (): Promise<Record<string, string> | undefined> => {
    const env = deps.env();
    if (env.YDOTOOL_SOCKET) return undefined;
    const runtime = env.XDG_RUNTIME_DIR;
    const places = [
      ...(runtime && path.posix.isAbsolute(runtime)
        ? [path.posix.join(runtime, ".ydotool_socket")]
        : []),
      "/tmp/.ydotool_socket",
      "/run/ydotoold/socket",
    ];
    const uid = deps.uid();
    for (const place of places) {
      let owner: number | null = null;
      try {
        owner = await deps.socketOwner(place);
      } catch {
        owner = null;
      }
      if (owner === 0 || (owner !== null && owner === uid)) return { YDOTOOL_SOCKET: place };
    }
    return undefined;
  };

  /** Recognized syntax is cached; an unknown or failed probe falls back to raw keycodes and is asked again next time. */
  const ydotoolKeySyntax = async (
    file: string,
    env: Record<string, string> | undefined,
  ): Promise<YdotoolKeySyntax> => {
    if (ydotoolSyntax) return ydotoolSyntax;
    const result = await deps.run(file, ["key", "--help"], {
      timeoutMs: HELP_PROBE_TIMEOUT_MS,
      ...(env ? { env } : {}),
    });
    // ydotool 0.x prints help on stderr, and its exit status varies by build.
    const help = result.kind === "exit" ? `${result.stdout}\n${result.stderr}` : "";
    const syntax = classifyYdotoolKeySyntax(help);
    if (syntax) ydotoolSyntax = syntax;
    else log("Could not recognize ydotool key syntax; using raw keycodes.");
    return syntax ?? "raw";
  };

  const describeFailure = (result: LinuxRunResult, includeOutput: boolean): string => {
    if (result.kind === "spawn-error")
      return `could not start: ${String((result.error as { code?: unknown })?.code ?? result.error)}`;
    if (result.kind === "timeout") return "timed out";
    // ydotool reports a missing ydotoold on stdout. Typing runs never log output.
    const output = includeOutput
      ? ` ${`${result.stderr} ${result.stdout}`.trim().slice(0, 200)}`
      : "";
    return `exited with ${result.code}${output}`;
  };

  const attempt = async (
    tool: LinuxPasteTool,
    file: string,
    args: string[],
    options: LinuxRunOptions,
    logOutput: boolean,
  ): Promise<Attempt> => {
    const result = await deps.run(file, args, options);
    if (result.kind === "exit" && result.code === 0) return "ok";
    invalidate();
    log(`Dictation paste: ${tool} ${describeFailure(result, logOutput)}.`);
    // A killed tool may already have sent keys, so trying another could
    // paste or type twice.
    return result.kind === "timeout" ? "ambiguous" : "failed";
  };

  const copied = (message: string): PasteDeliveryResult => ({
    outcome: "copied",
    reason: "paste-unavailable",
    message,
  });

  const noToolMessage = (session: LinuxSession) =>
    `Copied — install ${linuxInstallHint(session)} to paste automatically.`;

  const failedMessage = (tried: LinuxPasteTool[], action: string, keys: string) =>
    `Copied — ${tried.join(" and ")} couldn’t ${action}. Press ${keys} to paste.`;

  const takePending = (): PendingRestore | null => {
    const current = pending;
    if (current) deps.clearTimer(current.timer);
    pending = null;
    return current;
  };

  const readSafe = (kind: ClipboardKind): string => {
    try {
      return deps.readClipboard(kind);
    } catch (error) {
      log("Dictation paste could not read the clipboard.", error);
      return "";
    }
  };

  /**
   * The previous text to restore later. A delivery that starts while an
   * earlier one still waits to restore inherits that one's original, so a
   * quick second dictation never makes the first transcript "previous".
   */
  const previousOf = (kind: ClipboardKind, earlier: PendingRestore | null): string => {
    const current = readSafe(kind);
    if (!earlier) return current;
    const earlierPrevious = kind === "clipboard" ? earlier.previous : earlier.previousSelection;
    return current === earlier.transcript && earlierPrevious !== null ? earlierPrevious : current;
  };

  const scheduleRestore = (
    transcript: string,
    previous: string,
    previousSelection: string | null,
  ) => {
    const entry: PendingRestore = {
      transcript,
      previous,
      previousSelection,
      timer: deps.setTimer(() => {
        if (pending === entry) pending = null;
        // Only while the transcript is still there: anything copied since wins.
        if (previous && readSafe("clipboard") === transcript) {
          void Promise.resolve(deps.writeClipboard(previous, "clipboard")).catch((error) =>
            log("Dictation paste could not restore the clipboard.", error),
          );
        }
        if (previousSelection && readSafe("selection") === transcript) {
          void Promise.resolve(deps.writeClipboard(previousSelection, "selection")).catch((error) =>
            log("Dictation paste could not restore the primary selection.", error),
          );
        }
      }, RESTORE_DELAY_MS),
    };
    pending = entry;
  };

  // Typing and copy-only leave an earlier paste's restore alone: its own
  // check sees whether the transcript is still on the clipboard.
  const typeTranscript = async (
    text: string,
    session: LinuxSession,
  ): Promise<PasteDeliveryResult> => {
    const available = await candidates(session);
    if (available.length === 0) {
      await deps.writeClipboard(text, "clipboard");
      return copied(noToolMessage(session));
    }
    const tried: LinuxPasteTool[] = [];
    for (const { tool, file } of available) {
      tried.push(tool);
      const command = typeCommand(tool, text);
      const env = tool === "ydotool" ? await ydotoolEnv() : undefined;
      const outcome = await attempt(
        tool,
        file,
        command.args,
        { stdin: command.stdin, timeoutMs: typingTimeoutMs(text), ...(env ? { env } : {}) },
        false,
      );
      if (tool === "xdotool") {
        // Best effort, even after a failure: xdotool may already have changed modifier state.
        const release = await deps.run(file, XDOTOOL_MODIFIER_RELEASE, {
          timeoutMs: KEY_TOOL_TIMEOUT_MS,
        });
        if (!(release.kind === "exit" && release.code === 0))
          log("Dictation paste: xdotool modifier release failed.");
      }
      if (outcome === "ok") return { outcome: "pasted" };
      if (outcome === "ambiguous") {
        await deps.writeClipboard(text, "clipboard");
        return copied(CHECK_FIELD_MESSAGE);
      }
    }
    await deps.writeClipboard(text, "clipboard");
    return copied(failedMessage(tried, "type", "Ctrl+V"));
  };

  const pasteTranscript = async (
    text: string,
    session: LinuxSession,
    chord: LinuxKeyChord,
  ): Promise<PasteDeliveryResult> => {
    const earlier = takePending();
    const available = await candidates(session);
    if (available.length === 0) {
      await deps.writeClipboard(text, "clipboard");
      return copied(noToolMessage(session));
    }
    const previous = previousOf("clipboard", earlier);
    // Shift+Insert reads PRIMARY in many terminals and the clipboard in GUI
    // apps, so it gets both. Ctrl+V never reads PRIMARY, and writing it would
    // replace the person's highlighted text for nothing.
    const previousSelection = chord === "shift-insert" ? previousOf("selection", earlier) : null;
    await deps.writeClipboard(text, "clipboard");
    if (chord === "shift-insert") await deps.writeClipboard(text, "selection");
    await deps.sleep(PRE_KEYSTROKE_DELAY_MS);

    const tried: LinuxPasteTool[] = [];
    for (const { tool, file } of available) {
      tried.push(tool);
      const env = tool === "ydotool" ? await ydotoolEnv() : undefined;
      const command = pasteKeyCommand(
        tool,
        chord,
        tool === "ydotool" ? await ydotoolKeySyntax(file, env) : undefined,
      );
      const outcome = await attempt(
        tool,
        file,
        command.args,
        {
          timeoutMs: KEY_TOOL_TIMEOUT_MS,
          ...(command.stdin !== undefined ? { stdin: command.stdin } : {}),
          ...(env ? { env } : {}),
        },
        true,
      );
      if (outcome === "ok") {
        scheduleRestore(text, previous, previousSelection);
        return { outcome: "pasted" };
      }
      // Never restore after a failure: a late keystroke could paste the old
      // clipboard (perhaps a password) into whatever field has focus.
      if (outcome === "ambiguous") return copied(CHECK_FIELD_MESSAGE);
    }
    return copied(failedMessage(tried, "paste", KEY_LABEL[chord]));
  };

  return {
    async deliver(text, method) {
      try {
        const session = detectLinuxSession(deps.env());
        if (method === "copy") {
          await deps.writeClipboard(text, "clipboard");
          return copied("Copied — press Ctrl+V to paste.");
        }
        if (method === "type") return await typeTranscript(text, session);
        return await pasteTranscript(text, session, chordForMethod(method) ?? "ctrl-v");
      } catch (error) {
        log("Dictation paste failed; transcript left on the clipboard.", error);
        try {
          await deps.writeClipboard(text, "clipboard");
        } catch {
          // The coordinator still reports the transcript as copied.
        }
        return copied(CHECK_FIELD_MESSAGE);
      }
    },
    async status() {
      const session = detectLinuxSession(deps.env());
      const found = await tools();
      const tool = linuxToolOrder(session).find((name) => found.has(name)) ?? null;
      return {
        session: session.type,
        desktop: session.desktop,
        installed: LINUX_PASTE_TOOLS.filter((name) => found.has(name)),
        tool,
        installHint: tool === null ? linuxInstallHint(session) : null,
      };
    },
  };
}
