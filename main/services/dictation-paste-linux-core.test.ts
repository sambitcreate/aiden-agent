import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import {
  CHECK_FIELD_MESSAGE,
  RESTORE_DELAY_MS,
  TOOL_CACHE_MS,
  createLinuxPaster,
  createWaylandClipboardWriter,
  detectLinuxSession,
  dotoolTypeScript,
  findExecutables,
  pasteKeyCommand,
  wlCopyCommand,
  type ClipboardKind,
  type LinuxPasteDeps,
  type LinuxRunOptions,
  type LinuxRunResult,
} from "./dictation-paste-linux-core.js";
import type { DictationLinuxPasteMethod } from "../../renderer/shared/dictation-preferences.js";

const TRANSCRIPT = "secret meeting notes — ship Friday";
const X11 = { XDG_SESSION_TYPE: "x11", DISPLAY: ":0", XDG_CURRENT_DESKTOP: "XFCE" };
const WLROOTS = {
  XDG_SESSION_TYPE: "wayland",
  WAYLAND_DISPLAY: "wayland-1",
  XDG_CURRENT_DESKTOP: "sway",
};
const GNOME_WAYLAND = {
  XDG_SESSION_TYPE: "wayland",
  WAYLAND_DISPLAY: "wayland-0",
  XDG_CURRENT_DESKTOP: "ubuntu:GNOME",
};
const KDE_WAYLAND = {
  XDG_SESSION_TYPE: "wayland",
  WAYLAND_DISPLAY: "wayland-0",
  XDG_CURRENT_DESKTOP: "KDE",
};

const SYMBOLIC_HELP =
  "Usage: key [OPTION]... <key sequence> ...\nKeys are separated by plus (+), e.g. alt+r";
const RAW_HELP = "Usage: key [OPTION]... [KEYCODES]...\nSyntax: <keycode>:<pressed>";

interface Call {
  tool: string;
  args: string[];
  options: LinuxRunOptions;
}

type Responder = (args: string[], options: LinuxRunOptions) => LinuxRunResult;
const ok = (stdout = "", stderr = ""): LinuxRunResult => ({
  kind: "exit",
  code: 0,
  stdout,
  stderr,
});
const fail = (stderr = "boom"): LinuxRunResult => ({ kind: "exit", code: 1, stdout: "", stderr });

function harness(
  options: {
    env?: Record<string, string | undefined>;
    installed?: string[];
    tools?: Record<string, Responder>;
    clipboard?: string;
    selection?: string;
    sockets?: Record<string, number>;
    uid?: number;
  } = {},
) {
  const env: Record<string, string | undefined> = {
    PATH: "relative/bin:/usr/local/bin:/usr/bin",
    ...options.env,
  };
  const installed = new Set(
    (options.installed ?? []).map((name) => (name.includes("/") ? name : `/usr/bin/${name}`)),
  );
  const clip: Record<ClipboardKind, string> = {
    clipboard: options.clipboard ?? "",
    selection: options.selection ?? "",
  };
  const calls: Call[] = [];
  const probes: string[] = [];
  const timers: { callback: () => void; ms: number; cancelled: boolean }[] = [];
  let now = 1_000;
  const deps: LinuxPasteDeps = {
    env: () => env,
    isExecutableFile: async (filePath) => {
      probes.push(filePath);
      return installed.has(filePath);
    },
    run: async (file, args, runOptions) => {
      const tool = path.posix.basename(file);
      calls.push({ tool, args, options: runOptions });
      const responder = options.tools?.[tool];
      if (tool === "ydotool" && args[0] === "key" && args[1] === "--help") {
        return responder ? responder(args, runOptions) : ok("", RAW_HELP);
      }
      return responder ? responder(args, runOptions) : ok();
    },
    readClipboard: (kind) => clip[kind],
    writeClipboard: (text, kind) => {
      clip[kind] = text;
    },
    socketOwner: async (socketPath) => options.sockets?.[socketPath] ?? null,
    uid: () => options.uid ?? 1000,
    now: () => now,
    sleep: async () => {},
    setTimer: (callback, ms) => {
      const timer = { callback, ms, cancelled: false };
      timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      (timer as { cancelled: boolean }).cancelled = true;
    },
  };
  return {
    paster: createLinuxPaster(deps),
    env,
    calls,
    probes,
    clip,
    advance: (ms: number) => {
      now += ms;
    },
    /** Fire every pending timer (the delayed clipboard restore). */
    flushTimers: () => {
      for (const timer of timers.splice(0)) if (!timer.cancelled) timer.callback();
    },
    pendingTimers: () => timers.filter((timer) => !timer.cancelled),
    keyCalls: () => calls.filter((call) => !(call.args[0] === "key" && call.args[1] === "--help")),
  };
}

