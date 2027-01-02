import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  Badge,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Command,
  CommandInput,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Field,
  FieldRowButton,
  FieldSet,
  Input,
  Label,
  RadioChoiceCard,
  RadioGroup,
  Select,
  SelectTrigger,
  SelectValue,
  Separator,
  Status,
  Switch,
  Text,
  Textarea,
  Tooltip,
  TooltipProvider,
} from "./ui";
import { ListSearchField } from "./list-search-field";
import { InfoHint } from "./ui-info-hint";
import {
  Checkbox,
  DataTable,
  Disclosure,
  Kbd,
  Progress,
  Segmented,
  Slider,
  Stat,
  Tabs,
} from "./ui-primitives";

afterEach(() => cleanup());

function Controlled<T>({
  initial,
  children,
}: {
  initial: T;
  children: (value: T, set: (next: T) => void) => React.ReactNode;
}) {
  const [value, setValue] = React.useState(initial);
  return <>{children(value, setValue)}</>;
}

test("Segmented is a labelled single-choice group that follows arrow keys", async () => {
  const changes: string[] = [];
  render(
    <Controlled initial="all">
      {(value, set) => (
        <Segmented
          aria-label="Filter tasks"
          value={value}
          onValueChange={(next) => {
            changes.push(next);
            set(next);
          }}
          options={[
            { value: "all", label: "All" },
            { value: "active", label: "Active" },
            { value: "paused", label: "Paused" },
          ]}
        />
      )}
    </Controlled>,
  );
  const group = screen.getByRole("radiogroup", { name: "Filter tasks" });
  assert.ok(group);
  const all = screen.getByRole("radio", { name: "All" });
  assert.equal(all.getAttribute("aria-checked"), "true");
  act(() => all.focus());
  fireEvent.keyDown(all, { key: "ArrowRight" });
  await waitFor(() =>
    assert.ok(
      document.activeElement === screen.getByRole("radio", { name: "Active" }),
      "focus moves to Active",
    ),
  );
  fireEvent.click(screen.getByRole("radio", { name: "Paused" }));
  assert.equal(changes[changes.length - 1], "paused");
  assert.equal(screen.getByRole("radio", { name: "Paused" }).getAttribute("aria-checked"), "true");
});

test("Tabs exposes the selected tab and supports Home and End", async () => {
  render(
    <Controlled initial="a">
      {(value, set) => (
        <Tabs
          aria-label="Sections"
          value={value}
          onValueChange={set}
          items={[
            { value: "a", label: "Alpha" },
            { value: "b", label: "Beta" },
            { value: "c", label: "Gamma" },
          ]}
        />
      )}
    </Controlled>,
  );
  const alpha = screen.getByRole("tab", { name: "Alpha" });
  assert.equal(alpha.getAttribute("aria-selected"), "true");
  act(() => alpha.focus());
  fireEvent.keyDown(alpha, { key: "End" });
  await waitFor(() =>
    assert.ok(
      document.activeElement === screen.getByRole("tab", { name: "Gamma" }),
      "End focuses the last tab",
    ),
  );
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Beta" }), { button: 0 });
  fireEvent.click(screen.getByRole("tab", { name: "Beta" }));
  assert.equal(screen.getByRole("tab", { name: "Beta" }).getAttribute("aria-selected"), "true");
});

test("Checkbox toggles by click and is named by its label", () => {
  render(
    <Controlled initial={false}>
      {(value, set) => <Checkbox checked={value} onCheckedChange={set} label="Bill annually" />}
    </Controlled>,
  );
  const box = screen.getByRole("checkbox", { name: "Bill annually" });
  assert.equal(box.getAttribute("aria-checked"), "false");
  fireEvent.click(box);
  assert.equal(box.getAttribute("aria-checked"), "true");
});

test("Slider moves by its step from the keyboard and shows its value", () => {
  render(
    <Controlled initial={3}>
      {(value, set) => (
        <Slider
          label="Rows"
          value={value}
          min={1}
          max={5}
          step={1}
          onValueChange={set}
          valueLabel={`${value} rows`}
        />
      )}
    </Controlled>,
  );
  const thumb = screen.getByRole("slider", { name: "Rows" });
  assert.equal(thumb.getAttribute("aria-valuenow"), "3");
  fireEvent.keyDown(thumb, { key: "ArrowRight" });
  assert.equal(thumb.getAttribute("aria-valuenow"), "4");
  assert.ok(screen.getByText("4 rows"));
});

