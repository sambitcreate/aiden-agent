import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { TooltipProvider } from "../ui.js";
import {
  DictationHistoryControls,
  DictationHistoryList,
  dictationHistorySummary,
  dictationModelName,
  type DictationHistoryListProps,
} from "./dictation-history-settings.js";
import type { DictationHistoryItem } from "../../shared/dictation-history.js";

afterEach(cleanup);

/** The list's icon actions carry hover hints, which need the app's tooltip provider. */
function renderList(props: DictationHistoryListProps) {
  return render(
    <TooltipProvider>
      <DictationHistoryList {...props} />
    </TooltipProvider>,
  );
}

const noop = () => undefined;

function listProps(extra: Partial<DictationHistoryListProps> = {}): DictationHistoryListProps {
  return {
    items: [],
    busyIds: new Set(),
    playingId: null,
    onCopy: noop,
    onRetry: noop,
    onPlay: noop,
    onStar: noop,
    onDelete: noop,
    ...extra,
  };
}

const completed: DictationHistoryItem = {
  id: "c1",
  createdAt: Date.UTC(2026, 11, 1, 9, 30),
  status: "completed",
  text: "Ship the Aiden build today.",
  provider: "local",
  modelId: "parakeet-v3",
  durationSeconds: 4,
  starred: true,
  outcome: "pasted",
};

const failed: DictationHistoryItem = {
  id: "f1",
  createdAt: Date.UTC(2026, 11, 1, 9, 0),
  status: "failed",
  text: "",
  error: "Transcription took too long.",
  provider: "openai",
  modelId: "gpt-4o-transcribe",
  durationSeconds: 65,
  audio: { mimeType: "audio/webm", bytes: 1_000 },
  starred: false,
};

test("the first read shows a loading placeholder, not an empty History", () => {
  renderList(listProps({ items: undefined }));
  screen.getByRole("status", { name: "Loading dictation history" });
  assert.equal(screen.queryByText("No dictations yet"), null);
});

test("an empty History explains what will appear there", () => {
  renderList(listProps());
  screen.getByText("No dictations yet");
  assert.equal(screen.queryByRole("list", { name: "Dictation history" }), null);
});

test("entries show their text or failure, and only entries with a recording offer Retry and Play", () => {
  renderList(listProps({ items: [completed, failed] }));
  const rows = within(screen.getByRole("list", { name: "Dictation history" })).getAllByRole(
    "listitem",
  );
  assert.equal(rows.length, 2);

  const done = within(rows[0]!);
  done.getByText("Ship the Aiden build today.");
  assert.equal(done.queryByText("Failed"), null);
  assert.equal(done.queryByRole("button", { name: "Retry transcription" }), null);
  assert.equal(done.queryByRole("button", { name: "Play recording" }), null);
  assert.equal(done.getByRole("button", { name: "Unstar" }).getAttribute("aria-pressed"), "true");

  const broken = within(rows[1]!);
  broken.getByText("Failed");
  broken.getByText("Transcription took too long.");
  broken.getByRole("button", { name: "Retry transcription" });
  broken.getByRole("button", { name: "Play recording" });
  // A failure has no words to copy, so it offers no Copy at all.
  assert.equal(broken.queryByRole("button", { name: "Copy text" }), null);
  done.getByRole("button", { name: "Copy text" });
});

test("rows name the model people chose, not its id", () => {
  const catalog = [{ id: "parakeet-v3", name: "Parakeet TDT 0.6B v3" }];
  renderList(
    listProps({
      items: [completed, failed, { ...completed, id: "u1", modelId: "retired-model" }],
      modelName: (item) => dictationModelName(item, catalog),
    }),
  );
  const rows = within(screen.getByRole("list", { name: "Dictation history" })).getAllByRole(
    "listitem",
  );
  within(rows[0]!).getByText(/On-device · Parakeet TDT 0\.6B v3 · 0:04/u);
  within(rows[1]!).getByText(/OpenAI · GPT-4o Transcribe · 1:05/u);
  // A model no longer in the catalog still says which one it was.
  within(rows[2]!).getByText(/On-device · retired-model/u);
  assert.equal(screen.queryByText(/parakeet-v3|gpt-4o-transcribe/u), null);
});

test("the summary counts dictations and starred ones", () => {
  assert.equal(dictationHistorySummary([completed]), "1 dictation · 1 starred");
  assert.equal(dictationHistorySummary([failed, { ...failed, id: "f2" }]), "2 dictations");
});

test("row actions report the entry they belong to, and a busy entry can't be changed twice", () => {
  const actions: string[] = [];
  renderList(
    listProps({
      items: [failed],
      busyIds: new Set(["f1"]),
      playingId: "f1",
      onPlay: (item) => actions.push(`play:${item.id}`),
      onStar: (item, starred) => actions.push(`star:${item.id}:${starred}`),
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Stop playback" }));
  assert.equal(
    (screen.getByRole("button", { name: "Retry transcription" }) as HTMLButtonElement).disabled,
    true,
  );
  assert.equal(
    (screen.getByRole("button", { name: "Delete" }) as HTMLButtonElement).disabled,
    true,
  );
  assert.deepEqual(actions, ["play:f1"]);
});

test("History controls hide the recording and list rows while History is off", () => {
  const changes: string[] = [];
  const { rerender } = render(
    <DictationHistoryControls
      retention="7d"
      audio="failed"
      saving={false}
      onRetentionChange={(value) => changes.push(`retention:${value}`)}
      onAudioChange={(value) => changes.push(`audio:${value}`)}
      onOpenHistory={() => changes.push("open")}
    />,
  );
  screen.getByRole("combobox", { name: "Keep dictations" });
  screen.getByRole("combobox", { name: "Keep recordings" });
  fireEvent.click(screen.getByRole("button", { name: "Open" }));
  assert.deepEqual(changes, ["open"]);

  rerender(
    <DictationHistoryControls
      retention="off"
      audio="failed"
      saving={false}
      onRetentionChange={noop}
      onAudioChange={noop}
      onOpenHistory={noop}
    />,
  );
  assert.equal(screen.queryByRole("combobox", { name: "Keep recordings" }), null);
  assert.equal(screen.queryByRole("button", { name: "Open" }), null);
  screen.getByText(/New dictations aren’t saved/u);
});

test("Keep recordings exposes an InfoHint explaining retention options", async () => {
  render(
    <DictationHistoryControls
      retention="7d"
      audio="failed"
      saving={false}
      onRetentionChange={noop}
      onAudioChange={noop}
      onOpenHistory={noop}
    />,
  );
  const hint = screen.getByRole("button", { name: "About keeping recordings" });
  fireEvent.click(hint);
  const tooltip = await screen.findByRole("tooltip");
  assert.match(tooltip.textContent ?? "", /up to 1 GB/u);
});
