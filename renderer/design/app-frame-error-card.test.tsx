// The error card of a live app frame (design mode v2 Phase 4b, S158, S160):
// what each kind says, which actions it offers, and that the page's words
// render as text.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { AppFrameErrorCard, type AppFrameErrorCardProps } from "./app-frame-error-card";

afterEach(cleanup);

function card(props: Partial<AppFrameErrorCardProps> & Pick<AppFrameErrorCardProps, "error">) {
  const pressed: string[] = [];
  render(
    <AppFrameErrorCard
      onFix={() => pressed.push("fix")}
      onCopy={() => pressed.push("copy")}
      onShowPage={() => pressed.push("show")}
      onReload={() => pressed.push("reload")}
      onRetry={() => pressed.push("retry")}
      {...props}
    />,
  );
  return pressed;
}

const buttons = () => screen.getAllByRole("button").map((button) => button.textContent);

test("a page error is a group named by its heading, with the message, +N more, the source and who reported it", () => {
  const pressed = card({
    error: {
      origin: "page",
      kind: "error",
      message: "Cannot read properties of undefined",
      more: 2,
    },
    source: { state: "found", text: "src/Probe.tsx:12" },
  });
  const group = screen.getByRole("group", { name: "Error in this page" });
  assert.ok(within(group).getByText("Cannot read properties of undefined"));
  assert.ok(within(group).getByText("+2 more"));
  assert.ok(within(group).getByText("src/Probe.tsx:12"));
  assert.ok(within(group).getByText("Reported by the page."));
  assert.deepEqual(buttons(), ["Fix with Aiden", "Copy", "Show page"]);
  for (const name of ["Fix with Aiden", "Copy", "Show page"])
    fireEvent.click(screen.getByRole("button", { name }));
  assert.deepEqual(pressed, ["fix", "copy", "show"]);
});

test("a page error whose source main didn't find says so, and one still resolving says nothing", () => {
  card({
    error: { origin: "page", kind: "error", message: "Boom", more: 0 },
    source: { state: "missing" },
  });
  assert.ok(screen.getByText("Source not found in the app's files."));
  assert.equal(screen.queryByText("+0 more"), null);
  cleanup();
  card({
    error: { origin: "page", kind: "error", message: "Boom", more: 0 },
    source: { state: "pending" },
  });
  assert.equal(screen.queryByText("Source not found in the app's files."), null);
});

test("a load error offers Reload and Show page, with no source line", () => {
  const pressed = card({
    error: { origin: "load", message: "The app's server refused the connection." },
  });
  assert.ok(screen.getByRole("group", { name: "The page didn't load" }));
  assert.ok(screen.getByText("The app's server refused the connection."));
  assert.deepEqual(buttons(), ["Fix with Aiden", "Copy", "Reload", "Show page"]);
  assert.equal(screen.queryByText("Reported by the page."), null);
  fireEvent.click(screen.getByRole("button", { name: "Reload" }));
  assert.deepEqual(pressed, ["reload"]);
});

test("a server error shows the last output in a labelled region and offers Retry, not Show page", () => {
  card({
    error: {
      origin: "server",
      message: "The app's dev server stopped (exit code 1).",
      exitCode: 1,
    },
    logs: { state: "lines", lines: ["VITE v6 ready", "Error: EADDRINUSE"] },
  });
  assert.ok(screen.getByRole("group", { name: "The app's dev server stopped" }));
  const region = screen.getByRole("region", { name: "Last output" });
  assert.deepEqual(
    Array.from(region.children).map((line) => line.textContent),
    ["VITE v6 ready", "Error: EADDRINUSE"],
  );
  assert.equal(region.getAttribute("tabindex"), "0", "the output scrolls with the keyboard");
  assert.deepEqual(buttons(), ["Fix with Aiden", "Copy", "Retry"]);
});

test("an attached server's card says Aiden can't see its output", () => {
  card({
    error: { origin: "server", message: "The app's dev server stopped." },
    logs: { state: "unseen" },
  });
  assert.ok(screen.getByText("Aiden can't see this server's output."));
  assert.equal(screen.queryByRole("region", { name: "Last output" }), null);
});

test("the message holding </script> and a bidi override renders as text", () => {
  const message = "</script><img src=x onerror=alert(1)> ‮gnp.exe";
  card({ error: { origin: "page", kind: "error", message, more: 0 } });
  assert.ok(screen.getByText(message));
  assert.equal(document.querySelector("img"), null);
  assert.equal(document.querySelector("script"), null);
});

test("a long message is clamped with Show all, which shows it whole", () => {
  card({ error: { origin: "page", kind: "error", message: "x ".repeat(300).trim(), more: 0 } });
  const text = screen.getByText("x ".repeat(300).trim());
  assert.equal(text.hasAttribute("data-clamped"), true);
  const toggle = screen.getByRole("button", { name: "Show all" });
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  fireEvent.click(toggle);
  assert.equal(text.hasAttribute("data-clamped"), false);
  assert.equal(
    screen.getByRole("button", { name: "Show less" }).getAttribute("aria-expanded"),
    "true",
  );
});

test("a different long message in the same card starts clamped again", () => {
  const first = "a ".repeat(300).trim();
  const second = "b ".repeat(300).trim();
  const view = render(
    <AppFrameErrorCard
      error={{ origin: "page", kind: "error", message: first, more: 0 }}
      onFix={() => undefined}
      onCopy={() => undefined}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Show all" }));
  view.rerender(
    <AppFrameErrorCard
      error={{ origin: "load", message: second }}
      onFix={() => undefined}
      onCopy={() => undefined}
    />,
  );
  assert.equal(screen.getByText(second).hasAttribute("data-clamped"), true);
  assert.ok(screen.getByRole("button", { name: "Show all" }));
});
