import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { GhosttyRuntime } from "./runtime";
import { ghosttyThemeFromCss, parseCssColor } from "./theme";

type WasmFunction = (...args: number[]) => number;

test("vendored libghostty-vt stays pinned and exposes the C ABI", async () => {
  const wasm = readFileSync(new URL("./vendor/ghostty-vt.wasm", import.meta.url));
  const pinned = readFileSync(new URL("./VERSION", import.meta.url), "utf8").trim();
  assert.ok(wasm.byteLength < 750_000);

  const instantiated = await WebAssembly.instantiate(wasm, { env: { log: () => undefined } });
  const instance = instantiated.instance;
  const memory = instance.exports.memory as WebAssembly.Memory;
  const call = (name: string, ...args: number[]) =>
    (instance.exports[name] as WasmFunction)(...args);
  const out = call("ghostty_wasm_alloc_u8_array", 8);
  assert.equal(call("ghostty_build_info", 10, out), 0);
  const view = new DataView(memory.buffer, out, 8);
  const embeddedRevision = new TextDecoder().decode(
    new Uint8Array(memory.buffer, view.getUint32(0, true), view.getUint32(4, true)),
  );
  call("ghostty_wasm_free_u8_array", out, 8);
  assert.equal(embeddedRevision, pinned);
});

test("GhosttyRuntime loads wasm and accepts VT output through the C ABI", async () => {
  const runtime = await GhosttyRuntime.load();
  const optionsSize = runtime.layout("GhosttyTerminalOptions").size;
  const options = runtime.alloc(optionsSize);
  runtime.setField(options, "GhosttyTerminalOptions", "cols", 40);
  runtime.setField(options, "GhosttyTerminalOptions", "rows", 8);
  runtime.setField(options, "GhosttyTerminalOptions", "max_scrollback", 100);
  const terminalSlot = runtime.allocOpaque();
  assert.equal(runtime.call("ghostty_terminal_new", 0, terminalSlot, options), 0);
  runtime.free(options, optionsSize);
  const terminal = runtime.readPointer(terminalSlot);
  const input = new TextEncoder().encode("Hi\x1b[31m!\x1b[0m\r\nready");
  const pointer = runtime.alloc(input.length);
  runtime.bytes(pointer, input.length).set(input);
  runtime.call("ghostty_terminal_vt_write", terminal, pointer, input.length);
  runtime.free(pointer, input.length);
  runtime.call("ghostty_terminal_free", terminal);
  runtime.freeOpaque(terminalSlot);
});

test("theme color parsing accepts hex and rgb tokens", () => {
  assert.equal(parseCssColor("#0a84ff", 0), 0x0a84ff);
  assert.equal(parseCssColor("rgb(10, 132, 255)", 0), 0x0a84ff);
  assert.equal(parseCssColor("not-a-color", 0x112233), 0x112233);
});

test("theme conversion preserves the ANSI palette and fills all 256 entries", () => {
  const theme = ghosttyThemeFromCss({
    foreground: "#eeeeee",
    background: "#111111",
    cursor: "#abcdef",
    selectionBackground: "rgb(10 20 30 / 0.3)",
    black: "#010101",
    red: "#020202",
    green: "#030303",
    yellow: "#040404",
    blue: "#050505",
    magenta: "#060606",
    cyan: "#070707",
    white: "#080808",
    brightBlack: "#090909",
    brightRed: "#0a0a0a",
    brightGreen: "#0b0b0b",
    brightYellow: "#0c0c0c",
    brightBlue: "#0d0d0d",
    brightMagenta: "#0e0e0e",
    brightCyan: "#0f0f0f",
    brightWhite: "#101010",
  });
  assert.equal(theme.palette.length, 256);
  assert.deepEqual(theme.palette[1], { r: 2, g: 2, b: 2 });
  assert.deepEqual(theme.palette[16], { r: 0, g: 0, b: 0 });
  assert.deepEqual(theme.palette[255], { r: 238, g: 238, b: 238 });
});

test("GhosttyRuntime caches WASM memory views and re-syncs after memory.grow", async () => {
  const runtime = await GhosttyRuntime.load();
  const initialBytes = runtime.memoryBytes();
  const initialView = runtime.memoryView();
  assert.equal(runtime.memoryBytes(), initialBytes);
  assert.equal(runtime.memoryView(), initialView);
  assert.equal(initialBytes.buffer, runtime.memory.buffer);
  assert.equal(initialView.buffer, runtime.memory.buffer);

  runtime.memory.grow(1);
  const grownBytes = runtime.memoryBytes();
  const grownView = runtime.memoryView();
  assert.notEqual(grownBytes, initialBytes);
  assert.notEqual(grownView, initialView);
  assert.equal(grownBytes.buffer, runtime.memory.buffer);
  assert.equal(grownView.buffer, runtime.memory.buffer);
});