test("Progress is a named progressbar with its value, or indeterminate", () => {
  const view = render(<Progress label="Update download progress" value={42} />);
  const bar = screen.getByRole("progressbar", { name: "Update download progress" });
  assert.equal(bar.getAttribute("aria-valuenow"), "42");
  assert.equal(bar.getAttribute("aria-valuemax"), "100");
  const indicator = bar.firstElementChild as HTMLElement | null;
  assert.equal(indicator?.style.transform, "scaleX(0.42)");
  assert.equal(indicator?.style.width, "");
  view.rerender(<Progress label="Working" indeterminate />);
  assert.equal(
    screen.getByRole("progressbar", { name: "Working" }).hasAttribute("aria-valuenow"),
    false,
  );
});

test("Disclosure toggles its content and reports its state", () => {
  render(<Disclosure title="Show the code">secret body</Disclosure>);
  const trigger = screen.getByRole("button", { name: "Show the code" });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText("secret body"), null);
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.ok(screen.getByText("secret body"));
});

test("Collapsible reports toggles to its controller and follows controlled open", () => {
  const changes: boolean[] = [];
  const onOpenChange = (next: boolean) => changes.push(next);
  const tree = (open: boolean) => (
    <Collapsible open={open} onOpenChange={onOpenChange}>
      <CollapsibleTrigger asChild>
        <button type="button">Show more</button>
      </CollapsibleTrigger>
      <CollapsibleContent>
        <p>More details</p>
      </CollapsibleContent>
    </Collapsible>
  );
  const view = render(tree(false));
  const trigger = screen.getByRole("button", { name: "Show more" });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText("More details"), null);
  fireEvent.click(trigger);
  assert.deepEqual(changes, [true]);
  assert.equal(
    screen.queryByText("More details"),
    null,
    "stays closed until the controller updates open",
  );

  view.rerender(tree(true));
  const openTrigger = screen.getByRole("button", { name: "Show more" });
  assert.equal(openTrigger.getAttribute("aria-expanded"), "true");
  assert.ok(screen.getByText("More details"));
  fireEvent.click(openTrigger);
  assert.deepEqual(changes, [true, false]);
});

test("DataTable renders column headers and rows as a real table", () => {
  render(
    <DataTable
      caption="Revenue by region"
      columns={[
        { key: "region", label: "Region" },
        { key: "revenue", label: "Revenue", align: "end" },
      ]}
      rows={[
        { region: "EMEA", revenue: "$2,400" },
        { region: "AMER", revenue: "$3,100" },
      ]}
    />,
  );
  const table = screen.getByRole("table", { name: "Revenue by region" });
  assert.ok(table);
  assert.deepEqual(
    screen.getAllByRole("columnheader").map((cell) => cell.textContent),
    ["Region", "Revenue"],
  );
  assert.equal(screen.getAllByRole("row").length, 3);
});

test("Stat and Kbd present their content accessibly", () => {
  render(
    <>
      <Stat label="Total" value="$6,930" trend={0.12} caption="vs Q2" />
      <Kbd>⌘K</Kbd>
    </>,
  );
  assert.ok(screen.getByText("$6,930"));
  assert.ok(screen.getByText("Total"));
  assert.ok(screen.getByText(/12%/u));
  assert.equal(screen.getByText("⌘K").tagName, "KBD");
});