test("session detection reads the session type, then the display variables, and names KDE and GNOME", () => {
  assert.deepEqual(detectLinuxSession(KDE_WAYLAND), { type: "wayland", desktop: "kde" });
  assert.deepEqual(detectLinuxSession(GNOME_WAYLAND), { type: "wayland", desktop: "gnome" });
  assert.deepEqual(detectLinuxSession({ WAYLAND_DISPLAY: "wayland-0", DISPLAY: ":0" }), {
    type: "wayland",
    desktop: "other",
  });
  assert.deepEqual(detectLinuxSession({ DISPLAY: ":1", XDG_CURRENT_DESKTOP: "X-Cinnamon" }), {
    type: "x11",
    desktop: "other",
  });
  assert.deepEqual(detectLinuxSession({ XDG_SESSION_TYPE: "tty" }), {
    type: "unknown",
    desktop: "other",
  });
});

test("X11 pastes with xdotool, clearing the shortcut's held modifiers", async () => {
  const h = harness({ env: X11, installed: ["xdotool", "ydotool", "wtype", "dotool"] });
  const result = await h.paster.deliver(TRANSCRIPT, "auto");
  assert.deepEqual(result, { outcome: "pasted" });
  assert.deepEqual(
    h.keyCalls().map((call) => [call.tool, call.args]),
    [["xdotool", ["key", "--clearmodifiers", "ctrl+v"]]],
  );
});

test("Wayland outside KDE and GNOME tries wtype first", async () => {
  const h = harness({ env: WLROOTS, installed: ["xdotool", "ydotool", "wtype", "dotool"] });
  await h.paster.deliver(TRANSCRIPT, "ctrl-shift-v");
  assert.deepEqual(
    h.keyCalls().map((call) => [call.tool, call.args]),
    [["wtype", ["-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"]]],
  );
});

test("GNOME and KDE Wayland skip wtype for the uinput tools", async () => {
  for (const env of [GNOME_WAYLAND, KDE_WAYLAND]) {
    const h = harness({ env, installed: ["wtype", "dotool", "ydotool"] });
    assert.deepEqual(await h.paster.deliver(TRANSCRIPT, "auto"), { outcome: "pasted" });
    assert.deepEqual(
      h.keyCalls().map((call) => [call.tool, call.args, call.options.stdin]),
      [["dotool", [], "key ctrl+v\n"]],
    );
  }
});

test("an installed tool that fails hands over to the next one", async () => {
  const h = harness({
    env: GNOME_WAYLAND,
    installed: ["dotool", "ydotool"],
    tools: { dotool: () => fail("permission denied: /dev/uinput") },
  });
  const result = await h.paster.deliver(TRANSCRIPT, "auto");
  assert.deepEqual(result, { outcome: "pasted" });
  assert.deepEqual(
    h.keyCalls().map((call) => call.tool),
    ["dotool", "ydotool"],
  );
  assert.deepEqual(h.keyCalls()[1]?.args, ["key", "29:1", "47:1", "47:0", "29:0"]);
});

