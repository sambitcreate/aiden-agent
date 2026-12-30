import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { AlertDialog, Dialog } from "./ui-overlays";
import { Input } from "./ui-core";

afterEach(cleanup);

test("Dialog renders confirmDisabledReason in the footer and merges its id into aria-describedby", () => {
  render(
    <Dialog
      open
      onOpenChange={() => {}}
      title="Add hook"
      description={<span id="extra-desc">Extra context</span>}
      confirmLabel="Add hook"
      confirmDisabled
      confirmDisabledReason="Fix the timeout value to add this hook."
      confirmDescribedBy="extra-desc"
      onConfirm={() => {}}
    >
      <div>Body</div>
    </Dialog>,
  );

  const button = screen.getByRole("button", { name: "Add hook" });
  assert.equal(button.hasAttribute("disabled"), true);
  const reason = screen.getByText("Fix the timeout value to add this hook.");
  assert.ok(reason.id, "disabled reason has a generated id");
  const describedBy = (button.getAttribute("aria-describedby") ?? "").split(/\s+/u);
  assert.ok(describedBy.includes("extra-desc"), "preserves explicit confirmDescribedBy");
  assert.ok(describedBy.includes(reason.id), "links confirmDisabledReason via aria-describedby");
});

test("Dialog keeps the modal open, clears pending state, and shows role=alert when async onConfirm rejects", async () => {
  let rejectConfirm!: (error: Error) => void;
  let openState = true;
  let attempts = 0;

  function Harness() {
    const [open, setOpen] = React.useState(true);
    return (
      <Dialog
        open={open}
        onOpenChange={(next) => {
          openState = next;
          setOpen(next);
        }}
        title="Save skill"
        confirmLabel="Save"
        onConfirm={() => {
          attempts += 1;
          if (attempts === 1) {
            return new Promise<void>((_, reject) => {
              rejectConfirm = reject;
            });
          }
          setOpen(false);
          return Promise.resolve();
        }}
      >
        <div>Editor</div>
      </Dialog>
    );
  }

  render(<Harness />);
  const dialog = screen.getByRole("dialog", { name: "Save skill" });
  const save = screen.getByRole("button", { name: "Save" });
  const cancel = screen.getByRole("button", { name: "Cancel" });

  fireEvent.click(save);
  assert.equal(dialog.getAttribute("aria-busy"), "true");
  assert.equal(save.hasAttribute("disabled"), true);
  assert.equal(cancel.hasAttribute("disabled"), true);

  // Escape while pending does not close the dialog.
  fireEvent.keyDown(dialog, { key: "Escape" });
  assert.equal(openState, true);

  rejectConfirm(new Error("Disk full"));

  const alert = await screen.findByRole("alert");
  assert.equal(alert.textContent, "Disk full");
  assert.equal(openState, true);
  assert.equal(dialog.getAttribute("aria-busy"), null);
  assert.equal(save.hasAttribute("disabled"), false);
  assert.equal(cancel.hasAttribute("disabled"), false);

  // Retrying clears the error and succeeds.
  fireEvent.click(save);
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
});

test("Dialog submitOnEnter catches async rejection and respects IME composition", async () => {
  let calls = 0;
  render(
    <Dialog
      open
      onOpenChange={() => {}}
      title="Rename"
      confirmLabel="Save"
      submitOnEnter
      onConfirm={async () => {
        calls += 1;
        throw new Error("Permission denied");
      }}
    >
      <Input aria-label="Name" defaultValue="alpha" />
    </Dialog>,
  );

  const input = screen.getByRole("textbox", { name: "Name" });
  // Composing Enter must not submit.
  fireEvent.keyDown(input, { key: "Enter", isComposing: true });
  assert.equal(calls, 0);

  fireEvent.keyDown(input, { key: "Enter" });
  const alert = await screen.findByRole("alert");
  assert.equal(alert.textContent, "Permission denied");
  assert.equal(calls, 1);
  assert.ok(screen.getByRole("dialog", { name: "Rename" }));
});

test("AlertDialog keeps async confirmations open while settling, shows role=alert on rejection, and closes on resolve", async () => {
  let settle!: { resolve: () => void; reject: (error: Error) => void };
  let attempt = 0;

  function Harness() {
    const [open, setOpen] = React.useState(true);
    return (
      <AlertDialog
        open={open}
        onOpenChange={setOpen}
        title="Delete item?"
        description="This cannot be undone."
        confirmLabel="Delete"
        confirmVariant="destructive"
        onConfirm={() => {
          attempt += 1;
          return new Promise<void>((resolve, reject) => {
            settle = { resolve, reject };
          });
        }}
      />
    );
  }

  render(<Harness />);
  const dialog = screen.getByRole("alertdialog", { name: "Delete item?" });
  const confirm = screen.getByRole("button", { name: "Delete" });
  const cancel = screen.getByRole("button", { name: "Cancel" });

  fireEvent.click(confirm);
  // Stays open while async promise is pending and blocks dismissal.
  assert.ok(screen.getByRole("alertdialog", { name: "Delete item?" }));
  assert.equal(dialog.getAttribute("aria-busy"), "true");
  assert.equal(confirm.hasAttribute("disabled"), true);
  assert.equal(cancel.hasAttribute("disabled"), true);

  settle.reject(new Error("Storage locked"));
  const alert = await screen.findByRole("alert");
  assert.equal(alert.textContent, "Storage locked");
  assert.equal(dialog.getAttribute("aria-busy"), "false");
  assert.equal(confirm.hasAttribute("disabled"), false);
  assert.equal(cancel.hasAttribute("disabled"), false);

  // Retry and resolve closes the AlertDialog.
  fireEvent.click(confirm);
  assert.equal(attempt, 2);
  settle.resolve();
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
});

test("AlertDialog closes immediately for synchronous confirmations unless keepOpenOnConfirm is set", () => {
  let syncCalls = 0;
  function SyncHarness({ keepOpenOnConfirm = false }: { keepOpenOnConfirm?: boolean }) {
    const [open, setOpen] = React.useState(true);
    return (
      <AlertDialog
        open={open}
        onOpenChange={setOpen}
        title="Sync confirm"
        confirmLabel="Continue"
        keepOpenOnConfirm={keepOpenOnConfirm}
        onConfirm={() => {
          syncCalls += 1;
        }}
      />
    );
  }

  const first = render(<SyncHarness />);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  assert.equal(syncCalls, 1);
  assert.equal(screen.queryByRole("alertdialog"), null);
  first.unmount();

  render(<SyncHarness keepOpenOnConfirm />);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  assert.equal(syncCalls, 2);
  assert.ok(screen.getByRole("alertdialog", { name: "Sync confirm" }));
});