test("shared UI primitives attach direct React 19 refs and compose Radix asChild triggers", async () => {
  const buttonRef = React.createRef<HTMLButtonElement>();
  const linkRef = React.createRef<HTMLAnchorElement>();
  const menuTriggerRef = React.createRef<HTMLButtonElement>();
  const inputRef = React.createRef<HTMLInputElement>();
  const textareaRef = React.createRef<HTMLTextAreaElement>();
  const separatorRef = React.createRef<HTMLDivElement>();
  const labelRef = React.createRef<HTMLLabelElement>();
  const switchRef = React.createRef<HTMLButtonElement>();
  const selectTriggerRef = React.createRef<HTMLButtonElement>();
  const commandInputRef = React.createRef<HTMLInputElement>();
  let picked = false;

  render(
    <div>
      <Button ref={buttonRef}>Plain action</Button>
      <Button asChild>
        <a ref={linkRef} href="#target">
          Slotted link
        </a>
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button ref={menuTriggerRef}>Menu trigger</Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuItem
            onSelect={() => {
              picked = true;
            }}
          >
            First item
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <Label ref={labelRef} htmlFor="name-field">
        Name
      </Label>
      <Input id="name-field" ref={inputRef} defaultValue="Ada" />
      <Textarea ref={textareaRef} aria-label="Notes" defaultValue="Hello" />
      <Separator ref={separatorRef} />
      <Switch ref={switchRef} aria-label="Notifications" />
      <Select defaultValue="one">
        <SelectTrigger ref={selectTriggerRef} aria-label="Choice">
          <SelectValue />
        </SelectTrigger>
      </Select>
      <Command>
        <CommandInput ref={commandInputRef} placeholder="Search commands" />
      </Command>
    </div>,
  );

  assert.equal(buttonRef.current, screen.getByRole("button", { name: "Plain action" }));
  assert.equal(linkRef.current, screen.getByRole("link", { name: "Slotted link" }));
  assert.equal(linkRef.current?.getAttribute("data-slot"), "button");
  const trigger = screen.getByRole("button", { name: "Menu trigger" });
  assert.equal(menuTriggerRef.current, trigger);
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  const item = await screen.findByRole("menuitem", { name: "First item" });
  fireEvent.click(item);
  assert.equal(picked, true);

  assert.equal(labelRef.current?.tagName, "LABEL");
  assert.equal(inputRef.current, screen.getByLabelText("Name"));
  assert.equal(textareaRef.current, screen.getByLabelText("Notes"));
  assert.equal(separatorRef.current?.getAttribute("data-orientation"), "horizontal");
  assert.equal(switchRef.current, screen.getByRole("switch", { name: "Notifications" }));
  assert.equal(selectTriggerRef.current, screen.getByRole("combobox", { name: "Choice" }));
  assert.equal(commandInputRef.current, screen.getByPlaceholderText("Search commands"));
});

test("RadioChoiceCard selects its RadioGroup option when the card label is clicked and forwards ref", () => {
  const selected: string[] = [];
  const cardRef = React.createRef<HTMLLabelElement>();
  render(
    <Controlled initial="ask">
      {(value, set) => (
        <RadioGroup
          aria-label="Approval mode"
          orientation="vertical"
          value={value}
          onValueChange={(next) => {
            selected.push(next);
            set(next);
          }}
        >
          <RadioChoiceCard
            ref={cardRef}
            value="ask"
            title="Ask first"
            description="Confirm before running commands."
            badge={
              <Badge size="compact" color="blue">
                Default
              </Badge>
            }
          />
          <RadioChoiceCard
            value="auto"
            title="Auto-approve"
            description="Run workspace actions automatically."
          />
        </RadioGroup>
      )}
    </Controlled>,
  );

  assert.equal(cardRef.current?.tagName, "LABEL");
  const radios = screen.getAllByRole("radio");
  assert.equal(radios.length, 2);
  assert.equal(radios[0]?.getAttribute("aria-checked"), "true");
  fireEvent.click(screen.getByText("Auto-approve"));
  assert.equal(selected[selected.length - 1], "auto");
  assert.equal(radios[1]?.getAttribute("aria-checked"), "true");
});

test("FieldRowButton renders a flush clickable row inside FieldSet and fires onClick", () => {
  let clicks = 0;
  render(
    <FieldSet title="Routines">
      <FieldRowButton
        title="Morning digest"
        description="Every weekday at 9:00 AM"
        trailing={
          <Badge size="compact" color="green">
            Active
          </Badge>
        }
        onClick={() => {
          clicks += 1;
        }}
      />
    </FieldSet>,
  );
  const row = screen.getByRole("button", { name: /Morning digest/u });
  assert.equal(row.getAttribute("data-shape"), "flush");
  fireEvent.click(row);
  assert.equal(clicks, 1);
});