test("the transcript never reaches argv or the environment, only stdin when typing", async () => {
  const methods: DictationLinuxPasteMethod[] = [
    "auto",
    "ctrl-shift-v",
    "shift-insert",
    "super-v",
    "type",
  ];
  for (const env of [X11, WLROOTS, GNOME_WAYLAND]) {
    for (const method of methods) {
      const h = harness({
        env,
        installed: ["xdotool", "ydotool", "wtype", "dotool"],
        // Every tool fails so each one in the order is exercised.
        tools: {
          xdotool: () => fail(),
          wtype: () => fail(),
          dotool: () => fail(),
          ydotool: (args) => (args[1] === "--help" ? ok(RAW_HELP) : fail()),
        },
      });
      await h.paster.deliver(TRANSCRIPT, method);
      assert.ok(h.calls.length > 0);
      for (const call of h.calls) {
        const visible = [...call.args, ...Object.values(call.options.env ?? {})].join("\n");
        assert.equal(
          visible.includes("secret"),
          false,
          `${method} ${call.tool} leaked the transcript`,
        );
      }
      const typed = h.calls.filter((call) => call.options.stdin?.includes("secret"));
      assert.equal(typed.length > 0, method === "type");
    }
  }
});

test("the previous clipboard text comes back only while the transcript is still there", async () => {
  const restored = harness({ env: X11, installed: ["xdotool"], clipboard: "what I copied before" });
  await restored.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(restored.clip.clipboard, TRANSCRIPT, "the paste reads the transcript first");
  assert.equal(restored.pendingTimers()[0]?.ms, RESTORE_DELAY_MS);
  restored.flushTimers();
  assert.equal(restored.clip.clipboard, "what I copied before");

  const copiedSince = harness({
    env: X11,
    installed: ["xdotool"],
    clipboard: "what I copied before",
  });
  await copiedSince.paster.deliver(TRANSCRIPT, "auto");
  copiedSince.clip.clipboard = "copied during the paste";
  copiedSince.flushTimers();
  assert.equal(copiedSince.clip.clipboard, "copied during the paste");
});

test("a dictation that starts before the last restore keeps the original clipboard as previous", async () => {
  const h = harness({ env: X11, installed: ["xdotool"], clipboard: "original" });
  await h.paster.deliver("first transcript", "auto");
  await h.paster.deliver("second transcript", "auto");
  h.flushTimers();
  assert.equal(h.clip.clipboard, "original");
});

test("a failed paste leaves the transcript on the clipboard and never restores", async () => {
  const h = harness({
    env: X11,
    installed: ["xdotool", "ydotool"],
    clipboard: "password123",
    tools: {
      xdotool: () => fail("Can't open display"),
      ydotool: (args) => (args[1] === "--help" ? ok(RAW_HELP) : fail("failed to connect socket")),
    },
  });
  const result = await h.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(result.outcome, "copied");
  assert.equal(result.reason, "paste-unavailable");
  assert.match(result.message ?? "", /xdotool and ydotool/);
  assert.equal(h.pendingTimers().length, 0);
  h.flushTimers();
  assert.equal(h.clip.clipboard, TRANSCRIPT);
});

test("with no tool installed the transcript is copied and the message names one for the session", async () => {
  const cases: [Record<string, string>, string][] = [
    [X11, "xdotool"],
    [WLROOTS, "wtype"],
    [GNOME_WAYLAND, "dotool"],
    [{}, "ydotool"],
  ];
  for (const [env, hint] of cases) {
    const h = harness({ env, installed: [] });
    const result = await h.paster.deliver(TRANSCRIPT, "auto");
    assert.deepEqual(result, {
      outcome: "copied",
      reason: "paste-unavailable",
      message: `Copied — install ${hint} to paste automatically.`,
    });
    assert.equal(h.calls.length, 0);
    assert.equal(h.clip.clipboard, TRANSCRIPT);
    assert.equal((await h.paster.status()).installHint, hint);
  }
});

test("copy-only never runs a tool", async () => {
  const h = harness({ env: X11, installed: ["xdotool"] });
  const result = await h.paster.deliver(TRANSCRIPT, "copy");
  assert.equal(result.outcome, "copied");
  assert.equal(h.calls.length, 0);
  assert.equal(h.clip.clipboard, TRANSCRIPT);
});

