import assert from "node:assert/strict";
import test from "node:test";
import { revealsWorkspaceArtifact } from "./workspace-artifact-reveal.js";
import {
  WORKSPACE_ARTIFACT_PAGE_IDEAS,
  revealsWorkspaceArtifact as reexportedRevealsWorkspaceArtifact,
  workspaceArtifactNewPageRequest,
} from "./workspace-artifacts-view.js";

test("a New page request keeps the person's words, only trimmed", () => {
  assert.equal(
    workspaceArtifactNewPageRequest("  GitHub issues  "),
    "Make a workspace artifact page that shows GitHub issues.",
  );
  assert.equal(
    workspaceArtifactNewPageRequest("What's failing?"),
    "Make a workspace artifact page that shows What's failing?",
  );
  assert.equal(
    workspaceArtifactNewPageRequest("the deploy log, newest first."),
    "Make a workspace artifact page that shows the deploy log, newest first.",
  );
  assert.equal(
    workspaceArtifactNewPageRequest("ship it!"),
    "Make a workspace artifact page that shows ship it!",
  );
});

test("an empty New page request asks for nothing", () => {
  assert.equal(workspaceArtifactNewPageRequest(""), "");
  assert.equal(workspaceArtifactNewPageRequest(" \n "), "");
});

test("a suggestion drafts its subject, not its label", () => {
  const idea = WORKSPACE_ARTIFACT_PAGE_IDEAS.find((entry) => entry.label === "Open pull requests");
  assert.ok(idea);
  assert.equal(
    workspaceArtifactNewPageRequest(idea.subject),
    "Make a workspace artifact page that shows this repository's open pull requests.",
  );
});

test("revealsWorkspaceArtifact reveals only created events matching the active chat and workspace", () => {
  const activeChat = { chatId: "chat-1", workspaceId: "ws-1" };

  assert.equal(reexportedRevealsWorkspaceArtifact, revealsWorkspaceArtifact);

  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-1", artifactId: "art-1", reason: "created", chatId: "chat-1" },
      activeChat,
    ),
    true,
  );

  for (const reason of ["updated", "deleted", "refreshed"] as const) {
    assert.equal(
      revealsWorkspaceArtifact(
        { workspaceId: "ws-1", artifactId: "art-1", reason, chatId: "chat-1" },
        activeChat,
      ),
      false,
    );
  }

  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-1", artifactId: "art-1", reason: "created" },
      activeChat,
    ),
    false,
  );
  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-1", artifactId: "art-1", reason: "created", chatId: "" },
      { chatId: "", workspaceId: "ws-1" },
    ),
    false,
  );
  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-1", artifactId: "art-1", reason: "created", chatId: "chat-2" },
      activeChat,
    ),
    false,
  );

  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-2", artifactId: "art-1", reason: "created", chatId: "chat-1" },
      activeChat,
    ),
    false,
  );
  assert.equal(
    revealsWorkspaceArtifact(
      { workspaceId: "ws-1", artifactId: "art-1", reason: "created", chatId: "chat-1" },
      { chatId: "chat-1", workspaceId: null },
    ),
    false,
  );
});