test("ListSearchField updates value, clears, and returns focus to the input", () => {
  const inputRef = React.createRef<HTMLInputElement>();
  render(
    <Controlled initial="">
      {(value, set) => (
        <ListSearchField
          noun="skills"
          value={value}
          onChange={set}
          inputRef={inputRef}
          fullWidth
          clearable
          clearLabel="Clear skill search"
        />
      )}
    </Controlled>,
  );
  const input = screen.getByRole("searchbox", { name: "Search skills" }) as HTMLInputElement;
  assert.equal(inputRef.current, input);
  assert.equal(screen.queryByRole("button", { name: "Clear skill search" }), null);
  fireEvent.change(input, { target: { value: "review" } });
  assert.equal(input.value, "review");
  const clearButton = screen.getByRole("button", { name: "Clear skill search" });
  act(() => clearButton.focus());
  assert.equal(document.activeElement, clearButton);
  fireEvent.click(clearButton);
  assert.equal(input.value, "");
  assert.equal(screen.queryByRole("button", { name: "Clear skill search" }), null);
  assert.equal(document.activeElement, input);
});

test("Badge compact size, Status error, Text scale variants, and Tooltip content render cleanly", async () => {
  render(
    <TooltipProvider delayDuration={0}>
      <div>
        <Text as="h2" variant="heading2">
          Section
        </Text>
        <Text as="h3" variant="large-strong">
          Subsection
        </Text>
        <Text variant="mini" color="red">
          Alert
        </Text>
        <Badge size="compact" color="warning">
          Needs you
        </Badge>
        <Status variant="error">Offline</Status>
        <Tooltip content="Shortcut hint">
          <Button size="small">Run</Button>
        </Tooltip>
      </div>
    </TooltipProvider>,
  );
  assert.equal(screen.getByRole("heading", { level: 2, name: "Section" }).tagName, "H2");
  assert.equal(screen.getByRole("heading", { level: 3, name: "Subsection" }).tagName, "H3");
  assert.ok(screen.getByText("Needs you"));
  assert.ok(screen.getByText("Offline"));
  act(() => screen.getByRole("button", { name: "Run" }).focus());
  const tooltip = await screen.findByRole("tooltip");
  assert.equal(tooltip.textContent, "Shortcut hint");
  assert.equal(
    tooltip.closest("[data-slot='tooltip-content']")?.getAttribute("data-slot"),
    "tooltip-content",
  );
});

test("Field wires label, id, and merged description via context for single controls and falls back to div for groups", () => {
  render(
    <div>
      <Field label="Name" description="Shown in your connector list.">
        <Input defaultValue="Umami Analytics" aria-describedby="extra-hint" />
      </Field>
      <span id="extra-hint">Extra hint</span>

      <Field label="Notes" description="Optional details.">
        <Textarea defaultValue="Hello" />
      </Field>

      <Field label="Region" description="Closest cluster.">
        <Select defaultValue="us">
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
        </Select>
      </Field>

      <Field label="Auto-sync" description="Sync on startup.">
        <Switch />
      </Field>

      <Field label="Custom" description="Preserves explicit attributes.">
        <Input id="explicit-id" aria-label="Override name" />
      </Field>

      <Field label="Range" description="Two inputs stay a group.">
        <Input aria-label="Min" />
        <Input aria-label="Max" />
      </Field>
    </div>,
  );

  const nameInput = screen.getByRole("textbox", { name: "Name" });
  assert.equal(nameInput.tagName, "INPUT");
  const nameLabel = document.querySelector(`label[for="${nameInput.id}"]`);
  assert.equal(nameLabel?.textContent, "Name");
  const nameDescribedBy = (nameInput.getAttribute("aria-describedby") ?? "").split(/\s+/u);
  assert.equal(nameDescribedBy.includes("extra-hint"), true);
  assert.ok(
    nameDescribedBy.some(
      (id) => document.getElementById(id)?.textContent === "Shown in your connector list.",
    ),
  );
  assert.equal(
    screen.getByRole("group", { name: "Name" }).getAttribute("aria-describedby"),
    null,
    "a single-control row describes the control, not the group too",
  );

  const notesTextarea = screen.getByRole("textbox", { name: "Notes" });
  assert.equal(notesTextarea.tagName, "TEXTAREA");
  assert.equal(document.querySelector(`label[for="${notesTextarea.id}"]`)?.textContent, "Notes");

  const regionTrigger = screen.getByRole("combobox", { name: "Region" });
  assert.equal(document.querySelector(`label[for="${regionTrigger.id}"]`)?.textContent, "Region");

  const syncSwitch = screen.getByRole("switch", { name: "Auto-sync" });
  assert.equal(document.querySelector(`label[for="${syncSwitch.id}"]`)?.textContent, "Auto-sync");

  const customInput = screen.getByRole("textbox", { name: "Override name" });
  assert.equal(customInput.id, "explicit-id");
  assert.equal(customInput.hasAttribute("aria-labelledby"), false);
  assert.equal(
    document.querySelector('label[for="explicit-id"]'),
    null,
    "an explicit aria-label keeps the Field label as a group label instead of a native label",
  );
  assert.ok(screen.getByRole("group", { name: "Custom" }));

  const rangeGroup = screen.getByRole("group", { name: "Range" });
  assert.equal(rangeGroup.querySelector("label"), null);
  const rangeDescribedBy = rangeGroup.getAttribute("aria-describedby") ?? "";
  assert.equal(document.getElementById(rangeDescribedBy)?.textContent, "Two inputs stay a group.");
  const minInput = screen.getByRole("textbox", { name: "Min" });
  const maxInput = screen.getByRole("textbox", { name: "Max" });
  assert.equal(minInput.id, "");
  assert.equal(maxInput.id, "");
  assert.equal(minInput.getAttribute("aria-describedby"), null);
  assert.equal(maxInput.getAttribute("aria-describedby"), null);
});