test("every tool runs with a timeout, and a timed-out paste stops without trying another or restoring", async () => {
  const h = harness({
    env: X11,
    installed: ["xdotool", "ydotool"],
    clipboard: "before",
    tools: { xdotool: () => ({ kind: "timeout" }) },
  });
  const result = await h.paster.deliver(TRANSCRIPT, "auto");
  assert.deepEqual(result, {
    outcome: "copied",
    reason: "paste-unavailable",
    message: CHECK_FIELD_MESSAGE,
  });
  assert.deepEqual(
    h.calls.map((call) => call.tool),
    ["xdotool"],
  );
  assert.ok(h.calls.every((call) => call.options.timeoutMs > 0));
  h.flushTimers();
  assert.equal(h.clip.clipboard, TRANSCRIPT);
});

test("ydotool key syntax follows its help text, and an unrecognized answer is asked again", async () => {
  const symbolic = harness({
    env: GNOME_WAYLAND,
    installed: ["ydotool"],
    tools: { ydotool: (args) => (args[1] === "--help" ? ok(SYMBOLIC_HELP) : ok()) },
  });
  await symbolic.paster.deliver(TRANSCRIPT, "shift-insert");
  await symbolic.paster.deliver(TRANSCRIPT, "auto");
  assert.deepEqual(
    symbolic.keyCalls().map((call) => call.args),
    [
      ["key", "shift+insert"],
      ["key", "ctrl+v"],
    ],
  );
  assert.equal(
    symbolic.calls.length - symbolic.keyCalls().length,
    1,
    "a recognized syntax is probed once",
  );

  // ydotool 0.x prints help on stderr.
  const raw = harness({
    env: GNOME_WAYLAND,
    installed: ["ydotool"],
    tools: {
      ydotool: (args) =>
        args[1] === "--help" ? { kind: "exit", code: 1, stdout: "", stderr: RAW_HELP } : ok(),
    },
  });
  await raw.paster.deliver(TRANSCRIPT, "ctrl-shift-v");
  assert.deepEqual(raw.keyCalls()[0]?.args, [
    "key",
    "29:1",
    "42:1",
    "47:1",
    "47:0",
    "42:0",
    "29:0",
  ]);

  const unknown = harness({
    env: GNOME_WAYLAND,
    installed: ["ydotool"],
    tools: { ydotool: (args) => (args[1] === "--help" ? ok("something new") : ok()) },
  });
  await unknown.paster.deliver(TRANSCRIPT, "auto");
  await unknown.paster.deliver(TRANSCRIPT, "auto");
  assert.deepEqual(unknown.keyCalls()[0]?.args, ["key", "29:1", "47:1", "47:0", "29:0"]);
  assert.equal(unknown.calls.length - unknown.keyCalls().length, 2);
});

test("ydotool finds ydotoold's socket only when root or this user owns it", async () => {
  const h = harness({
    env: { ...GNOME_WAYLAND, XDG_RUNTIME_DIR: "/run/user/1000" },
    installed: ["ydotool"],
    sockets: { "/tmp/.ydotool_socket": 1001, "/run/ydotoold/socket": 0 },
  });
  await h.paster.deliver(TRANSCRIPT, "auto");
  assert.ok(h.calls.every((call) => call.options.env?.YDOTOOL_SOCKET === "/run/ydotoold/socket"));

  const preset = harness({
    env: { ...GNOME_WAYLAND, YDOTOOL_SOCKET: "/custom/socket" },
    installed: ["ydotool"],
    sockets: { "/run/ydotoold/socket": 0 },
  });
  await preset.paster.deliver(TRANSCRIPT, "auto");
  assert.ok(preset.calls.every((call) => call.options.env === undefined));
});

