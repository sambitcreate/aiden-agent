import type { Page } from "@playwright/test";
import {
  E2E_WORKSPACE_ID,
  expect,
  finishLmStudioOnboarding,
  test,
  waitForToastsToClear,
} from "./fixtures";
import type { LmStudioEndpoint } from "./fixtures";

test.use({ workspaceSeed: true });

async function ipc<T>(page: Page, channel: string, ...args: unknown[]): Promise<T> {
  return page.evaluate(
    async ({ channel, args }) =>
      (
        window as unknown as {
          aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
        }
      ).aidenAPI.ipc.invoke(channel, ...args),
    { channel, args },
  ) as Promise<T>;
}

function lastUserText(body: unknown): string | undefined {
  const messages = (
    body as {
      messages?: Array<{ role: string; content: string | Array<{ text?: string }> }>;
    } | null
  )?.messages;
  const user = messages
    ?.slice()
    .reverse()
    .find((message) => message.role === "user");
  if (!user) return undefined;
  return typeof user.content === "string"
    ? user.content
    : user.content.map((part) => part.text ?? "").join("");
}

/** The last chat-turn model request that carried `prompt`, as text, or "" before it is sent. */
function requestWith(lmStudio: LmStudioEndpoint, prompt: string): string {
  const matching = lmStudio.requests
    .filter((request) => {
      if (request.url !== "/v1/chat/completions") return false;
      const body = request.body as { tools?: unknown } | null;
      return Array.isArray(body?.tools) && lastUserText(body) === prompt;
    })
    .map((request) => JSON.stringify(request.body ?? ""));
  return matching[matching.length - 1] ?? "";
}

async function send(page: Page, text: string): Promise<void> {
  await page.locator("textarea").first().fill(text);
  await page.locator("textarea").first().press("Enter");
}

test("a skill switched off in Workspace settings is gone from the next message", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  await ipc(page, "skills:save", {
    id: "skill-release-notes",
    name: "Release notes",
    description: "Draft release notes from merged changes.",
    instructions: "Write release notes.",
    enabled: true,
  });

  await send(page, "Workspace settings check one");
  await expect(page.locator("[data-chat-title-menu]")).toBeVisible({ timeout: 20_000 });
  await expect
    .poll(() => requestWith(lmStudio, "Workspace settings check one"))
    .toContain("<name>Release notes</name>");
  await waitForToastsToClear(page);

  // The row's ⋯ button shows on hover.
  await page.getByRole("button", { name: "Collapse Aiden E2E workspace" }).hover();
  await page.getByRole("button", { name: "Actions for Aiden E2E workspace" }).click();
  // Start renaming the moment the dialog shows, as a quick person would: the
  // closing menu must not pull focus out of the field, which would save the
  // half-typed name.
  const typeNameOnOpen = page.evaluate(
    () =>
      new Promise<void>((resolve) => {
        const tick = () => {
          const field = document.querySelector<HTMLInputElement>(
            '[role="dialog"] input[aria-label="Workspace name"]',
          );
          if (!field) return void requestAnimationFrame(tick);
          field.focus();
          field.select();
          document.execCommand("insertText", false, "Renamed by mistake");
          resolve();
        };
        tick();
      }),
  );
  await page.getByRole("menuitem", { name: "Workspace settings…" }).click();
  await typeNameOnOpen;
  const dialog = page.getByRole("dialog", { name: "Workspace settings" });
  await expect(dialog).toBeVisible();
  const nameField = dialog.getByRole("textbox", { name: "Workspace name" });
  // The menu is gone only once its closing animation ends, which is when it
  // would hand focus back to its button.
  await expect(page.locator('[data-slot="popover-content"]')).toHaveCount(0);
  await expect(nameField).toBeFocused();
  await expect(nameField).toHaveValue("Renamed by mistake");
  // The first Escape in an edited name undoes the edit and keeps the dialog open.
  await nameField.press("Escape");
  await expect(dialog).toBeVisible();
  await expect(nameField).toHaveValue("Aiden E2E workspace");

  await dialog.getByRole("tab", { name: "Skills" }).click();
  const releaseNotes = dialog.getByRole("switch", { name: "Use Release notes in this workspace" });
  await expect(releaseNotes).toBeChecked();
  await releaseNotes.click();
  await expect(releaseNotes).not.toBeChecked();
  await expect(
    dialog.locator('[data-workspace-skill="release notes"]').getByText("Off here", { exact: true }),
  ).toBeVisible();
  await expect
    .poll(
      async () =>
        (await ipc<{ disabledSkills?: string[] }>(page, "workspaces:get", E2E_WORKSPACE_ID))
          .disabledSkills,
    )
    .toEqual(["release notes"]);
  // By now any save of the name would have landed: the half-typed name was never kept.
  expect((await ipc<{ name: string }>(page, "workspaces:get", E2E_WORKSPACE_ID)).name).toBe(
    "Aiden E2E workspace",
  );

  // Arrow keys move between sections, and Done closes the dialog.
  await dialog.getByRole("tab", { name: "Skills" }).press("ArrowDown");
  await expect(dialog.getByRole("tab", { name: "Connectors" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(
    dialog.getByText("No connectors yet. Add one in Settings → Connectors."),
  ).toBeVisible();
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  await send(page, "Workspace settings check two");
  await expect.poll(() => requestWith(lmStudio, "Workspace settings check two")).not.toBe("");
  expect(requestWith(lmStudio, "Workspace settings check two")).not.toContain(
    "<name>Release notes</name>",
  );

  // The shortcut opens the same settings for the workspace in use.
  await page.locator("textarea").first().click();
  await page.keyboard.press(
    process.platform === "darwin" ? "Meta+Shift+Comma" : "Control+Shift+Comma",
  );
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});
