import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test, { afterEach } from "node:test";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { defaultTtsSettings, TTS_LIMITS, type TtsSettingsV1 } from "../../shared/tts.js";
import type { TtsSettingsViewProps } from "./tts-settings.js";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { clearGeneratedAudio, TtsSettingsView } = await import("./tts-settings.js");

const noop = () => undefined;

afterEach(cleanup);

function props(extra: Partial<TtsSettingsViewProps> = {}): TtsSettingsViewProps {
  return {
    snapshot: {
      settings: { ...defaultTtsSettings(), enabled: true },
      settingsRevision: "rev-1",
      credentialReady: true,
      credentialSourceLabel: "Saved Google key",
    },
    loadError: false,
    voices: [],
    saving: false,
    dedicatedKey: "",
    deliveryNote: "",
    previewActive: false,
    previewError: null,
    onRetry: noop,
    onPatch: noop,
    onDedicatedKeyChange: noop,
    onSaveDedicatedKey: noop,
    onClearDedicatedKey: noop,
    onPreview: noop,
    onStopPreview: noop,
    onDeliveryNoteChange: noop,
    onClearCache: noop,
    ...extra,
  };
}

function withSettings(update: Partial<TtsSettingsV1>): Partial<TtsSettingsViewProps> {
  const base = props().snapshot!;
  return { snapshot: { ...base, settings: { ...base.settings, ...update } } };
}

type Element = React.ReactElement<Record<string, unknown> & { children?: React.ReactNode }>;

/** Walk the view's element tree (without rendering child components) to reach real handlers. */
function findAll(node: React.ReactNode, match: (element: Element) => boolean): Element[] {
  const found: Element[] = [];
  const visit = (current: React.ReactNode) => {
    if (Array.isArray(current)) {
      current.forEach(visit);
      return;
    }
    if (!React.isValidElement(current)) return;
    const element = current as Element;
    if (match(element)) found.push(element);
    visit(element.props.children);
  };
  visit(node);
  return found;
}

function textOf(node: React.ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (React.isValidElement(node)) {
    return textOf((node as Element).props.children);
  }
  return "";
}

function button(tree: React.ReactNode, label: string): Element {
  const [match] = findAll(
    tree,
    (element) =>
      typeof element.props.onClick === "function" && textOf(element.props.children) === label,
  );
  assert.ok(match, `button ${label}`);
  return match;
}

function byAriaLabel(tree: React.ReactNode, label: string): Element {
  const [match] = findAll(tree, (element) => element.props["aria-label"] === label);
  assert.ok(match, `element ${label}`);
  return match;
}

test("the preview button drives the player controller and flips to Stop while active", () => {
  const calls: string[] = [];
  const handlers = {
    onPreview: () => calls.push("preview"),
    onStopPreview: () => calls.push("stop"),
  };
  const idle = TtsSettingsView(props(handlers));
  const previewButton = button(idle, "Preview sample");
  assert.equal(previewButton.props.disabled, false);
  (previewButton.props.onClick as () => void)();

  const active = TtsSettingsView(props({ ...handlers, previewActive: true }));
  (button(active, "Stop preview").props.onClick as () => void)();
  assert.deepEqual(calls, ["preview", "stop"]);
  assert.match(renderToStaticMarkup(active), />Stop preview</u);
});

test("preview is unavailable until Read aloud is enabled and connected, but Stop always works", () => {
  const disabled = TtsSettingsView(props(withSettings({ enabled: false })));
  assert.equal(button(disabled, "Preview sample").props.disabled, true);
  const disconnected = TtsSettingsView(
    props({
      snapshot: { ...props().snapshot!, credentialReady: false },
    }),
  );
  assert.equal(button(disconnected, "Preview sample").props.disabled, true);
  assert.match(renderToStaticMarkup(disconnected), /Needs setup/u);
  const activeWhileSaving = TtsSettingsView(
    props({
      ...withSettings({ enabled: false }),
      saving: true,
      previewActive: true,
    }),
  );
  assert.equal(button(activeWhileSaving, "Stop preview").props.disabled, false);
});