test("PATH is scanned in order, relative entries are ignored, and the result is cached until a tool fails", async () => {
  const found = await findExecutables(
    "bin:/opt/a:/opt/b::/opt/a",
    ["xdotool"],
    async (file) => file === "/opt/b/xdotool" || file === "bin/xdotool",
  );
  assert.deepEqual([...found], [["xdotool", "/opt/b/xdotool"]]);

  let xdotoolWorks = true;
  const h = harness({
    env: X11,
    installed: ["xdotool"],
    tools: { xdotool: () => (xdotoolWorks ? ok() : fail()) },
  });
  await h.paster.deliver(TRANSCRIPT, "auto");
  const scans = h.probes.length;
  assert.ok(h.probes.every((probe) => probe.startsWith("/")));
  await h.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(h.probes.length, scans, "a fresh scan is reused");
  xdotoolWorks = false;
  await h.paster.deliver(TRANSCRIPT, "auto");
  await h.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(h.probes.length, scans * 2, "a failure rescans on the next delivery");
  xdotoolWorks = true;
  h.advance(TOOL_CACHE_MS);
  await h.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(h.probes.length, scans * 3, "an old scan expires");
});

test("typing sends the text on stdin, leaves the clipboard alone and releases xdotool's modifiers", async () => {
  const h = harness({ env: X11, installed: ["xdotool"], clipboard: "keep me" });
  assert.deepEqual(await h.paster.deliver(TRANSCRIPT, "type"), { outcome: "pasted" });
  assert.deepEqual(
    h.calls.map((call) => [call.args.slice(0, 2), call.options.stdin ?? ""]),
    [
      [["type", "--clearmodifiers"], TRANSCRIPT],
      [["keyup", "Control_L"], ""],
    ],
  );
  assert.equal(h.clip.clipboard, "keep me");
  assert.equal(h.pendingTimers().length, 0);
});

test("typing that fails everywhere copies the transcript instead", async () => {
  const h = harness({ env: KDE_WAYLAND, installed: ["dotool"], tools: { dotool: () => fail() } });
  const result = await h.paster.deliver(TRANSCRIPT, "type");
  assert.equal(result.outcome, "copied");
  assert.equal(h.clip.clipboard, TRANSCRIPT);
});

test("dotool types each line as text, so a transcript cannot inject dotool commands", () => {
  assert.equal(
    dotoolTypeScript("hello\r\nkey super+l\n\nend"),
    "type hello\nkey enter\ntype key super+l\nkey enter\nkey enter\ntype end\n",
  );
});

test("Shift+Insert also offers the transcript on the primary selection and restores it", async () => {
  const h = harness({
    env: X11,
    installed: ["xdotool"],
    clipboard: "clip",
    selection: "highlighted",
  });
  await h.paster.deliver(TRANSCRIPT, "shift-insert");
  assert.equal(h.clip.selection, TRANSCRIPT);
  assert.deepEqual(h.keyCalls()[0]?.args, ["key", "--clearmodifiers", "shift+Insert"]);
  h.flushTimers();
  assert.deepEqual(h.clip, { clipboard: "clip", selection: "highlighted" });

  const ctrlV = harness({ env: X11, installed: ["xdotool"], selection: "highlighted" });
  await ctrlV.paster.deliver(TRANSCRIPT, "auto");
  assert.equal(ctrlV.clip.selection, "highlighted");
});

test("status reports the session, every tool found and the one tried first", async () => {
  const h = harness({ env: KDE_WAYLAND, installed: ["wtype", "ydotool"] });
  assert.deepEqual(await h.paster.status(), {
    session: "wayland",
    desktop: "kde",
    installed: ["wtype", "ydotool"],
    tool: "ydotool",
    installHint: null,
  });
});