test("Field keeps interactive and composite labels as groups without nested labels", () => {
  function WrappedHint() {
    return <InfoHint topic="custom wrapper">Wrapped help</InfoHint>;
  }
  render(
    <div>
      <Field label={<Label htmlFor="state-input">State</Label>}>
        <Input id="state-input" defaultValue="open" />
      </Field>
      <Field
        label={
          <span className="inline-flex items-center gap-1.5">
            Provider API key
            <InfoHint topic="sharing a provider API key">Shared help</InfoHint>
          </span>
        }
      >
        <Input aria-label="Provider API key" />
      </Field>
      <Field
        label={
          <span className="inline-flex items-center gap-1.5">
            Wrapped label
            <WrappedHint />
          </span>
        }
      >
        <Input aria-label="Wrapped input" />
      </Field>
    </div>,
  );

  assert.equal(document.querySelectorAll("label label").length, 0);
  assert.equal(document.querySelectorAll("label > label").length, 0);
  const stateInput = screen.getByRole("textbox", { name: "State" });
  assert.equal(stateInput.id, "state-input");
  assert.equal(stateInput.closest("label"), null);
  assert.equal(document.querySelectorAll("label").length, 1);
  assert.ok(screen.getByRole("button", { name: "About sharing a provider API key" }));
  assert.ok(screen.getByRole("button", { name: "About custom wrapper" }));
  assert.ok(screen.getByRole("textbox", { name: "Provider API key" }));
  assert.ok(screen.getByRole("textbox", { name: "Wrapped input" }));
  for (const field of document.querySelectorAll(".settings-field")) {
    assert.equal(field.querySelector("label label"), null);
  }
});

test("Field static markup labels the group once without treating zero registered controls as single", () => {
  const html = renderToStaticMarkup(
    <Field label="Name" description="Shown in your connector list.">
      <Input />
    </Field>,
  );
  const container = document.createElement("div");
  container.innerHTML = html;
  const group = container.querySelector('[role="group"]')!;
  const labelId = group.getAttribute("aria-labelledby") ?? "";
  const descriptionId = group.getAttribute("aria-describedby") ?? "";
  const labelElement = Array.from(container.querySelectorAll("[id]")).find(
    (element) => element.id === labelId,
  );
  assert.equal(labelElement?.textContent, "Name");
  assert.equal(labelElement?.tagName, "DIV");
  assert.equal(
    Array.from(container.querySelectorAll("[id]")).find((element) => element.id === descriptionId)
      ?.textContent,
    "Shown in your connector list.",
  );
  const input = container.querySelector("input")!;
  assert.equal(input.id, "");
  assert.equal(input.getAttribute("aria-labelledby"), labelId);
  assert.equal(input.getAttribute("aria-describedby"), null);
});

