import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import {
  DictationHistoryControls,
  DictationHistoryList,
  type DictationHistoryListProps,
} from "./dictation-history-settings.js";
import type { DictationHistoryItem } from "../../shared/dictation-history.js";

afterEach(cleanup);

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

test("an empty History explains what will appear there", () => {
  render(<DictationHistoryList {...listProps()} />);
  screen.getByText("No dictations yet");
  assert.equal(screen.queryByRole("list", { name: "Dictation history" }), null);
});

test("entries show their text or failure, and only entries with a recording offer Retry and Play", () => {
  render(<DictationHistoryList {...listProps({ items: [completed, failed] })} />);
  const rows = within(screen.getByRole("list", { name: "Dictation history" })).getAllByRole("listitem");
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
  broken.getByText(/OpenAI · gpt-4o-transcribe · 1:05/u);
  broken.getByRole("button", { name: "Retry transcription" });
  broken.getByRole("button", { name: "Play recording" });
  // A failure has no words to copy.
  assert.equal((broken.getByRole("button", { name: "Copy text" }) as HTMLButtonElement).disabled, true);
});

test("row actions report the entry they belong to, and a busy entry can't be changed twice", () => {
  const actions: string[] = [];
  render(
    <DictationHistoryList
      {...listProps({
        items: [failed],
        busyIds: new Set(["f1"]),
        playingId: "f1",
        onPlay: (item) => actions.push(`play:${item.id}`),
        onStar: (item, starred) => actions.push(`star:${item.id}:${starred}`),
      })}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Stop playback" }));
  assert.equal((screen.getByRole("button", { name: "Retry transcription" }) as HTMLButtonElement).disabled, true);
  assert.equal((screen.getByRole("button", { name: "Delete" }) as HTMLButtonElement).disabled, true);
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
  screen.getByText(/Nothing is saved/u);
});