test("super-v emits the expected paste chords across wtype, dotool, ydotool, and xdotool", async () => {
  assert.deepEqual(pasteKeyCommand("wtype", "super-v"), {
    args: ["-M", "logo", "-k", "v", "-m", "logo"],
  });
  assert.deepEqual(pasteKeyCommand("dotool", "super-v"), {
    args: [],
    stdin: "key super+v\n",
  });
  assert.deepEqual(pasteKeyCommand("ydotool", "super-v", "symbolic"), {
    args: ["key", "super+v"],
  });
  assert.deepEqual(pasteKeyCommand("ydotool", "super-v", "raw"), {
    args: ["key", "125:1", "47:1", "47:0", "125:0"],
  });
  assert.deepEqual(pasteKeyCommand("xdotool", "super-v"), {
    args: ["key", "--clearmodifiers", "super+v"],
  });

  const hyprland = harness({
    env: {
      XDG_SESSION_TYPE: "wayland",
      WAYLAND_DISPLAY: "wayland-1",
      XDG_CURRENT_DESKTOP: "Hyprland",
    },
    installed: ["wtype"],
  });
  assert.deepEqual(await hyprland.paster.deliver(TRANSCRIPT, "super-v"), { outcome: "pasted" });
  assert.deepEqual(
    hyprland.keyCalls().map((call) => [call.tool, call.args]),
    [["wtype", ["-M", "logo", "-k", "v", "-m", "logo"]]],
  );
});

test("createWaylandClipboardWriter prefers wl-copy via stdin on Wayland and falls back cleanly", async () => {
  assert.deepEqual(wlCopyCommand("hello", "clipboard"), { args: [], stdin: "hello" });
  assert.deepEqual(wlCopyCommand("hello", "selection"), { args: ["--primary"], stdin: "hello" });
  assert.deepEqual(wlCopyCommand("", "clipboard"), { args: ["--clear"] });
  assert.deepEqual(wlCopyCommand("", "selection"), { args: ["--primary", "--clear"] });

  const wlCalls: Array<{ file: string; args: string[]; stdin?: string }> = [];
  const fallbacks: Array<{ text: string; kind: ClipboardKind }> = [];
  let wlResult: LinuxRunResult = ok();
  let env: Record<string, string | undefined> = {
    PATH: "/usr/bin",
    XDG_SESSION_TYPE: "wayland",
    WAYLAND_DISPLAY: "wayland-1",
  };
  let hasWlCopy = true;
  const writer = createWaylandClipboardWriter({
    env: () => env,
    isExecutableFile: async (filePath) => hasWlCopy && filePath === "/usr/bin/wl-copy",
    runWlCopy: async (file, args, options) => {
      wlCalls.push({ file, args, stdin: options.stdin });
      return wlResult;
    },
    fallbackWrite: (text, kind) => {
      fallbacks.push({ text, kind });
    },
  });

  // Wayland + wl-copy available: pipes text strictly on stdin, never argv, skips fallback.
  await writer(TRANSCRIPT, "clipboard");
  assert.equal(wlCalls.length, 1);
  assert.deepEqual(wlCalls[0], { file: "/usr/bin/wl-copy", args: [], stdin: TRANSCRIPT });
  assert.equal(wlCalls[0]?.args.join(" ").includes("secret"), false);
  assert.deepEqual(fallbacks, []);

  // Primary selection passes --primary.
  await writer(TRANSCRIPT, "selection");
  assert.deepEqual(wlCalls[1], {
    file: "/usr/bin/wl-copy",
    args: ["--primary"],
    stdin: TRANSCRIPT,
  });
  assert.deepEqual(fallbacks, []);

  // wl-copy failure (e.g. GNOME Wayland without wlr-data-control) falls back cleanly.
  wlResult = fail("Compositor doesn't support wlr-data-control");
  await writer(TRANSCRIPT, "clipboard");
  assert.deepEqual(fallbacks, [{ text: TRANSCRIPT, kind: "clipboard" }]);

  // Missing wl-copy falls back cleanly.
  hasWlCopy = false;
  await writer("second", "clipboard");
  assert.deepEqual(fallbacks[1], { text: "second", kind: "clipboard" });

  // X11 never invokes wl-copy even when installed.
  hasWlCopy = true;
  wlResult = ok();
  env = { PATH: "/usr/bin", XDG_SESSION_TYPE: "x11", DISPLAY: ":0" };
  const callsBeforeX11 = wlCalls.length;
  await writer("x11-text", "clipboard");
  assert.equal(wlCalls.length, callsBeforeX11);
  assert.deepEqual(fallbacks[2], { text: "x11-text", kind: "clipboard" });
});