test("Field wires error alerts, merges errorId before descriptionId, and defaults aria-invalid for single controls", () => {
  render(
    <div>
      <Field label="Account ID" description="32 hex characters." error="Must be 32 hex characters.">
        <Input defaultValue="bad" aria-describedby="extra-note" />
      </Field>
      <span id="extra-note">Extra note</span>

      <Field label="Bio" description="Short summary." error="Bio is required.">
        <Textarea defaultValue="" />
      </Field>

      <Field label="Region" description="Closest cluster." error="Pick a supported region.">
        <Select defaultValue="us">
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
        </Select>
      </Field>

      <Field label="Consent" description="Required to continue." error="You must enable consent.">
        <Switch />
      </Field>

      <Field label="Override invalid" error="Still shows alert.">
        <Input aria-invalid={false} />
      </Field>

      <Field label="Bounds" description="Min and max values." error="Max must exceed min.">
        <Input aria-label="Min" />
        <Input aria-label="Max" />
      </Field>
    </div>,
  );

  const accountInput = screen.getByRole("textbox", { name: "Account ID" });
  assert.equal(accountInput.getAttribute("aria-invalid"), "true");
  const accountAlert = screen.getByText("Must be 32 hex characters.");
  assert.equal(accountAlert.getAttribute("role"), "alert");
  assert.ok(accountAlert.id);
  const accountDescribedBy = (accountInput.getAttribute("aria-describedby") ?? "").split(/\s+/u);
  assert.equal(accountDescribedBy[0], accountAlert.id, "errorId comes first in aria-describedby");
  assert.equal(
    document.getElementById(accountDescribedBy[1] ?? "")?.textContent,
    "32 hex characters.",
  );
  assert.equal(accountDescribedBy[2], "extra-note");
  assert.equal(
    screen.getByRole("group", { name: "Account ID" }).getAttribute("aria-describedby"),
    null,
  );

  const bioTextarea = screen.getByRole("textbox", { name: "Bio" });
  assert.equal(bioTextarea.getAttribute("aria-invalid"), "true");
  assert.equal(
    (bioTextarea.getAttribute("aria-describedby") ?? "").split(/\s+/u)[0],
    screen.getByText("Bio is required.").id,
  );

  const regionTrigger = screen.getByRole("combobox", { name: "Region" });
  assert.equal(regionTrigger.getAttribute("aria-invalid"), "true");
  assert.equal(
    (regionTrigger.getAttribute("aria-describedby") ?? "").split(/\s+/u)[0],
    screen.getByText("Pick a supported region.").id,
  );

  const consentSwitch = screen.getByRole("switch", { name: "Consent" });
  assert.equal(consentSwitch.getAttribute("aria-invalid"), "true");
  assert.equal(
    (consentSwitch.getAttribute("aria-describedby") ?? "").split(/\s+/u)[0],
    screen.getByText("You must enable consent.").id,
  );

  const overrideInput = screen.getByRole("textbox", { name: "Override invalid" });
  assert.equal(overrideInput.getAttribute("aria-invalid"), "false");
  assert.equal(
    overrideInput.getAttribute("aria-describedby"),
    screen.getByText("Still shows alert.").id,
  );

  const boundsGroup = screen.getByRole("group", { name: "Bounds" });
  const boundsAlert = screen.getByText("Max must exceed min.");
  assert.equal(boundsAlert.getAttribute("role"), "alert");
  const boundsDescribedBy = (boundsGroup.getAttribute("aria-describedby") ?? "").split(/\s+/u);
  assert.equal(boundsDescribedBy[0], boundsAlert.id);
  assert.equal(
    document.getElementById(boundsDescribedBy[1] ?? "")?.textContent,
    "Min and max values.",
  );
  assert.equal(screen.getByRole("textbox", { name: "Min" }).getAttribute("aria-invalid"), null);
  assert.equal(screen.getByRole("textbox", { name: "Max" }).getAttribute("aria-invalid"), null);
});

