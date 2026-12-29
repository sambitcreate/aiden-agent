import { installBotTestIpc } from "./test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { BotChatPlace, BotChatPlacesView } from "../../shared/bot-workspace-chats";
import { BotChatPlacesDialog, botChatPlacesSummary } from "./bot-chat-places";
import { mountWithBotRouter } from "./test-providers";

afterEach(cleanup);

const WORKSPACES = [
  { workspaceId: "ws-site", name: "Website", folderPath: "/Users/me/site" },
  { workspaceId: "ws-api", name: "API", folderPath: "/Users/me/api" },
];

/** Main's side: the list, filtered to known workspaces, answered with the view. */
function placesIpc(
  initial: BotChatPlace[] = [],
  options: {
    enabled?: boolean;
    failSaves?: boolean;
    started?: unknown[];
    failStartedLoads?: number;
  } = {},
) {
  let places = initial;
  const saves: BotChatPlace[][] = [];
  const view = (): BotChatPlacesView => ({
    places: places.flatMap((place) => {
      const workspace = WORKSPACES.find((each) => each.workspaceId === place.workspaceId);
      return workspace ? [{ ...workspace, approval: place.approval }] : [];
    }),
    available: WORKSPACES.filter(
      (each) => !places.some((place) => place.workspaceId === each.workspaceId),
    ),
    enabled: options.enabled ?? true,
  });
  const stops: unknown[] = [];
  let started = options.started ?? [];
  let failStartedLoads = options.failStartedLoads ?? 0;
  installBotTestIpc({
    "bots:startedChats": () => {
      if (failStartedLoads > 0) {
        failStartedLoads -= 1;
        throw new Error("unavailable");
      }
      return started;
    },
    "bots:stopStartedChat": (input) => {
      stops.push(input);
      started = started.map((chat) => ({ ...(chat as object), state: "done", outcome: "stopped" }));
      return { stopped: true };
    },
    "bots:chatPlaces": () => view(),
    "bots:setChatPlaces": (input) => {
      if (options.failSaves) throw new Error("disk full");
      places = (input as { places: BotChatPlace[] }).places;
      saves.push(places);
      return view();
    },
  });
  return { saves, stops };
}

async function open() {
  await mountWithBotRouter(
    <BotChatPlacesDialog botId="bot-1" botName="COS" onClose={() => undefined} />,
  );
  return screen.findByRole("dialog");
}

test("adding a workspace saves it as Ask each time and offers only the ones not on the list", async () => {
  const { saves } = placesIpc();
  const dialog = await open();
  await within(dialog).findByText("No workspaces yet.");
  fireEvent.click(within(dialog).getByRole("combobox", { name: "Workspace to add" }));
  fireEvent.click(await screen.findByRole("option", { name: "Website" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Add" }));
  await waitFor(() =>
    assert.deepEqual(saves[saves.length - 1], [{ workspaceId: "ws-site", approval: "ask" }]),
  );
  assert.ok(await within(dialog).findByText("/Users/me/site"));
  fireEvent.click(within(dialog).getByRole("combobox", { name: "Workspace to add" }));
  assert.equal(screen.queryByRole("option", { name: "Website" }), null);
  assert.ok(await screen.findByRole("option", { name: "API" }));
});

test("a workspace can be switched to Always allow, or removed", async () => {
  const { saves } = placesIpc([
    { workspaceId: "ws-site", approval: "ask" },
    { workspaceId: "ws-api", approval: "ask" },
  ]);
  const dialog = await open();
  fireEvent.click(
    await within(dialog).findByRole("combobox", { name: "When COS starts a chat in Website" }),
  );
  fireEvent.click(await screen.findByRole("option", { name: "Always allow" }));
  await waitFor(() =>
    assert.deepEqual(saves[saves.length - 1], [
      { workspaceId: "ws-site", approval: "always" },
      { workspaceId: "ws-api", approval: "ask" },
    ]),
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove API" }));
  await waitFor(() =>
    assert.deepEqual(saves[saves.length - 1], [{ workspaceId: "ws-site", approval: "always" }]),
  );
});

test("a failed save says so and keeps the list as it was", async () => {
  placesIpc([{ workspaceId: "ws-site", approval: "ask" }], { failSaves: true });
  const dialog = await open();
  fireEvent.click(await within(dialog).findByRole("button", { name: "Remove Website" }));
  assert.ok(await within(dialog).findByRole("alert"));
  assert.ok(within(dialog).getByRole("button", { name: "Remove Website" }));
});

test("while chats can't start other chats, the dialog says where to turn it on", async () => {
  placesIpc([], { enabled: false });
  const dialog = await open();
  assert.match(
    (await within(dialog).findByRole("status")).textContent ?? "",
    /Settings → Approvals & Automation → Approvals → Advanced/u,
  );
});

test("the Permissions row sums up the list", () => {
  const place = (name: string) => ({
    workspaceId: name,
    name,
    folderPath: `/${name}`,
    approval: "ask" as const,
  });
  assert.equal(botChatPlacesSummary({ places: [], available: [], enabled: true }), "Nowhere yet");
  assert.equal(
    botChatPlacesSummary({ places: [place("Website")], available: [], enabled: true }),
    "Website",
  );
  assert.equal(
    botChatPlacesSummary({ places: [place("a"), place("b")], available: [], enabled: true }),
    "2 workspaces",
  );
  assert.match(
    botChatPlacesSummary({ places: [place("a")], available: [], enabled: false }),
    /^Off/u,
  );
});

test("the chats a Bot started are listed with their state; a working one can be stopped", async () => {
  const { stops } = placesIpc([], {
    started: [
      { chatId: "c-1", title: "Fix the footer", state: "running", branch: "bot/footer" },
      { chatId: "c-2", title: "Update docs", state: "done", outcome: "completed" },
    ],
  });
  const dialog = await open();
  await within(dialog).findByText("Chats it started");
  const list = dialog;
  assert.ok(await within(list).findByText("Working · bot/footer"));
  assert.ok(within(list).getByText("Done"));
  assert.equal(
    within(list).queryByRole("button", { name: "Stop Update docs" }),
    null,
    "a finished chat has nothing to stop",
  );
  fireEvent.click(within(list).getByRole("button", { name: "Stop Fix the footer" }));
  await waitFor(() => assert.deepEqual(stops, [{ botId: "bot-1", chatId: "c-1" }]));
  assert.ok(await within(list).findByText("Stopped · bot/footer"));
  assert.ok(within(list).getByRole("button", { name: "Open Fix the footer" }));
});

test("when the chats it started can't be read, the dialog says so and can try again", async () => {
  placesIpc([], {
    failStartedLoads: 1,
    started: [{ chatId: "chat-1", title: "Fix the footer", state: "done", outcome: "completed" }],
  });
  const dialog = await open();
  fireEvent.click(await within(dialog).findByRole("button", { name: "Try again" }));
  await within(dialog).findByText("Fix the footer");
});