test("the delivery note is bounded and saves on blur only when it changed", () => {
  const patches: unknown[] = [];
  const typed: string[] = [];
  const base = {
    ...withSettings({ delivery: { preset: "calm", note: "slow" } }),
    onPatch: (update: unknown) => patches.push(update),
    onDeliveryNoteChange: (value: string) => typed.push(value),
  };
  const unchanged = byAriaLabel(
    TtsSettingsView(props({ ...base, deliveryNote: "slow" })),
    "Optional delivery note",
  );
  assert.equal(unchanged.props.maxLength, TTS_LIMITS.deliveryNoteMaxChars);
  (unchanged.props.onBlur as () => void)();
  assert.deepEqual(patches, []);

  (unchanged.props.onChange as (event: { target: { value: string } }) => void)({
    target: { value: "slower" },
  });
  assert.deepEqual(typed, ["slower"]);

  const edited = byAriaLabel(
    TtsSettingsView(props({ ...base, deliveryNote: "slower" })),
    "Optional delivery note",
  );
  (edited.props.onBlur as () => void)();
  assert.deepEqual(patches, [{ delivery: { preset: "calm", note: "slower" } }]);
});

test("settings render shared accessible controls, not native selects or page headings", () => {
  const html = renderToStaticMarkup(
    TtsSettingsView(props(withSettings({ credentialSource: "dedicated" }))),
  );
  assert.doesNotMatch(html, /<h1/u);
  // Only the shared Select's hidden form mirror may be a native <select>.
  assert.doesNotMatch(html, /<select(?![^>]*aria-hidden="true")/u);
  for (const label of [
    "Speech model",
    "Google API key source",
    "Read aloud voice",
    "Delivery style",
  ]) {
    assert.match(html, new RegExp(`role="combobox"[^>]*aria-label="${label}"`, "u"));
  }
  assert.match(html, /type="password"[^>]*aria-label="Dedicated Google API key"/u);
  const savedKey = renderToStaticMarkup(TtsSettingsView(props()));
  assert.doesNotMatch(savedKey, /aria-label="Dedicated Google API key"/u);
});

test("the page reads as three groups, in order", () => {
  const html = renderToStaticMarkup(TtsSettingsView(props()));
  const positions = ["Setup", "Voice and delivery", "Privacy and storage"].map((title) =>
    html.indexOf(`>${title}<`),
  );
  assert.ok(
    positions.every((position) => position >= 0),
    `missing a group: ${positions.join(", ")}`,
  );
  assert.deepEqual(
    [...positions].sort((a, b) => a - b),
    positions,
  );
});

test("preview failures surface as an alert, and a load failure offers retry", () => {
  const html = renderToStaticMarkup(
    TtsSettingsView(props({ previewError: { message: "Voice unavailable." } })),
  );
  assert.match(html, /role="alert"[^>]*>Voice unavailable\./u);

  let retried = 0;
  const failed = TtsSettingsView(
    props({
      snapshot: null,
      loadError: true,
      onRetry: () => {
        retried += 1;
      },
    }),
  );
  assert.match(renderToStaticMarkup(failed), /could not be loaded/u);
  (button(failed, "Try again").props.onClick as () => void)();
  assert.equal(retried, 1);
  assert.doesNotMatch(
    renderToStaticMarkup(TtsSettingsView(props({ snapshot: null }))),
    /Try again/u,
  );
});

test("clearing generated audio stops preview first and reports failure", async () => {
  const events: string[] = [];
  await clearGeneratedAudio({
    stopPreview: () => events.push("stop"),
    clearCache: async () => {
      events.push("clear");
    },
    notify: (message) => events.push(message),
  });
  assert.deepEqual(events, ["stop", "clear", "Generated audio cleared."]);

  const failures: string[] = [];
  await clearGeneratedAudio({
    stopPreview: noop,
    clearCache: () => Promise.reject(new Error("ipc down")),
    notify: (message) => failures.push(message),
  });
  assert.deepEqual(failures, ["Could not clear generated audio."]);
});