test("Field static markup attaches errorId before descriptionId on the outer group", () => {
  const html = renderToStaticMarkup(
    <Field label="Account ID" description="32 hex characters." error="Invalid ID.">
      <Input />
    </Field>,
  );
  const container = document.createElement("div");
  container.innerHTML = html;
  const group = container.querySelector('[role="group"]')!;
  const alert = container.querySelector('[role="alert"]')!;
  assert.equal(alert.textContent, "Invalid ID.");
  const describedBy = (group.getAttribute("aria-describedby") ?? "").split(/\s+/u);
  assert.equal(describedBy[0], alert.id);
  assert.equal(
    Array.from(container.querySelectorAll("[id]")).find((el) => el.id === describedBy[1])
      ?.textContent,
    "32 hex characters.",
  );
});

test("Dialog dirty guard prompts on Escape, outside click, and Cancel, restores focus on Keep editing, and invokes onCancel on Discard changes", async () => {
  const cancels: number[] = [];
  function DirtyDialogHarness() {
    const [open, setOpen] = React.useState(true);
    const [draft, setDraft] = React.useState("initial");
    return (
      <>
        <div data-testid="outside">Outside</div>
        <Dialog
          open={open}
          onOpenChange={setOpen}
          dirty={draft !== "initial"}
          title="Edit note"
          discardDescription="Your edits to this note have not been saved yet."
          onCancel={() => {
            cancels.push(1);
          }}
        >
          <Input aria-label="Note draft" value={draft} onChange={(e) => setDraft(e.target.value)} />
        </Dialog>
      </>
    );
  }

  render(<DirtyDialogHarness />);
  const input = screen.getByLabelText("Note draft") as HTMLInputElement;
  fireEvent.change(input, { target: { value: "edited draft" } });
  act(() => input.focus());

  // 1. Escape opens the discard confirmation AlertDialog instead of closing.
  fireEvent.keyDown(input, { key: "Escape" });
  const alert = await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  assert.match(alert.textContent ?? "", /Your edits to this note have not been saved yet\./u);
  assert.equal(cancels.length, 0);

  // 2. Keep editing closes only the alert dialog, preserves edits, and restores focus.
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.equal((screen.getByLabelText("Note draft") as HTMLInputElement).value, "edited draft");
  assert.equal(document.activeElement === input, true);

  // 3. Pressing Escape on the stacked AlertDialog closes only the AlertDialog.
  fireEvent.keyDown(input, { key: "Escape" });
  const alertAgain = await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.keyDown(alertAgain, { key: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.ok(screen.getByRole("dialog", { name: "Edit note" }));

  // 4. Outside click on the modal overlay opens the discard confirmation AlertDialog.
  const overlay = document.querySelector('[data-slot="dialog-overlay"]')!;
  fireEvent.pointerDown(overlay, { button: 0, ctrlKey: false });
  fireEvent.click(overlay);
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));

  // 5. Cancel opens the confirmation without calling onCancel; Discard changes calls onCancel and closes.
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  assert.equal(cancels.length, 0);

  fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  assert.equal(screen.queryByRole("alertdialog") === null, true);
  assert.equal(cancels.length, 1);
});

test("Clean Dialog closes immediately and busy dirty Dialog blocks dismissal without a discard prompt", async () => {
  function Harness({ dirty, busy }: { dirty: boolean; busy: boolean }) {
    const [open, setOpen] = React.useState(true);
    return (
      <Dialog open={open} onOpenChange={setOpen} dirty={dirty} busy={busy} title="Editor">
        <Input aria-label="Field" defaultValue="value" />
      </Dialog>
    );
  }

  // Clean dialog closes in one click with no alertdialog.
  const cleanView = render(<Harness dirty={false} busy={false} />);
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  assert.equal(screen.queryByRole("alertdialog") === null, true);
  cleanView.unmount();

  // Busy dirty dialog keeps dismissal blocked and never opens a discard prompt.
  render(<Harness dirty busy />);
  const input = screen.getByLabelText("Field");
  fireEvent.keyDown(input, { key: "Escape" });
  assert.ok(screen.getByRole("dialog", { name: "Editor" }));
  assert.equal(screen.queryByRole("alertdialog") === null, true);
  assert.equal(screen.getByRole("button", { name: "Cancel" }).hasAttribute("disabled"), true);
});
