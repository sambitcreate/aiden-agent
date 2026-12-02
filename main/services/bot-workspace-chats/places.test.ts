import assert from "node:assert/strict";
import test from "node:test";
import {
  BOT_WORKSPACE_CHATS_LIMITS,
  parseBotChatPlaces,
  parseBotChatPlacesView,
} from "../../../renderer/shared/bot-workspace-chats.js";
import {
  BotChatPlaceStore,
  botChatPlaceApproval,
  parseBotChatPlacesDocument,
  type BotChatPlacesDocument,
} from "./places.js";

const repo = { id: "ws-repo", folderPath: "/Users/me/repo" };
const worktree = {
  id: "ws-tree",
  folderPath: "/Users/me/.aiden/worktrees/repo-fix",
  managedWorktree: {
    repositoryPath: "/Users/me/repo",
    worktreePath: "/Users/me/.aiden/worktrees/repo-fix",
    branch: "fix",
    createdFromHead: "abc123",
  },
};
const other = { id: "ws-other", folderPath: "/Users/me/other" };
const workspaces = [repo, worktree, other];

test("a Bot's list drops damaged and repeated rows, keeps the first, and is capped", () => {
  assert.deepEqual(
    parseBotChatPlaces([
      { workspaceId: "ws-repo", approval: "always" },
      { workspaceId: "ws-repo", approval: "ask" },
      { workspaceId: "bad id!", approval: "ask" },
      { workspaceId: "ws-other", approval: "sometimes" },
      "ws-other",
      { workspaceId: "ws-other", approval: "ask" },
    ]),
    [
      { workspaceId: "ws-repo", approval: "always" },
      { workspaceId: "ws-other", approval: "ask" },
    ],
  );
  const many = Array.from({ length: 80 }, (_, index) => ({
    workspaceId: `ws-${index}`,
    approval: "ask",
  }));
  assert.equal(parseBotChatPlaces(many).length, BOT_WORKSPACE_CHATS_LIMITS.places);
  assert.deepEqual(parseBotChatPlaces({ workspaceId: "ws-repo", approval: "ask" }), []);
});

test("a damaged file reads as empty, so a Bot may start chats nowhere", () => {
  for (const value of [null, [], "x", { version: 2, bots: {} }, { version: 1, bots: [] }]) {
    assert.deepEqual(parseBotChatPlacesDocument(value), { version: 1, bots: {} });
  }
  assert.deepEqual(
    parseBotChatPlacesDocument({
      version: 1,
      bots: {
        cos: [{ workspaceId: "ws-repo", approval: "ask" }],
        "bad id!": [{ workspaceId: "ws-repo", approval: "ask" }],
        empty: [],
      },
    }),
    { version: 1, bots: { cos: [{ workspaceId: "ws-repo", approval: "ask" }] } },
  );
});

test("allowing a repository allows its managed worktrees with the same approval, and nothing else", () => {
  const places = [{ workspaceId: "ws-repo", approval: "always" as const }];
  assert.equal(botChatPlaceApproval(places, repo, workspaces), "always");
  assert.equal(botChatPlaceApproval(places, worktree, workspaces), "always");
  assert.equal(botChatPlaceApproval(places, other, workspaces), undefined);
  // A worktree's own row wins over its repository's.
  assert.equal(
    botChatPlaceApproval(
      [...places, { workspaceId: "ws-tree", approval: "ask" }],
      worktree,
      workspaces,
    ),
    "ask",
  );
  // A worktree whose repository isn't on the list (or isn't a workspace any more) is not allowed.
  assert.equal(
    botChatPlaceApproval([{ workspaceId: "ws-other", approval: "ask" }], worktree, workspaces),
    undefined,
  );
  assert.equal(botChatPlaceApproval(places, worktree, [worktree]), undefined);
});

function memoryStorage(initial?: unknown) {
  const saves: BotChatPlacesDocument[] = [];
  return {
    saves,
    storage: {
      load: async () => initial,
      save: async (document: BotChatPlacesDocument) => {
        saves.push(document);
      },
    },
  };
}

test("the store replaces, reads and forgets one Bot's list without touching another's", async () => {
  const { saves, storage } = memoryStorage({
    version: 1,
    bots: { ada: [{ workspaceId: "ws-other", approval: "ask" }] },
  });
  const store = new BotChatPlaceStore(storage);
  assert.deepEqual(
    await store.set("cos", [
      { workspaceId: "ws-repo", approval: "always" },
      { workspaceId: "ws-repo", approval: "ask" },
    ]),
    [{ workspaceId: "ws-repo", approval: "always" }],
  );
  assert.deepEqual(await store.list("cos"), [{ workspaceId: "ws-repo", approval: "always" }]);
  assert.deepEqual(await store.list("ada"), [{ workspaceId: "ws-other", approval: "ask" }]);
  await store.forget("cos");
  assert.deepEqual(await store.list("cos"), []);
  assert.deepEqual(saves[saves.length - 1], {
    version: 1,
    bots: { ada: [{ workspaceId: "ws-other", approval: "ask" }] },
  });
  await assert.rejects(store.set("bad id!", []), /Invalid Bot/u);
  // What list returns is a copy.
  (await store.list("ada")).pop();
  assert.equal((await store.list("ada")).length, 1);
});

test("a store that can't read starts empty; a change that can't be saved rejects and changes nothing", async () => {
  const logged: string[] = [];
  const store = new BotChatPlaceStore(
    {
      load: async () => {
        throw new Error("disk");
      },
      save: async () => {
        throw new Error("disk");
      },
    },
    (message) => logged.push(message),
  );
  assert.deepEqual(await store.list("cos"), []);
  await assert.rejects(store.set("cos", [{ workspaceId: "ws-repo", approval: "ask" }]), /disk/u);
  await store.flush();
  assert.deepEqual(await store.list("cos"), []);
  assert.equal(logged.length, 2);
});

test("a removal that couldn't be saved is refused, so a restart can't bring the workspace back unannounced", async () => {
  let failSave = false;
  let disk: unknown = {
    version: 1,
    bots: { cos: [{ workspaceId: "ws-repo", approval: "always" }] },
  };
  const storage = {
    load: async () => structuredClone(disk),
    save: async (document: BotChatPlacesDocument) => {
      if (failSave) throw new Error("disk full");
      disk = structuredClone(document);
    },
  };
  const store = new BotChatPlaceStore(storage);
  failSave = true;
  await assert.rejects(store.set("cos", []), /disk full/u);
  assert.deepEqual(
    await store.list("cos"),
    [{ workspaceId: "ws-repo", approval: "always" }],
    "the list still shows what is saved",
  );
  failSave = false;
  await store.set("cos", []);
  assert.deepEqual(
    await new BotChatPlaceStore(storage).list("cos"),
    [],
    "after a restart the removal holds",
  );
});

test("the Profile's view keeps only listed rows that carry an approval", () => {
  assert.deepEqual(
    parseBotChatPlacesView({
      places: [
        { workspaceId: "ws-repo", name: "repo", folderPath: "/r", approval: "ask" },
        { workspaceId: "ws-x", name: "x", folderPath: "/x" },
      ],
      available: [{ workspaceId: "ws-other", name: "other", folderPath: "/o" }, { name: "broken" }],
      enabled: "yes",
    }),
    {
      places: [{ workspaceId: "ws-repo", name: "repo", folderPath: "/r", approval: "ask" }],
      available: [{ workspaceId: "ws-other", name: "other", folderPath: "/o" }],
      enabled: false,
    },
  );
});