test("each setup and reading switch is named by its row and saves its own setting", () => {
  const patches: unknown[] = [];
  render(<TtsSettingsView {...props({ onPatch: (patch) => void patches.push(patch) })} />);
  fireEvent.click(screen.getByText("No note · Inline code on · Code blocks off"));
  fireEvent.click(screen.getByRole("switch", { name: "Read aloud" }));
  fireEvent.click(screen.getByRole("switch", { name: "Read inline code" }));
  fireEvent.click(screen.getByRole("switch", { name: "Read fenced code blocks" }));
  const reading = defaultTtsSettings().reading;
  assert.deepEqual(patches, [
    { enabled: false },
    { reading: { ...reading, inlineCode: !reading.inlineCode } },
    { reading: { ...reading, fencedCode: !reading.fencedCode } },
  ]);
});

test("when Read aloud is disabled, secondary controls fold while Cloud processing and Clear generated audio stay visible", () => {
  render(<TtsSettingsView {...props(withSettings({ enabled: false }))} />);
  screen.getByRole("switch", { name: "Read aloud" });
  screen.getByText(/Connected · Saved Google key/u);
  screen.getByText(/Read aloud sends the selected response text to Google/u);
  screen.getByRole("button", { name: "Clear generated audio" });

  const optionsTrigger = screen.getByRole("button", { name: /^Voice and model options/u });
  assert.equal(optionsTrigger.getAttribute("aria-expanded"), "false");
  screen.getByText(/Saved Google key · Gemini 3\.8 Flash TTS · Default \(Kore\) · Neutral/u);
});

test("when Read aloud is off and setup is needed, the key source stays outside the fold", () => {
  const disabled = withSettings({ enabled: false });
  render(
    <TtsSettingsView
      {...props({
        ...disabled,
        snapshot: {
          ...disabled.snapshot!,
          credentialReady: false,
          credentialSourceLabel: "",
        },
      })}
    />,
  );
  const source = screen.getByRole("combobox", { name: "Google API key source" });
  const optionsTrigger = screen.getByRole("button", { name: /^Voice and model options/u });
  const disclosure = optionsTrigger.closest("[data-state]") as HTMLElement | null;
  assert.ok(disclosure);
  assert.equal(optionsTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(disclosure.contains(source), false);
  screen.getByText(/Needs setup/u);
  screen.getByText(/Saved Google key · Gemini 3\.8 Flash TTS · Default \(Kore\) · Neutral/u);
});

test("a preview error stays outside the collapsed Voice and model options fold", () => {
  render(
    <TtsSettingsView
      {...props({
        ...withSettings({ enabled: false }),
        previewError: { message: "Voice unavailable." },
      })}
    />,
  );
  const alert = screen.getByRole("alert");
  const disclosure = screen
    .getByRole("button", { name: /^Voice and model options/u })
    .closest("[data-state]") as HTMLElement | null;
  assert.ok(disclosure);
  assert.equal(disclosure.contains(alert), false);
  assert.match(alert.textContent ?? "", /Voice unavailable\./u);
});

test("when Read aloud is enabled, Delivery & code reading folds behind a live summary and Speech model exposes an InfoHint", async () => {
  render(<TtsSettingsView {...props()} />);
  screen.getByText("No note · Inline code on · Code blocks off");
  const deliveryTrigger = screen.getByRole("button", { name: /^Delivery & code reading/u });
  assert.equal(deliveryTrigger.getAttribute("aria-expanded"), "false");

  const hint = screen.getByRole("button", { name: "About speech model" });
  fireEvent.click(hint);
  const tooltip = await screen.findByRole("tooltip");
  assert.match(tooltip.textContent ?? "", /Flash-Lite/u);
});
