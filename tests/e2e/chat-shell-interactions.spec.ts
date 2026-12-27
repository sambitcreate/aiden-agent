import { execFileSync } from "node:child_process";
import { writeFile } from "node:fs/promises";
import path from "node:path";
import {
  colorContrastRatio,
  getPresetVariant,
  resolveThemeTokens,
} from "../../renderer/shared/appearance";
import {
  chooseFolderlessWorkspace,
  composerPrimaryButton,
  expect,
  expectSquircleButtons,
  finishLmStudioOnboarding,
  test,
  type AidenE2e,
} from "./fixtures";

const PASTED_IMAGE_NAME = "Pasted image.png";
const PRIMARY_MODIFIER = process.platform === "darwin" ? "Meta" : "Control";
const ONE_PIXEL_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

async function pasteImage(page: Parameters<typeof finishLmStudioOnboarding>[0]): Promise<void> {
  const composer = page.locator("textarea");
  await composer.evaluate((element, base64) => {
    const bytes = Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
    const clipboard = new DataTransfer();
    clipboard.items.add(new File([bytes], "clipboard.png", { type: "image/png" }));
    element.dispatchEvent(
      new ClipboardEvent("paste", {
        bubbles: true,
        cancelable: true,
        clipboardData: clipboard,
      }),
    );
  }, ONE_PIXEL_PNG_BASE64);
  await expect(page.getByRole("button", { name: `Remove ${PASTED_IMAGE_NAME}` })).toBeVisible();
}

test("chat shell keeps local interactions isolated and keyboard-accessible", async ({ aiden }) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await chooseFolderlessWorkspace(page);

  const composer = page.locator("textarea");
  const modelPicker = page.getByRole("button", { name: /^Selected model:/u });
  await modelPicker.focus();
  await page.keyboard.press("Enter");
  // The popover opens on the Agent Slider, focused on its thumb.
  const agentSlider = page.getByRole("slider", { name: "Agent Slider" });
  await expect(agentSlider).toBeFocused();
  await page.getByRole("button", { name: /^Other models…/u }).click();
  const modelFilter = page.getByRole("combobox", { name: "Chat model" });
  await expect(modelFilter).toBeFocused();
  // Escape steps back from the list to the slider, then closes the popover.
  await page.keyboard.press("Escape");
  await expect(modelFilter).toBeHidden();
  await expect(agentSlider).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(agentSlider).toBeHidden();
  await expect(modelPicker).toBeFocused();

  await composer.fill("/");
  const slashCommands = page.getByRole("listbox", { name: "Slash commands" });
  await expect(slashCommands).toBeVisible();
  await expect(slashCommands.getByRole("option", { name: /^Choose model/u })).toBeVisible();
  await composer.press("Escape");
  await expect(slashCommands).toBeHidden();
  await expect(composer).toHaveValue("/");

  await composer.fill("$");
  const skills = page.getByRole("listbox", { name: "Skills" });
  await expect(skills).toBeVisible();
  await expect(skills.getByRole("option", { name: /aiden-app/u })).toBeVisible();
  await composer.fill("$no-such-installed-skill");
  await expect(skills.getByText("No skills match this query.", { exact: true })).toBeVisible();
  await composer.press("Escape");
  await expect(skills).toBeHidden();
  await composer.fill("");

  const announcer = page.locator('[data-subagent-live-announcer="true"]');
  await expect(announcer).toHaveCount(1);
  const originalAnnouncer = await announcer.elementHandle();
  const assertAccessibleAnnouncer = async () => {
    await expect(announcer).toHaveCount(1);
    expect(
      await announcer.evaluate((el) => el.closest('[inert], [aria-hidden="true"]') === null),
    ).toBe(true);
    expect(await announcer.evaluate((el, original) => el === original, originalAnnouncer)).toBe(
      true,
    );
  };
  await assertAccessibleAnnouncer();
  const environment = page.getByRole("button", { name: "Show Environment" });
  const quickViewToggle = page.locator("[data-quick-view-toggle]");
  const environmentSurface = page.getByRole("complementary", {
    name: "Environment work surface",
  });
  const quickView = page.getByRole("complementary", { name: "Quick View" });
  await expect(environment).toHaveAttribute("aria-pressed", "false");
  await expect(quickViewToggle).toHaveAttribute("aria-pressed", "false");
  await environment.click();
  await expect(environmentSurface).toBeVisible();
  await expect(
    environmentSurface.getByRole("tab", { name: "New tab", exact: true }),
  ).toHaveAttribute("aria-selected", "true");
  await expect(
    environmentSurface.getByRole("button", { name: "Files", exact: false }),
  ).toBeDisabled();
  await expect(page.getByRole("button", { name: "Hide Environment" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );

  await environmentSurface.getByRole("button", { name: "Quick View", exact: true }).click();
  await expect(quickView).toBeVisible();
  await expect(quickView.getByText("No workspace folder", { exact: true })).toBeVisible();
  await expect(
    quickView.getByText("Choose a local workspace to see its environment, changes, and branch.", {
      exact: true,
    }),
  ).toBeVisible();
  await aiden.app.evaluate(({ BrowserWindow }) => {
    BrowserWindow.getAllWindows()[0].setSize(900, 720);
  });
  await expect(page.locator('[data-environment-stacked="true"]')).toHaveCount(1);
  await expect(page.locator('[data-environment-surface="tools"]')).toHaveAttribute("inert", "");
  await assertAccessibleAnnouncer();
  await expect(quickViewToggle).toHaveAttribute("aria-label", "Hide Quick View");
  await expect(quickViewToggle).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
  await expect(quickView).toBeHidden();
  await expect(environmentSurface).toBeVisible();
  await expect(page.getByRole("button", { name: "Hide Environment" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await environmentSurface.getByRole("button", { name: "Close environment panel" }).click();
  await expect(environmentSurface).toBeHidden();
  await expect(environment).toHaveAttribute("aria-pressed", "false");
  await assertAccessibleAnnouncer();
  await aiden.app.evaluate(({ BrowserWindow }) => {
    BrowserWindow.getAllWindows()[0].setSize(1280, 800);
  });

  // Without a folder the header leaves Terminal out; the New tab above still lists it with the reason.
  await expect(page.getByRole("button", { name: "Show terminal" })).toHaveCount(0);

  // A workspace that follows Settings → Approvals shows no approvals chip;
  // the chip's own interactions are covered "with a workspace" below.
  await expect(page.getByRole("button", { name: /^Approvals:/u })).toHaveCount(0);

  await composer.fill("Draft and attachment stay with this chat only.");
  await pasteImage(page);
  const removeTarget = page.getByRole("button", { name: `Remove ${PASTED_IMAGE_NAME}` });
  const removeBox = await removeTarget.boundingBox();
  expect(removeBox?.width).toBeGreaterThanOrEqual(40);
  expect(removeBox?.height).toBeGreaterThanOrEqual(40);
  await removeTarget.click();
  await expect(page.getByRole("button", { name: `Remove ${PASTED_IMAGE_NAME}` })).toHaveCount(0);
  await pasteImage(page);

  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("New agent");
  await expect(composer).toHaveValue("");
  await expect(page.getByRole("button", { name: `Remove ${PASTED_IMAGE_NAME}` })).toHaveCount(0);

  const sidebarSearch = page.getByRole("searchbox", { name: "Search chats…" });
  await sidebarSearch.fill("not-a-real-chat-title");
  await expect(page.getByText("No matches", { exact: true })).toBeVisible();
  await sidebarSearch.fill("");
  await expect(page.getByText("No matches", { exact: true })).toBeHidden();

  await sidebarSearch.evaluate((element) => element.blur());
  const visibleSidebarToggle = page.getByRole("button", { name: "Hide sidebar" });
  await expect(visibleSidebarToggle).toHaveAttribute("aria-keyshortcuts", `${PRIMARY_MODIFIER}+B`);
  await page.keyboard.press(`${PRIMARY_MODIFIER}+B`);
  const sidebarToggle = page.getByRole("button", { name: "Show sidebar" });
  await expect(sidebarToggle).toHaveAttribute("aria-pressed", "false");
  await expect(
    page.locator("aside").filter({ has: page.locator("[data-sidebar]") }),
  ).toHaveAttribute("aria-hidden", "true");
  await page.keyboard.press(`${PRIMARY_MODIFIER}+B`);
  await expect(page.getByRole("button", { name: "Hide sidebar" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );

  await page.keyboard.press(`${PRIMARY_MODIFIER}+K`);
  const palette = page.locator("[data-command-palette-content]");
  await expect(palette).toBeVisible();
  const commandSearch = page.getByRole("combobox", { name: "Search commands" });
  await commandSearch.fill("toggle sidebar");
  await expect(palette.getByText("Toggle sidebar", { exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(palette).toBeHidden();
});

test.describe("with a workspace", () => {
  test.use({ workspaceSeed: true });

  test("joined editor actions keep square hover seams and visible keyboard focus", async ({
    aiden,
  }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    await app.evaluate(({ ipcMain }) => {
      ipcMain.removeHandler("workspaces:externalEditors");
      ipcMain.handle("workspaces:externalEditors", () => [
        { id: "finder", label: "Finder", iconDataUrl: null },
      ]);
    });
    // The picker reads the installed editors when it mounts, which can be
    // under onboarding and before the override; read them again.
    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();
    const group = page.getByRole("group", { name: "Open workspace in editor" });
    const open = group.getByRole("button", { name: "Open workspace in Finder", exact: true });
    const choose = group.getByRole("button", { name: "Choose editor", exact: true });
    await expect(open).toBeEnabled();
    await expect(group).toHaveCSS("corner-shape", "squircle");
    await expect(group).toHaveCSS("border-radius", "16px");
    await expect(group).toHaveCSS("overflow", "visible");
    await expectSquircleButtons(page);
    for (const [button, seam] of [
      [open, "right"],
      [choose, "left"],
    ] as const) {
      await button.hover();
      await expect(button).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
      await expect(button).toHaveCSS(`border-top-${seam}-radius`, "0px");
      await expect(button).toHaveCSS(`border-bottom-${seam}-radius`, "0px");
    }
    await page.keyboard.press("Tab");
    await open.focus();
    await expect(open).toHaveCSS("outline-style", "solid");
    await open.press("Tab");
    await expect(choose).toBeFocused();
    await expect(choose).toHaveCSS("outline-style", "solid");
    await choose.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    const firstItem = page.getByRole("menuitem").first();
    await expect(firstItem).toBeFocused();
    await expect(firstItem).toHaveCSS("outline-style", "solid");
    // Moving the mouse onto a row of a keyboard-opened menu is pointer navigation.
    const lastItem = page.getByRole("menuitem").last();
    await lastItem.hover();
    await expect(lastItem).toBeFocused();
    await expect(lastItem).toHaveCSS("outline-style", "none");
    await page.keyboard.press("Escape");
    await expect(choose).toBeFocused();
    // A menu opened and browsed with the mouse shows no keyboard ring on the
    // row under the pointer; the next arrow key brings the ring back.
    await choose.click();
    await firstItem.hover();
    await expect(firstItem).toBeFocused();
    await expect(firstItem).toHaveCSS("outline-style", "none");
    await page.keyboard.press("ArrowDown");
    await expect(page.locator('[role="menuitem"]:focus')).toHaveCSS("outline-style", "solid");
    await page.mouse.move(0, 0);
    await lastItem.hover();
    await expect(lastItem).toBeFocused();
    await expect(lastItem).toHaveCSS("outline-style", "none");
    await page.keyboard.press("Escape");
    await expect(choose).toBeFocused();
    await group.screenshot({ path: test.info().outputPath("joined-editor-actions.png") });
  });

  test("sidebar overflow menus stay to the right of the sidebar", async ({ aiden }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);

    const sidebar = page.locator("[data-sidebar]");
    const assertMenuClearsSidebar = async () => {
      const [sidebarBounds, menuBounds] = await Promise.all([
        sidebar.boundingBox(),
        page.getByRole("menu").boundingBox(),
      ]);
      expect(sidebarBounds).not.toBeNull();
      expect(menuBounds).not.toBeNull();
      expect(menuBounds!.x).toBeGreaterThanOrEqual(sidebarBounds!.x + sidebarBounds!.width);
    };

    await page.getByRole("button", { name: "Organize sidebar" }).click();
    await expect(page.getByRole("menu")).toBeVisible();
    await assertMenuClearsSidebar();
    await page.keyboard.press("Escape");

    await page.evaluate(async () => {
      const bridge = (
        window as unknown as {
          aidenAPI: {
            ipc: {
              invoke<T>(channel: string, ...args: unknown[]): Promise<T>;
            };
          };
        }
      ).aidenAPI.ipc;
      for (let index = 0; index < 12; index += 1) {
        await bridge.invoke("workspaces:create", {
          name: `Overflow fixture ${index + 1}`,
          permission: "ask",
        });
      }
    });
    await page.reload();
    await page.waitForLoadState("domcontentloaded");

    const sidebarResizer = page.getByRole("separator", {
      name: "Resize sidebar",
    });
    await sidebarResizer.focus();
    await sidebarResizer.press("End");
    await expect(sidebarResizer).toHaveAttribute("aria-valuenow", "340");

    const workspaceActions = page.getByRole("button", {
      name: "Actions for Aiden E2E workspace",
      exact: true,
    });
    await workspaceActions.evaluate((node) => node.scrollIntoView({ block: "end" }));
    const triggerBounds = await workspaceActions.boundingBox();
    const viewportHeight = await page.evaluate(() => window.innerHeight);
    expect(triggerBounds).not.toBeNull();
    expect(triggerBounds!.y + triggerBounds!.height).toBeGreaterThan(viewportHeight / 2);
    await workspaceActions.focus();
    await workspaceActions.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await assertMenuClearsSidebar();
    await expect(page.getByRole("menu")).toHaveAttribute("data-align", "end");
    const menuBounds = await page.getByRole("menu").boundingBox();
    expect(menuBounds).not.toBeNull();
    expect(menuBounds!.y).toBeGreaterThanOrEqual(0);
    expect(menuBounds!.y + menuBounds!.height).toBeLessThanOrEqual(viewportHeight);

    const originalWindowBounds = await app.evaluate(({ BrowserWindow }) =>
      BrowserWindow.getAllWindows()[0]?.getBounds(),
    );
    expect(originalWindowBounds).toBeDefined();
    await app.evaluate(
      ({ BrowserWindow }, bounds) => {
        BrowserWindow.getAllWindows()[0]?.setBounds(bounds);
      },
      {
        ...originalWindowBounds!,
        height: Math.max(520, originalWindowBounds!.height - 140),
      },
    );
    await expect.poll(() => page.evaluate(() => window.innerHeight)).toBeLessThan(viewportHeight);
    await expect
      .poll(async () => {
        const [currentSidebarBounds, currentMenuBounds, currentViewportHeight] = await Promise.all([
          sidebar.boundingBox(),
          page.getByRole("menu").boundingBox(),
          page.evaluate(() => window.innerHeight),
        ]);
        return (
          currentSidebarBounds !== null &&
          currentMenuBounds !== null &&
          currentMenuBounds.x >= currentSidebarBounds.x + currentSidebarBounds.width &&
          currentMenuBounds.y >= 0 &&
          currentMenuBounds.y + currentMenuBounds.height <= currentViewportHeight
        );
      })
      .toBe(true);
    await assertMenuClearsSidebar();
    const resizedViewportHeight = await page.evaluate(() => window.innerHeight);
    const resizedMenuBounds = await page.getByRole("menu").boundingBox();
    expect(resizedMenuBounds).not.toBeNull();
    expect(resizedMenuBounds!.y).toBeGreaterThanOrEqual(0);
    expect(resizedMenuBounds!.y + resizedMenuBounds!.height).toBeLessThanOrEqual(
      resizedViewportHeight,
    );
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toBeHidden();
    await app.evaluate(({ BrowserWindow }, bounds) => {
      BrowserWindow.getAllWindows()[0]?.setBounds(bounds);
    }, originalWindowBounds!);
  });

  test("highlighted menu rows keep readable content and destructive rows stay red", async ({
    aiden,
  }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    await page.evaluate(async () => {
      const bridge = (
        window as unknown as {
          aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } };
        }
      ).aidenAPI.ipc;
      await bridge.invoke("workspaces:create", { name: "Second fixture", permission: "ask" });
    });
    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();

    const toHex = (rgb: string) => {
      const channels = /^rgba?\((\d+), (\d+), (\d+)/u.exec(rgb);
      expect(channels, rgb).not.toBeNull();
      return `#${channels!
        .slice(1, 4)
        .map((value) => Number(value).toString(16).padStart(2, "0"))
        .join("")}`;
    };
    const expectReadableRow = async (
      row: ReturnType<typeof page.getByRole>,
      scheme: "light" | "dark",
    ) => {
      const [background, color] = await row.evaluate((node) => {
        const style = getComputedStyle(node);
        return [style.backgroundColor, style.color];
      });
      expect(colorContrastRatio(toHex(color), toHex(background))).toBeGreaterThanOrEqual(4.5);
      if (scheme === "dark") expect(color).toBe("rgb(255, 255, 255)");
      // Icons and secondary labels inside the row follow the row's content color.
      await expect(row.locator("svg").last()).toHaveCSS("color", color);
    };

    for (const scheme of ["light", "dark"] as const) {
      const tokens = resolveThemeTokens(getPresetVariant("aiden", scheme), scheme);
      const fills = await page.evaluate((themeTokens) => {
        for (const [name, value] of Object.entries(themeTokens))
          document.documentElement.style.setProperty(name, value);
        const read = (name: string) => {
          const probe = document.createElement("div");
          probe.style.backgroundColor = `var(${name})`;
          document.body.append(probe);
          const color = getComputedStyle(probe).backgroundColor;
          probe.remove();
          return color;
        };
        return { accent: read("--fill-accent"), danger: read("--fill-danger") };
      }, tokens);

      await page.getByRole("button", { name: "Organize sidebar" }).click();
      const recent = page.getByRole("menuitemradio", { name: "Recent" });
      await recent.hover();
      await expect(recent).toHaveCSS("background-color", fills.accent);
      await expectReadableRow(recent, scheme);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("menu")).toBeHidden();

      const workspaceActions = page.getByRole("button", {
        name: "Actions for Aiden E2E workspace",
        exact: true,
      });
      await workspaceActions.focus();
      await workspaceActions.press("Enter");
      const remove = page.getByRole("menuitem", { name: /^Remove “/u });
      await remove.hover();
      await expect(remove).toHaveCSS("background-color", fills.danger);
      const [background, color] = await remove.evaluate((node) => {
        const style = getComputedStyle(node);
        return [style.backgroundColor, style.color];
      });
      expect(colorContrastRatio(toHex(color), toHex(background))).toBeGreaterThanOrEqual(4.5);
      if (scheme === "dark") expect(color).toBe("rgb(255, 255, 255)");
      await page.keyboard.press("Escape");
      await expect(page.getByRole("menu")).toBeHidden();
    }
  });

  test("Inbox view orders chats by what is waiting on the user", async ({ aiden }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    const workspaceId = await page.evaluate(() => localStorage.getItem("aiden-agent.workspaceId"));
    expect(workspaceId).toBeTruthy();
    await app.evaluate(({ ipcMain }, workspaceId) => {
      // Newest first by activity, so the Inbox order differs from recency.
      const chats = [
        ["attention-idle", "Idle chat", 1_800_000_400_000],
        ["attention-working", "Working chat", 1_800_000_300_000],
        ["attention-input", "Input chat", 1_800_000_200_000],
        ["attention-approval", "Approval chat", 1_800_000_100_000],
      ].map(([id, title, at]) => ({
        id,
        workspaceId,
        title,
        createdAt: 1_800_000_000_000,
        updatedAt: at,
        messages: [],
      }));
      ipcMain.removeHandler("chats:list");
      ipcMain.handle("chats:list", () => chats);
    }, workspaceId);
    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();

    await page.getByRole("button", { name: "Organize sidebar" }).click();
    await page.getByRole("menuitemradio", { name: "Inbox (Beta)" }).click();
    await expect(page.getByRole("menu")).toBeHidden();
    const sidebar = page.locator("[data-sidebar]");
    const earlier = sidebar.getByRole("group", { name: "Earlier" });
    await expect(earlier.getByText("Approval chat")).toBeVisible();
    // The pointer over the list freezes it. Hover needs the window focused.
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.focus());
    await expect.poll(() => page.evaluate(() => document.hasFocus())).toBe(true);
    const inboxView = sidebar.locator("[data-inbox-view]");
    await inboxView.hover();
    await expect(inboxView).toHaveAttribute("data-inbox-frozen", "true");

    await app.evaluate(({ BrowserWindow }) => {
      BrowserWindow.getAllWindows()[0]?.webContents.send("chats:activity-changed", {
        revision: 1_000_000,
        activeChatIds: ["attention-working"],
        approvalChatIds: ["attention-approval"],
        inputChatIds: ["attention-input"],
      });
    });

    // While frozen, rows show their new status but hold their places.
    await expect(earlier.locator("[data-inbox-status]", { hasText: /^Approval/u })).toBeVisible();
    await expect(sidebar.getByRole("group", { name: "Needs you" })).toHaveCount(0);

    // Released, they move: approvals before questions in Needs you, then
    // Earlier, then the Working shelf.
    const pane = await page.getByRole("main").first().boundingBox();
    await page.mouse.move(pane!.x + pane!.width / 2, pane!.y + pane!.height / 2);
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    const needsYou = sidebar.getByRole("group", { name: "Needs you" });
    await expect(needsYou.locator("[data-inbox-status]")).toHaveText(
      ["Approval", "Question"].map((label) => new RegExp(`^${label}`, "u")),
    );
    const expected = [
      "Needs you",
      "Approval chat",
      "Input chat",
      "Earlier",
      "Idle chat",
      "Working",
      "Working chat",
    ];
    await expect
      .poll(async () => {
        const text = await sidebar.innerText();
        const positions = expected.map((label) => text.indexOf(label));
        return positions.every(
          (position, index) => position >= 0 && (index === 0 || position > positions[index - 1]!),
        );
      })
      .toBe(true);

    // The Working shelf's header toggle and first row leave room for the 2px +
    // 2px focus ring inside whatever clips them, and a blurred window dims the
    // shelf exactly as much as the list.
    const shelf = sidebar.getByRole("group", { name: "Working" });
    const shelfGeometry = await shelf.evaluate((section) => {
      const ringRoom = (element: Element) => {
        const box = element.getBoundingClientRect();
        let clip = element.parentElement;
        while (
          clip &&
          getComputedStyle(clip).overflowY === "visible" &&
          getComputedStyle(clip).overflowX === "visible"
        ) {
          clip = clip.parentElement;
        }
        const bounds = clip!.getBoundingClientRect();
        return Math.min(
          box.top - bounds.top,
          bounds.bottom - box.bottom,
          box.left - bounds.left,
          bounds.right - box.right,
        );
      };
      const opacity = (element: Element) => {
        let product = 1;
        for (let node: Element | null = element; node; node = node.parentElement) {
          product *= Number(getComputedStyle(node).opacity);
        }
        return product;
      };
      const toggle = section.querySelector("button[aria-expanded]")!;
      const firstRow = section.querySelector("[data-inbox-row] [data-roving-item]")!;
      const listRow = document.querySelector(
        "[data-inbox-view] [data-inbox-row] [data-roving-item]",
      )!;
      document.documentElement.classList.add("window-blurred");
      const blurred = { shelf: opacity(firstRow), list: opacity(listRow) };
      document.documentElement.classList.remove("window-blurred");
      return { toggle: ringRoom(toggle), firstRow: ringRoom(firstRow), blurred };
    });
    expect(shelfGeometry.toggle).toBeGreaterThanOrEqual(4);
    expect(shelfGeometry.firstRow).toBeGreaterThanOrEqual(4);
    expect(shelfGeometry.blurred.shelf).toBeLessThan(1);
    expect(shelfGeometry.blurred.shelf).toBeCloseTo(shelfGeometry.blurred.list, 3);

    // The view is a local preference and survives a reload.
    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();
    await page.getByRole("button", { name: "Organize sidebar" }).click();
    await expect(page.getByRole("menuitemradio", { name: "Inbox (Beta)" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(page.getByRole("menuitemradio", { name: "Manual" })).toHaveCount(0);
    await page.keyboard.press("Escape");
  });

  test("manual workspace order moves by keyboard and drag and persists", async ({ aiden }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    await page.evaluate(async () => {
      const bridge = (
        window as unknown as {
          aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } };
        }
      ).aidenAPI.ipc;
      for (const name of ["Manual order one", "Manual order two"]) {
        await bridge.invoke("workspaces:create", { name, permission: "ask" });
      }
    });
    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();

    const workspaceActions = page.getByRole("button", { name: /^Actions for /u });
    const workspaceOrder = () =>
      workspaceActions.evaluateAll((nodes) =>
        nodes.map((node) => (node.getAttribute("aria-label") ?? "").replace(/^Actions for /u, "")),
      );
    await expect.poll(async () => (await workspaceOrder()).length).toBe(3);

    await page.getByRole("button", { name: "Organize sidebar" }).click();
    await page.getByRole("menuitemradio", { name: "Manual" }).click();
    await expect(page.getByRole("menu")).toBeHidden();

    // Switching to manual keeps the order on screen.
    const initial = await workspaceOrder();
    const [first, second, third] = initial as [string, string, string];

    const openActions = async (name: string) => {
      const trigger = page.getByRole("button", { name: `Actions for ${name}`, exact: true });
      await trigger.focus();
      await trigger.press("Enter");
      await expect(page.getByRole("menu")).toBeVisible();
    };

    await openActions(first);
    await expect(page.getByRole("menuitem", { name: "Move up" })).toBeDisabled();
    await page.getByRole("menuitem", { name: "Move down" }).click();
    await expect.poll(workspaceOrder).toEqual([second, first, third]);

    await openActions(third);
    await expect(page.getByRole("menuitem", { name: "Move down" })).toBeDisabled();
    await page.keyboard.press("Escape");

    // Drag the last workspace above the first.
    const header = (name: string) =>
      page.getByRole("button", { name: new RegExp(`^(Expand|Collapse) ${name}$`, "u") });
    await header(third).dragTo(header(second), { targetPosition: { x: 20, y: 2 } });
    await expect.poll(workspaceOrder).toEqual([third, second, first]);

    await page.reload();
    await expect(page.locator("textarea")).toBeVisible();
    await expect.poll(workspaceOrder).toEqual([third, second, first]);
  });

  test("approvals chip arrows move focus and explicit keys commit", async ({ aiden }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);

    // The seeded workspace was Full access, which reads as a customized Never ask.
    const permission = page.getByRole("button", {
      name: /^Approvals: Never ask/u,
    });
    await page.getByRole("button", { name: "Attach files or images" }).focus();
    await page.keyboard.press("Tab");
    await expect(permission).toBeFocused();
    await expect(permission).toHaveCSS("opacity", "1");
    await expect(permission).toHaveCSS("outline-style", "solid");
    await permission.click();
    const options = page.getByRole("radiogroup", { name: "Approvals" });
    const useSettings = options.getByRole("radio", { name: /^Approvals: Use Settings \(/u });
    const ask = options.getByRole("radio", { name: "Approvals: Ask", exact: true });
    const neverAsk = options.getByRole("radio", { name: "Approvals: Never ask", exact: true });
    const neverAskHelp =
      "Runs commands, changes files and uses Computer Use without asking. Your block rules and hooks apply.";
    await expect(neverAsk.getByText(neverAskHelp)).toBeVisible();
    await expect(neverAsk).toHaveAccessibleDescription(neverAskHelp);
    await expect(permission).toHaveAttribute("aria-expanded", "true");
    await expect(permission).not.toHaveAttribute("aria-haspopup");
    await expect(options).toHaveAttribute(
      "id",
      (await permission.getAttribute("aria-controls")) as string,
    );
    // Clicking the already-selected mode dismisses without a change.
    await neverAsk.click();
    await expect(permission).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator(".composer-shell textarea")).toBeFocused();
    await permission.click();
    await neverAsk.focus();
    await expect(neverAsk).toBeFocused();

    await neverAsk.press("ArrowUp");
    await expect(ask).toBeFocused();
    await expect(neverAsk).toHaveAttribute("aria-checked", "true");
    await ask.press("Enter");
    await expect(ask).toHaveAttribute("aria-checked", "true");

    await ask.press("ArrowDown");
    await expect(neverAsk).toBeFocused();
    await expect(ask).toHaveAttribute("aria-checked", "true");
    await neverAsk.press(" ");
    await expect(neverAsk).toHaveAttribute("aria-checked", "true");

    // Arrows wrap from the last choice to Use Settings without choosing it.
    await neverAsk.press("ArrowDown");
    await expect(useSettings).toBeFocused();
    await expect(neverAsk).toHaveAttribute("aria-checked", "true");
    await useSettings.press("Escape");
    await expect(permission).toHaveAttribute("aria-expanded", "false");
    await expect(options).toBeHidden();
    await expect(page.locator(".composer-shell textarea")).toBeFocused();

    // Use Settings hands the workspace back to Settings → Approvals, and the chip goes away.
    await permission.click();
    await useSettings.click();
    await expect(page.getByRole("button", { name: /^Approvals:/u })).toHaveCount(0);
    await expect(page.locator(".composer-shell textarea")).toBeFocused();
  });

  test("composer footer controls share one row and collapse instead of wrapping", async ({
    aiden,
  }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    const composer = page.locator(".composer-responsive");
    // The seeded Full access workspace reads as a customized Never ask, so its chip shows.
    const permission = page.getByRole("button", { name: /^Approvals: Never ask/u });
    const controls = [
      page.getByRole("button", { name: "Attach files or images" }),
      permission,
      page.getByRole("button", { name: /^Selected model: /u }),
      page.getByRole("button", { name: "Start voice input" }),
      composerPrimaryButton(page),
    ];
    for (const width of [900, 600, 520, 420]) {
      await composer.evaluate((element, px) => {
        (element as HTMLElement).style.width = `${px}px`;
      }, width);
      await expect
        .poll(() => composer.evaluate((element) => element.getBoundingClientRect().width))
        .toBe(width);
      const boxes = [];
      for (const control of controls) {
        await expect(control).toBeVisible();
        const box = await control.boundingBox();
        expect(box).not.toBeNull();
        boxes.push(box!);
      }
      const centers = boxes.map((box) => box.y + box.height / 2);
      expect(
        Math.max(...centers) - Math.min(...centers),
        `one footer row at ${width}px`,
      ).toBeLessThanOrEqual(4);
      for (let index = 1; index < boxes.length; index += 1) {
        expect(
          boxes[index]!.x,
          `footer controls do not overlap at ${width}px`,
        ).toBeGreaterThanOrEqual(boxes[index - 1]!.x + boxes[index - 1]!.width - 0.5);
      }
      // The approvals chip drops its label before anything wraps.
      const labelVisible = await permission.evaluate((element) => {
        const label = element.querySelector("span");
        return label ? label.getBoundingClientRect().width > 0 : false;
      });
      expect(labelVisible, `Never ask label at ${width}px`).toBe(width > 560);
    }
  });
});

test("compaction commands keep cancellation available for every engine", async ({ aiden }) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea");
  await composer.fill("Create a chat for compaction command testing.");
  await page.getByRole("button", { name: "Send message" }).click();
  await expect(page.getByRole("button", { name: "Copy message" })).toHaveCount(2);
  await expect(page.getByRole("button", { name: "Fork from here" })).toHaveCount(1);

  // Hold IPC open so even instant local compaction has a deterministic busy state.
  await app.evaluate(({ ipcMain }) => {
    let cancel: (() => void) | undefined;
    const state = { engines: [] as Array<string | null>, cancellations: 0, finishExport: () => {} };
    Object.assign(globalThis, { compactionCommandTest: state });
    ipcMain.removeHandler("chats:compact");
    ipcMain.removeHandler("chats:cancelCompact");
    ipcMain.removeHandler("chats:export");
    ipcMain.handle("chats:compact", (_event, _chatId, engine?: string) => {
      state.engines.push(engine ?? null);
      return new Promise((resolve) => {
        cancel = () => resolve({ compacted: false, reason: "cancelled" });
      });
    });
    ipcMain.handle("chats:cancelCompact", () => {
      state.cancellations++;
      cancel?.();
      return true;
    });
    ipcMain.handle(
      "chats:export",
      () =>
        new Promise((resolve) => {
          state.finishExport = () => resolve({ status: "cancelled" });
        }),
    );
  });

  const cancel = page.getByRole("button", { name: "Cancel", exact: true });
  for (const [command, status] of [
    ["compact", "Compacting chat…"],
    ["compact-LLM", "Compacting with LLM…"],
    ["compact-VCC", "Compacting with pi-vcc…"],
  ]) {
    await composer.fill(`/${command}`);
    await expect(page.getByRole("listbox", { name: "Slash commands" })).toBeVisible();
    await composer.press("Enter");
    await expect(page.getByRole("status").filter({ hasText: status })).toBeVisible();
    await expect(cancel).toBeVisible();
    // Typing stays open during compaction; submissions queue behind it.
    await expect(composer).toBeEditable();
    await cancel.click();
    await expect(cancel).toBeHidden();
    await expect(composer).toBeEditable();
  }
  expect(
    await app.evaluate(() => {
      const state = (
        globalThis as unknown as {
          compactionCommandTest: { engines: Array<string | null>; cancellations: number };
        }
      ).compactionCommandTest;
      return { engines: state.engines, cancellations: state.cancellations };
    }),
  ).toEqual({ engines: [null, "llm", "vcc"], cancellations: 3 });

  // Another session command must not inherit compaction's cancellation affordance.
  await composer.fill("/export");
  await expect(page.getByRole("listbox", { name: "Slash commands" })).toBeVisible();
  await composer.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Exporting chat…" })).toBeVisible();
  await expect(cancel).toBeHidden();
  await app.evaluate(() => {
    (
      globalThis as unknown as { compactionCommandTest: { finishExport: () => void } }
    ).compactionCommandTest.finishExport();
  });
  await expect(composer).toBeEditable();
});

test("composer selector menus use opaque theme surfaces on hover and keyboard focus", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  // The deterministic local model has no effort selector. Mount the real component's
  // markup to exercise its hover/focus CSS against the shipped renderer stylesheet.
  // Render outside Playwright, whose JSX transform serializes component objects.
  const thinkingMarkup = execFileSync(
    process.execPath,
    [
      "--import",
      "tsx",
      "--input-type=module",
      "-e",
      `
    import { createElement } from "react";
    import { renderToStaticMarkup } from "react-dom/server";
    import { ThinkingControl } from "./renderer/components/thinking-control.tsx";
    process.stdout.write(renderToStaticMarkup(createElement(ThinkingControl, {
      level: "medium", levels: ["off", "low", "medium", "high"], onChange: () => undefined,
    })));
  `,
    ],
    { encoding: "utf8" },
  );
  await page.evaluate((markup) => {
    const host = document.createElement("div");
    host.id = "thinking-surface-fixture";
    host.style.cssText = "position:fixed;right:40px;bottom:180px;z-index:100";
    host.innerHTML = markup;
    document.body.append(host);
  }, thinkingMarkup);
  // A fresh install starts in No workspace, whose composer always shows the approvals chip.
  const permission = page.getByRole("button", { name: /^Approvals:/u });
  const access = page.getByRole("radiogroup", { name: "Approvals", exact: true });
  const thinking = page.getByRole("radiogroup", { name: "Gemini thinking level" });
  const selectedThinking = thinking.getByRole("radio", { name: "Thinking: medium effort" });
  for (const scheme of ["light", "dark"] as const) {
    const tokens = resolveThemeTokens(getPresetVariant("aiden", scheme), scheme);
    const expected = await page.evaluate((themeTokens) => {
      for (const [name, value] of Object.entries(themeTokens))
        document.documentElement.style.setProperty(name, value);
      const probe = document.createElement("div");
      probe.style.backgroundColor = "var(--surface-popover)";
      document.body.append(probe);
      const color = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return color;
    }, tokens);
    expect(expected).toMatch(/^rgb\(/u);
    await permission.click();
    await expect(access).toHaveCSS("background-color", expected);
    await expect(access).toHaveCSS("opacity", "1");
    await page.keyboard.press("Escape");
    await page.mouse.move(0, 0);
    await permission.focus();
    await permission.press("Enter");
    await expect(access).toHaveCSS("background-color", expected);
    await expect(access).toHaveCSS("opacity", "1");
    await page.keyboard.press("Escape");
    await selectedThinking.hover();
    await expect(thinking).toHaveCSS("background-color", expected);
    await selectedThinking.focus();
    await page.mouse.move(0, 0);
    await expect(thinking).toHaveCSS("background-color", expected);
    await expect(selectedThinking).toHaveCSS("outline-style", "solid");
    await page.locator("textarea").focus();
    await expect(thinking).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  }
});

async function seedPaletteChats({ app, page }: AidenE2e): Promise<void> {
  const workspaceId = await page.evaluate(() => localStorage.getItem("aiden-agent.workspaceId"));
  expect(workspaceId).toBeTruthy();
  await app.evaluate(({ ipcMain }, workspaceId) => {
    const chats = ["palette-chat-first", "palette-chat-second"].map((id) => ({
      id,
      workspaceId,
      title: "Repeated palette title",
      createdAt: 1_800_000_000_000,
      updatedAt: 1_800_000_000_000,
      messages: [
        {
          id: `message-${id}`,
          role: "user",
          content: `Opened ${id}`,
          createdAt: 1_800_000_000_000,
        },
      ],
    }));
    ipcMain.removeHandler("chats:list");
    ipcMain.handle("chats:list", () => chats);
    ipcMain.removeHandler("chats:get");
    ipcMain.handle("chats:get", (_event, id) => ({
      chat: chats.find((chat) => chat.id === id) ?? null,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }));
    ipcMain.removeHandler("chats:getWindow");
    ipcMain.handle("chats:getWindow", (_event, id) => {
      const matched = chats.find((chat) => chat.id === id) ?? null;
      return {
        chat: matched,
        hasOlder: false,
        hasNewer: false,
        totalMessageCount: matched ? matched.messages.length : 0,
        windowStartIndex: 0,
        revision: matched ? `${matched.updatedAt}:${matched.messages.length}` : "0:0",
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    });
    ipcMain.removeHandler("chats:search");
    ipcMain.handle("chats:search", (_event, id, rawQuery: string) => {
      const matched = chats.find((chat) => chat.id === id) ?? null;
      const needle = rawQuery.toLowerCase();
      if (!matched || !needle) {
        return { totalMatches: 0, truncated: false, matches: [] };
      }
      const matches: Array<{
        messageId: string;
        messageIndex: number;
        matchIndexInMessage: number;
      }> = [];
      matched.messages.forEach((message, messageIndex) => {
        const haystack = message.content.toLowerCase();
        let offset = 0;
        let matchIndexInMessage = 0;
        while ((offset = haystack.indexOf(needle, offset)) !== -1) {
          matches.push({ messageId: message.id, messageIndex, matchIndexInMessage });
          matchIndexInMessage += 1;
          offset += needle.length;
        }
      });
      return { totalMatches: matches.length, truncated: false, matches };
    });
  }, workspaceId);
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();
}

test("holding Command reveals chat shortcuts and typing outside a field lands in the composer", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);

  const hints = page.locator('[data-chat-shortcut-hint="true"]');
  await page.locator("body").click({ position: { x: 1, y: 1 } });
  const hintPrefix = process.platform === "darwin" ? "⌘" : "Ctrl+";
  await page.keyboard.down(PRIMARY_MODIFIER);
  await expect(hints).toHaveCount(2);
  await expect(hints.nth(0)).toHaveText(`${hintPrefix}1`);
  await expect(hints.nth(1)).toHaveText(`${hintPrefix}2`);
  await page.keyboard.up(PRIMARY_MODIFIER);
  await expect(hints).toHaveCount(0);

  // A quick chord must not flash the badges.
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(page.getByText(/^Opened palette-chat-/u)).toBeVisible();
  await expect(hints).toHaveCount(0);

  const composer = page.locator("textarea");
  await expect(composer).toBeVisible();
  await composer.fill("");
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.keyboard.type("hi there");
  await expect(composer).toBeFocused();
  await expect(composer).toHaveValue("hi there");

  // A redirected "/" typed before existing draft text opens the slash palette
  // at the restored caret, not at the end of the draft.
  await composer.fill(" later");
  await composer.evaluate((element: HTMLTextAreaElement) => {
    element.setSelectionRange(0, 0);
    element.blur();
  });
  await page.keyboard.press("/");
  await expect(composer).toBeFocused();
  await expect(composer).toHaveValue("/ later");
  expect(await composer.evaluate((element: HTMLTextAreaElement) => element.selectionStart)).toBe(1);
  const slashCommands = page.getByRole("listbox", { name: "Slash commands" });
  await expect(slashCommands.getByRole("option", { name: /^Choose model/u })).toBeVisible();
  await composer.press("Escape");
  await composer.fill("hi there");

  // Space activates a focused control instead of being redirected, and
  // ordinary typing inside another text field stays in that field.
  const modelPicker = page.getByRole("button", { name: /^Selected model:/u });
  await modelPicker.focus();
  await page.keyboard.press("Space");
  const agentSlider = page.getByRole("slider", { name: "Agent Slider" });
  await expect(agentSlider).toBeFocused();
  // Typing on the slider opens the model list with the key already in its filter.
  await page.keyboard.type("zz");
  const modelFilter = page.getByRole("combobox", { name: "Chat model" });
  await expect(modelFilter).toBeFocused();
  await expect(modelFilter).toHaveValue("zz");
  await expect(composer).toHaveValue("hi there");
  await page.keyboard.press("Escape");
  await expect(modelFilter).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(agentSlider).toBeHidden();

  // Disclosure summaries (activity feed, subagent detail) toggle on Space too.
  await page.evaluate(() => {
    const details = document.createElement("details");
    details.id = "type-focus-disclosure-fixture";
    details.innerHTML = "<summary>Disclosure</summary><p>Body</p>";
    details.style.cssText = "position:fixed;left:320px;top:80px;z-index:100";
    document.body.append(details);
  });
  const disclosure = page.locator("#type-focus-disclosure-fixture");
  await disclosure.locator("summary").focus();
  await page.keyboard.press("Space");
  await expect(disclosure).toHaveAttribute("open", "");
  await expect(composer).toHaveValue("hi there");
});

test("an Agent Slider stop sets the model the next message runs on", async ({ aiden }) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  type Ipc = { invoke<T>(channel: string, ...args: unknown[]): Promise<T> };
  // A second ready model to put on a stop.
  await page.evaluate(async () => {
    const ipc = (window as unknown as { aidenAPI: { ipc: Ipc } }).aidenAPI.ipc;
    const providers = await ipc.invoke<{ id: string; models: string[] }[]>("providers:list");
    const lmStudioProvider = providers.find((provider) => provider.id === "custom:lmstudio")!;
    await ipc.invoke("providers:save", {
      ...lmStudioProvider,
      models: [...lmStudioProvider.models, "aiden-e2e-second"],
    });
  });
  // The composer read the providers before the save; read them again.
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();

  // Onboarding seeded Fast / Balanced / Smart around the connected model.
  const modelPicker = page.getByRole("button", { name: /^Selected model:/u });
  await expect(modelPicker).toHaveAttribute(
    "aria-label",
    /, Balanced on the Agent Slider\. Choose a model\.$/u,
  );
  await modelPicker.click();
  const agentSlider = page.getByRole("slider", { name: "Agent Slider" });
  await expect(agentSlider).toHaveAttribute("aria-valuenow", "2");

  // Smart has no model yet: choosing it asks for one instead of moving the chat.
  await page.locator('[data-agent-slider-stop="2"]').click();
  await expect(page.getByRole("heading", { name: "Choose a model for Smart" })).toBeVisible();
  await page
    .getByRole("listbox", { name: "Suggestions" })
    .getByRole("option")
    .filter({ hasText: /second/iu })
    .first()
    .click();
  await expect(modelPicker).toHaveAttribute("aria-label", /Smart on the Agent Slider/u);

  const prompt = "Agent Slider test: which model answers this?";
  const reply = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [],
    finalText: "The Smart stop's model.",
  });
  await page.locator("textarea").first().fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
  await expect.poll(() => reply.completed).toBe(true);
  const completion = lmStudio.requests
    .filter((request) => request.method === "POST" && request.url === "/v1/chat/completions")
    .pop();
  expect((completion?.body as { model?: string } | null)?.model).toBe("aiden-e2e-second");
  await expect(modelPicker).toHaveAttribute("aria-label", /Smart on the Agent Slider/u);
});

test("sent user prompts can be selected with the pointer", async ({ aiden }) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);

  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  const prompt = page.getByText(/^Opened palette-chat-/u);
  await expect(prompt).toBeVisible();
  const expected = (await prompt.textContent()) ?? "";

  const box = await prompt.boundingBox();
  expect(box).toBeTruthy();
  const y = box!.y + box!.height / 2;
  await page.mouse.move(box!.x + 1, y);
  await page.mouse.down();
  await page.mouse.move(box!.x + box!.width - 1, y, { steps: 8 });
  await page.mouse.up();

  const selected = await page.evaluate(() => window.getSelection()?.toString() ?? "");
  expect(selected.length).toBeGreaterThan(expected.length / 2);
  expect(expected).toContain(selected.trim());
});

test("chats can be moved between, opened from their menu and deleted from the keyboard alone", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);
  const first = page.getByText("Opened palette-chat-first", { exact: true });
  const second = page.getByText("Opened palette-chat-second", { exact: true });

  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(first).toBeVisible();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+2`);
  await expect(second).toBeVisible();
  // ⌘[ and ⌘] walk the history, even from the message box.
  await page.locator("textarea").focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+BracketLeft`);
  await expect(first).toBeVisible();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+BracketRight`);
  await expect(second).toBeVisible();

  // Shift+F10 opens the open chat's row menu where the row is.
  const row = page.locator('aside button[aria-current="page"]', {
    hasText: "Repeated palette title",
  });
  await row.focus();
  await page.keyboard.press("Shift+F10");
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitem", { name: "Rename", exact: true })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Delete", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();

  // The row's ••• button is a keyboard stop with the same items.
  await row.focus();
  await page.keyboard.press("Tab");
  const more = row.locator("xpath=following-sibling::button");
  await expect(more).toHaveAccessibleName("More for Repeated palette title");
  await expect(more).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(menu.getByRole("menuitem", { name: "Delete", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");

  // ⌘K reaches chat actions and places.
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  await palette.getByRole("combobox").fill("Delete chat");
  await palette.getByRole("combobox").press("Enter");
  await expect(palette).toBeHidden();
  const confirm = page.getByRole("alertdialog", { name: "Delete this chat?" });
  await expect(confirm).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(confirm).toBeHidden();
  await expect(second).toBeVisible();

  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  await palette.getByRole("combobox").fill("Search settings");
  await palette.getByRole("combobox").press("Enter");
  const settingsSearch = palette.getByRole("combobox", { name: "Search settings" });
  await settingsSearch.fill("Control this device");
  await expect(
    palette.getByRole("option").filter({ hasText: "Control this device" }),
  ).toContainText("Connections");
  await settingsSearch.fill("");
  await settingsSearch.press("Backspace");
  await palette.getByRole("combobox", { name: "Search commands" }).fill("Go to Scheduled");
  await palette.getByRole("combobox").press("Enter");
  await expect(page.getByText("Scheduled tasks", { exact: true }).first()).toBeVisible();
  await expect(second).toBeHidden();
  await page.locator("body").focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+BracketLeft`);
  await expect(second).toBeVisible();
});

test("F6 moves between areas, arrows move through the chat list, and Command+F finds text in the chat", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);
  const first = page.getByText("Opened palette-chat-first", { exact: true });
  const second = page.getByText("Opened palette-chat-second", { exact: true });
  // Chat keys work from the message box, where focus usually is.
  await page.locator("textarea").focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(first).toBeVisible();

  // ⇧F6 from the message box goes back to the conversation, then the sidebar's open chat.
  const message = page.locator("textarea");
  await message.focus();
  await page.keyboard.press("Shift+F6");
  await expect(page.getByRole("region", { name: "Conversation" })).toBeFocused();
  await page.keyboard.press("Shift+F6");
  const openRow = page.locator('aside button[aria-current="page"]', {
    hasText: "Repeated palette title",
  });
  await expect(openRow).toBeFocused();

  // The chat list is one Tab stop; ↓ moves to the next chat and ↩ opens it.
  await page.keyboard.press("ArrowDown");
  const nextRow = page.locator("aside button[data-roving-item]:focus", {
    hasText: "Repeated palette title",
  });
  await expect(nextRow).toHaveCount(1);
  await expect(nextRow).not.toHaveAttribute("aria-current", "page");
  await page.keyboard.press("Enter");
  await expect(second).toBeVisible();

  // F6 from the sidebar reaches the conversation, and then the message box.
  await openRow.focus();
  await page.keyboard.press("F6");
  await expect(page.getByRole("region", { name: "Conversation" })).toBeFocused();
  await page.keyboard.press("F6");
  await expect(message).toBeFocused();

  // Command+F opens Find in chat; Esc closes it and the message box has focus again.
  await page.keyboard.press(`${PRIMARY_MODIFIER}+f`);
  const find = page.getByRole("searchbox", { name: "Find in chat" });
  await expect(find).toBeFocused();
  await find.fill("palette-chat");
  await expect(page.getByRole("search", { name: "Find in chat" }).getByRole("status")).toHaveText(
    "1 of 1",
  );
  await find.fill("nothing like this");
  await expect(page.getByRole("search", { name: "Find in chat" }).getByRole("status")).toHaveText(
    "No matches",
  );
  await page.keyboard.press("Escape");
  await expect(find).toBeHidden();
  await expect(message).toBeFocused();
});

test("the chat list searches by typing, selects a run with Shift+arrows and deletes it from the bulk bar", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  const workspaceId = await page.evaluate(() => localStorage.getItem("aiden-agent.workspaceId"));
  expect(workspaceId).toBeTruthy();
  await app.evaluate(({ ipcMain }, workspaceId) => {
    const chats = ["Kilo plan", "Lima notes", "Mike draft", "Nova review"].map((title, index) => ({
      id: `collection-chat-${index}`,
      workspaceId,
      title,
      createdAt: 1_800_000_000_000 - index * 60_000,
      updatedAt: 1_800_000_000_000 - index * 60_000,
      messages: [
        {
          id: `collection-message-${index}`,
          role: "user",
          content: `Opened ${title}`,
          createdAt: 1_800_000_000_000,
        },
      ],
    }));
    ipcMain.removeHandler("chats:list");
    ipcMain.handle("chats:list", () => chats);
    ipcMain.removeHandler("chats:get");
    ipcMain.handle("chats:get", (_event, id) => ({
      chat: chats.find((chat) => chat.id === id) ?? null,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }));
    ipcMain.removeHandler("chats:getWindow");
    ipcMain.handle("chats:getWindow", (_event, id) => {
      const matched = chats.find((chat) => chat.id === id) ?? null;
      return {
        chat: matched,
        hasOlder: false,
        hasNewer: false,
        totalMessageCount: matched ? matched.messages.length : 0,
        windowStartIndex: 0,
        revision: matched ? `${matched.updatedAt}:${matched.messages.length}` : "0:0",
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    });
    ipcMain.removeHandler("chats:remove");
    ipcMain.handle("chats:remove", (_event, id) => {
      const index = chats.findIndex((chat) => chat.id === id);
      if (index >= 0) chats.splice(index, 1);
    });
  }, workspaceId);
  await page.reload();
  const message = page.locator("textarea");
  await expect(message).toBeVisible();
  await message.focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(page.getByText("Opened Kilo plan", { exact: true })).toBeVisible();

  // From the message box to the conversation, then the sidebar's open chat.
  await message.focus();
  await page.keyboard.press("Shift+F6");
  await page.keyboard.press("Shift+F6");
  const focusedRow = page.locator("aside button[data-roving-item]:focus");
  await expect(focusedRow).toHaveText(/Kilo plan/u);

  // Typing a title's first letter moves to it instead of the message box.
  await page.keyboard.press("m");
  await expect(focusedRow).toHaveText(/Mike draft/u);
  await expect(message).toHaveValue("");

  // ⇧↓ selects from the focused chat; two or more show the bar, Esc clears it.
  const bar = page.getByRole("group", { name: "Selected chats" });
  await page.keyboard.press("Shift+ArrowDown");
  await expect(focusedRow).toHaveText(/Nova review/u);
  await expect(bar.getByRole("status")).toHaveText("2 selected");
  await page.keyboard.press("Escape");
  await expect(bar).toBeHidden();
  await page.keyboard.press("Shift+ArrowUp");
  await expect(bar.getByRole("status")).toHaveText("2 selected");
  await expect(page.locator("aside [data-in-selection='true']")).toHaveText([
    /Mike draft/u,
    /Nova review/u,
  ]);

  await bar.getByRole("button", { name: "Delete" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete 2 chats?" });
  await expect(confirm).toContainText("Mike draft");
  await expect(confirm).toContainText("Nova review");
  await confirm.getByRole("button", { name: "Delete" }).click();
  await expect(confirm).toBeHidden();
  await expect(
    page.locator("aside button[data-roving-item]", { hasText: "Mike draft" }),
  ).toHaveCount(0);
  await expect(
    page.locator("aside button[data-roving-item]", { hasText: "Nova review" }),
  ).toHaveCount(0);
  await expect(bar).toBeHidden();
  // The deleted run was last, so focus lands on the chat before it.
  await expect(focusedRow).toHaveText(/Lima notes/u);
});

test("saved focus-navigation shortcuts take priority and disabling restores the built-in key", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(page.getByText("Opened palette-chat-first", { exact: true })).toBeVisible();
  const message = page.locator('[data-focus-region="composer"] textarea');
  const palette = page.locator("[data-command-palette-content]");
  for (const [binding, key] of [
    ["Alt+Up", "Alt+ArrowUp"],
    ["Shift+F6", "Shift+F6"],
  ]) {
    await page.evaluate(async (binding) => {
      await window.aidenAPI.ipc.invoke("shortcut:set", { commandId: "model.change", binding });
    }, binding);
    await message.focus();
    await page.keyboard.press(key);
    await expect(palette.getByRole("combobox", { name: "Search Models" })).toBeFocused();
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await expect(palette).toBeHidden();
  }
  await page.evaluate(async () => {
    await window.aidenAPI.ipc.invoke("shortcut:set", { commandId: "model.change", disabled: true });
  });
  await message.focus();
  await page.keyboard.press("Shift+F6");
  await expect(page.getByRole("region", { name: "Conversation" })).toBeFocused();
  await expect(palette).toBeHidden();
});

test("Command+/ lists every key, and the menu bar's Help, Go and Chat items show keys and grey out what can't run", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  // Setup finishes with the message box ready to type in.
  const message = page.locator('[data-focus-region="composer"] textarea');
  await expect(message).toBeFocused();

  await page.keyboard.press(`${PRIMARY_MODIFIER}+/`);
  const sheet = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(sheet.getByRole("heading", { name: "Moving around" })).toBeVisible();
  await expect(sheet.getByRole("searchbox", { name: "Search keyboard shortcuts" })).toBeFocused();
  await page.keyboard.type("F6");
  await expect(sheet.getByRole("listitem")).toHaveText([/Next \/ previous area/u]);
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
  await expect(message).toBeFocused();

  const menuItem = (menu: string, label: string) =>
    app.evaluate(
      ({ Menu }, [menuLabel, itemLabel]) => {
        const top = Menu.getApplicationMenu()?.items.find((item) => item.label === menuLabel);
        const item = top?.submenu?.items.find((entry) => entry.label === itemLabel);
        return item ? { enabled: item.enabled, accelerator: item.accelerator ?? null } : null;
      },
      [menu, label] as const,
    );
  // The menu shows Aiden's ⌘/ (Ctrl+/ off a Mac).
  expect(await menuItem("Help", "Keyboard Shortcuts")).toEqual({
    enabled: true,
    accelerator: process.platform === "darwin" ? "Command+/" : "CommandOrControl+/",
  });
  expect(await menuItem("Go", "Back")).not.toBeNull();
  await expect.poll(async () => (await menuItem("Chat", "Find in Chat"))?.enabled).toBe(true);
  // No reply is coming, so there's nothing to stop.
  await expect.poll(async () => (await menuItem("Chat", "Stop Reply"))?.enabled).toBe(false);

  // Choosing the menu item opens the same list.
  await app.evaluate(({ Menu }) => {
    const help = Menu.getApplicationMenu()?.items.find((item) => item.label === "Help");
    help?.submenu?.items.find((entry) => entry.label === "Keyboard Shortcuts")?.click();
  });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

test("Find in chat brings each match into view, even far apart in one tall code block", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  const workspaceId = await page.evaluate(() => localStorage.getItem("aiden-agent.workspaceId"));
  await app.evaluate(({ ipcMain }, workspaceId) => {
    const lines = Array.from({ length: 150 }, (_, index) => `line ${index + 1}`);
    lines[1] = "needle near the top";
    lines[148] = "needle near the bottom";
    const chat = {
      id: "find-tall-block",
      workspaceId,
      title: "Tall code block",
      createdAt: 1_800_000_000_000,
      updatedAt: 1_800_000_000_000,
      messages: [
        { id: "find-u1", role: "user", content: "Show the log", createdAt: 1_800_000_000_000 },
        {
          id: "find-a1",
          role: "assistant",
          content: `Here it is:\n\n\`\`\`\n${lines.join("\n")}\n\`\`\``,
          createdAt: 1_800_000_000_001,
        },
      ],
    };
    ipcMain.removeHandler("chats:list");
    ipcMain.handle("chats:list", () => [chat]);
    ipcMain.removeHandler("chats:get");
    ipcMain.handle("chats:get", () => ({
      chat,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }));
    ipcMain.removeHandler("chats:getWindow");
    ipcMain.handle("chats:getWindow", () => ({
      chat,
      hasOlder: false,
      hasNewer: false,
      totalMessageCount: chat.messages.length,
      windowStartIndex: 0,
      revision: `${chat.updatedAt}:${chat.messages.length}`,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }));
    ipcMain.removeHandler("chats:search");
    ipcMain.handle("chats:search", (_event, _id, rawQuery: string) => {
      const needle = String(rawQuery ?? "").toLowerCase();
      if (!needle.trim()) return { totalMatches: 0, truncated: false, matches: [] };
      const matches: Array<{
        messageId: string;
        messageIndex: number;
        matchIndexInMessage: number;
      }> = [];
      chat.messages.forEach((message, messageIndex) => {
        const hay = message.content.toLowerCase();
        let matchIndexInMessage = 0;
        let offset = 0;
        while (offset <= hay.length - needle.length) {
          const found = hay.indexOf(needle, offset);
          if (found < 0) break;
          matches.push({ messageId: message.id, messageIndex, matchIndexInMessage });
          matchIndexInMessage += 1;
          offset = found + needle.length;
        }
      });
      return { totalMatches: matches.length, truncated: false, matches };
    });
  }, workspaceId);
  await page.reload();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(page.getByText("line 75", { exact: false }).first()).toBeAttached();

  // True when the painted current match sits inside the visible conversation.
  const currentMatchVisible = () =>
    page.evaluate(() => {
      const highlight = (CSS as unknown as { highlights: Map<string, Set<Range>> }).highlights.get(
        "aiden-find-current",
      );
      const range = highlight ? [...highlight][0] : undefined;
      const scrollport = document.querySelector<HTMLElement>('[data-focus-region="chat"]');
      if (!range || !scrollport) return false;
      const match = range.getBoundingClientRect();
      const box = scrollport.getBoundingClientRect();
      return match.height > 0 && match.top >= box.top && match.bottom <= box.bottom;
    });

  await page.locator("textarea").focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+f`);
  const find = page.getByRole("searchbox", { name: "Find in chat" });
  await find.fill("needle");
  const status = page.getByRole("search", { name: "Find in chat" }).getByRole("status");
  await expect(status).toHaveText("1 of 2");
  await expect.poll(currentMatchVisible).toBe(true);
  await find.press("Enter");
  await expect(status).toHaveText("2 of 2");
  await expect.poll(currentMatchVisible).toBe(true);
  await find.press("Shift+Enter");
  await expect(status).toHaveText("1 of 2");
  await expect.poll(currentMatchVisible).toBe(true);
});

// Human-readable palette labels may legitimately collide. Keyboard selection
// must target the underlying chat/model identity, not the label string.
test("command palette selects each chat with identical labels independently", async ({ aiden }) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  await seedPaletteChats(aiden);
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  await palette.getByRole("combobox").fill("Search chats");
  await palette.getByRole("option", { name: "Search chats" }).click();
  const search = palette.getByRole("combobox", { name: "Search chats" });
  await search.fill("palette-chat");
  await expect(palette.getByRole("option")).toHaveCount(2);
  await search.fill("chat-first");
  await expect(palette.getByRole("option")).toHaveCount(0);
  await search.fill("Repeated palette title");
  const rows = palette.getByRole("option");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  await search.press("ArrowDown");
  await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(rows.nth(0)).toHaveAttribute("aria-selected", "false");
  await expect(search).toHaveAttribute(
    "aria-activedescendant",
    (await rows.nth(1).getAttribute("id")) as string,
  );

  // Background title/activity updates must refresh cmdk's search index while
  // the palette stays open, including when the current query stops matching.
  const updatedAt = Date.UTC(2035, 0, 1, 12);
  await app.evaluate(({ BrowserWindow }, updatedAt) => {
    for (const window of BrowserWindow.getAllWindows()) {
      window.webContents.send("chats:metadata-updated", {
        chatId: "palette-chat-second",
        title: "Zebra orchard renamed",
        updatedAt,
      });
    }
  }, updatedAt);
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toHaveText(/Repeated palette title/u);
  await search.fill("Zebra orchard renamed");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toHaveText(/Zebra orchard renamed/u);
  await expect(rows.first()).toHaveAttribute("aria-selected", "true");
  // Chats match on title, workspace, or exact/4+-char ID prefix: dates and
  // non-prefix ID substrings find nothing.
  await search.fill(await page.evaluate((time) => new Date(time).toLocaleString(), updatedAt));
  await expect(rows).toHaveCount(0);
  await search.fill("chat-second");
  await expect(rows).toHaveCount(0);
  await search.fill("palette-chat-second");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toHaveText(/Zebra orchard renamed/u);
  await search.fill("Zebra orchard renamed");
  await expect(rows).toHaveCount(1);
  await search.fill("");
  await search.press("ArrowDown");
  const renamed = palette.getByRole("option", { name: /Zebra orchard renamed/u });
  await expect(renamed).toHaveAttribute("aria-selected", "true");
  await expect(search).toHaveAttribute(
    "aria-activedescendant",
    (await renamed.getAttribute("id")) as string,
  );
  await expect(search).toBeFocused();
  await search.press("Enter");
  await expect(palette).toBeHidden();
  await expect(page.getByText("Opened palette-chat-second", { exact: true })).toBeVisible();
  await expect(page.getByText("Opened palette-chat-first", { exact: true })).toHaveCount(0);
});

test("command palette selects same-named models from distinct provider identities", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  await app.evaluate(({ ipcMain }) => {
    const providers = ["zzq-provider-first", "zzq-provider-second"].map((id) => ({
      id,
      kind: "openai",
      label: "Repeated provider",
      baseUrl: "http://127.0.0.1:1234/v1",
      models: ["repeated-model"],
      needsKey: false,
      hasKey: false,
      deployment: "local",
    }));
    // Startup reads the list and then the stale-catalog refresh; the renderer
    // keeps whichever answers last, so both must report the same inventory.
    ipcMain.removeHandler("providers:list");
    ipcMain.handle("providers:list", () => providers);
    ipcMain.removeHandler("providers:refreshIfStale");
    ipcMain.handle("providers:refreshIfStale", () => ({ providers, errors: [] }));
  });
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  await palette.getByRole("option", { name: "Change model" }).click();
  const search = palette.getByRole("combobox", { name: "Search models" });
  await search.fill("Repeated provider");
  await expect(palette.getByRole("option")).toHaveCount(2);
  await search.fill("zzq-provider");
  await expect(palette.getByRole("option")).toHaveCount(0);
  await search.fill("repeated-model");
  const rows = palette.getByRole("option");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  await search.press("ArrowDown");
  await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(rows.nth(0)).toHaveAttribute("aria-selected", "false");
  await search.press("ArrowUp");
  await expect(rows.nth(0)).toHaveAttribute("aria-selected", "true");
  await search.press("ArrowDown");
  await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
  const selectedId = await rows.nth(1).getAttribute("id");
  await app.evaluate(({ ipcMain, BrowserWindow }) => {
    const providers = ["zzq-provider-first", "zzq-provider-second"].map((id) => ({
      id,
      kind: "openai",
      label: id === "zzq-provider-second" ? "Renamed provider" : "Repeated provider",
      baseUrl: "http://127.0.0.1:1234/v1",
      models: ["repeated-model"],
      needsKey: false,
      hasKey: false,
      deployment: "local",
    }));
    ipcMain.removeHandler("providers:list");
    ipcMain.handle("providers:list", () => providers);
    for (const window of BrowserWindow.getAllWindows()) {
      window.webContents.send("app:config-externally-changed");
    }
  });
  const selected = palette.locator('[role="option"][aria-selected="true"]');
  await expect(selected).toHaveCount(1);
  await expect(selected).toHaveAttribute("id", selectedId as string);
  await expect(selected).toContainText("Renamed provider");
  await expect(search).toHaveAttribute("aria-activedescendant", selectedId as string);
  await search.press("Enter");
  await expect(palette).toBeHidden();
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("aiden-agent.providerId")))
    .toBe("zzq-provider-second");
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("aiden-agent.model")))
    .toBe("repeated-model");
});

test("command palette shows each model's and provider's own logo", async ({ aiden }) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  await app.evaluate(({ ipcMain }) => {
    // A 1x1 PNG stands in for a custom connection's own picture.
    const artwork = {
      mimeType: "image/png",
      dataBase64:
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
    };
    const providers = [
      {
        id: "zai",
        kind: "openai",
        label: "Z.AI",
        models: ["glm-5.3"],
        needsKey: true,
        hasKey: true,
        isBuiltin: true,
      },
      {
        id: "anthropic",
        kind: "openai",
        label: "Anthropic",
        models: ["claude-opus-4-1"],
        needsKey: true,
        hasKey: true,
        isBuiltin: true,
      },
      {
        id: "deepseek",
        kind: "openai",
        label: "DeepSeek",
        models: ["deepseek-chat"],
        needsKey: true,
        hasKey: false,
        isBuiltin: true,
      },
      {
        id: "custom:studio-box",
        kind: "openai",
        label: "Studio Box",
        baseUrl: "http://127.0.0.1:1234/v1",
        models: ["box-model"],
        needsKey: false,
        hasKey: false,
        artwork,
      },
    ];
    ipcMain.removeHandler("providers:list");
    ipcMain.handle("providers:list", () => providers);
    ipcMain.removeHandler("providers:refreshIfStale");
    ipcMain.handle("providers:refreshIfStale", () => ({ providers, errors: [] }));
  });
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  await palette.getByRole("option", { name: "Change model" }).click();
  await expect(palette.getByRole("combobox", { name: "Search models" })).toBeVisible();
  const row = (name: RegExp) => palette.getByRole("option", { name });
  await expect(row(/^GLM.5\.3/u).locator('[data-provider-icon="zai"]')).toBeVisible();
  // A Claude model wears Claude's mark, as in the chat's own model picker.
  await expect(row(/^Claude Opus/u).locator('[data-provider-icon="claude"]')).toBeVisible();
  await expect(row(/^Box Model/u).locator('[data-provider-icon="custom"]')).toBeVisible();
  // A provider that still needs setup is listed with its own logo too.
  await expect(row(/^DeepSeek models/u).locator('[data-provider-icon="deepseek"]')).toBeVisible();

  // Escape steps back to the command list.
  await page.keyboard.press("Escape");
  await palette.getByRole("option", { name: "Manage providers" }).click();
  await expect(palette.getByRole("combobox", { name: "Search providers" })).toBeVisible();
  await expect(row(/^Z\.AI/u).locator('[data-provider-icon="zai"]')).toBeVisible();
  await expect(row(/^Studio Box/u).locator('[data-provider-icon="custom"]')).toBeVisible();
});

for (const field of ["title", "timestamp"] as const) {
  test(`command palette preserves selected chat on live ${field} change`, async ({ aiden }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    await seedPaletteChats(aiden);
    await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
    const palette = page.locator("[data-command-palette-content]");
    await palette.getByRole("option", { name: "Search chats" }).click();
    const search = palette.getByRole("combobox", { name: "Search chats" });
    await search.fill("Repeated palette title");
    const rows = palette.getByRole("option");
    await expect(rows).toHaveCount(2);
    await search.press("ArrowDown");
    await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
    const selectedId = await rows.nth(1).getAttribute("id");
    await app.evaluate(({ BrowserWindow }, field) => {
      for (const window of BrowserWindow.getAllWindows()) {
        window.webContents.send("chats:metadata-updated", {
          chatId: "palette-chat-second",
          title: field === "title" ? "Repeated palette title renamed" : "Repeated palette title",
          updatedAt: field === "timestamp" ? Date.UTC(2035, 0, 1, 12) : 1_800_000_000_000,
        });
      }
    }, field);
    const selected = palette.locator('[role="option"][aria-selected="true"]');
    await expect(selected).toHaveCount(1);
    await expect(selected).toHaveAttribute("id", selectedId as string);
    if (field === "title") await expect(selected).toContainText("renamed");
    else await expect(selected).toContainText("2035");
    await expect(search).toHaveAttribute("aria-activedescendant", selectedId as string);
    // No query edit or arrow recovery between the update and activation.
    await search.press("Enter");
    await expect(palette).toBeHidden();
    await expect(page.getByText("Opened palette-chat-second", { exact: true })).toBeVisible();
    await expect(page.getByText("Opened palette-chat-first", { exact: true })).toHaveCount(0);
  });
}

for (const mode of [
  { command: "chat.search", label: "chats" },
  { command: "model.change", label: "models" },
  { command: "provider.manage", label: "providers" },
  { command: "settings.search", label: "settings" },
]) {
  test(`command palette direct ${mode.label} entry discards stale root selection`, async ({
    aiden,
  }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
    const palette = page.locator("[data-command-palette-content]");
    await palette.getByRole("combobox").fill("Toggle sidebar");
    await expect(palette.getByRole("option", { name: /Toggle sidebar/u })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await page.keyboard.press("Escape");
    await expect(palette).toBeHidden();
    await app.evaluate(({ BrowserWindow, ipcMain }, command) => {
      // Avoid any provider-network work: Enter only verifies the palette action.
      ipcMain.removeHandler("providers:refresh");
      ipcMain.handle("providers:refresh", () => ({ providers: [], errors: [] }));
      for (const window of BrowserWindow.getAllWindows()) {
        window.webContents.send("app:command", { commandId: command });
      }
    }, mode.command);
    const search = palette.getByRole("combobox", { name: `Search ${mode.label}` });
    await expect(search).toBeVisible();
    await expect(search).toHaveValue("");
    const selected = palette.locator('[role="option"][aria-selected="true"]');
    await expect(selected).toHaveCount(1);
    await expect(selected).toHaveAttribute("aria-disabled", "false");
    await search.press("Enter");
    if (mode.label === "providers") {
      await expect(
        page.getByText("Provider model catalogs refreshed", { exact: true }),
      ).toBeVisible();
    } else {
      await expect(palette).toBeHidden();
    }
  });
}

test("command palette clears hidden and disabled selection and reselects across back navigation", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await chooseFolderlessWorkspace(page);
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  const search = palette.getByRole("combobox");
  await search.fill("Toggle sidebar");
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  await search.fill("zzq-no-such-command");
  await expect(palette.getByRole("option")).toHaveCount(0);
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(0);
  await search.press("Enter");
  await expect(palette).toBeVisible();
  await search.fill("Open workspace in preferred editor");
  await expect(palette.getByRole("option").first()).toHaveAttribute("aria-disabled", "true");
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(0);
  await search.press("Enter");
  await expect(palette).toBeVisible();
  await search.fill("Search chats");
  await search.press("Enter");
  await expect(search).toHaveAttribute("aria-label", "Search chats");
  await expect(palette.getByRole("option", { name: /^New chat/u })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await search.press("Escape");
  await expect(search).toHaveAttribute("aria-label", "Search commands");
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  // Search chats is now the recent root command. Enter re-enters that mode,
  // and the next Enter activates its New chat default without arrow recovery.
  await expect(palette.getByRole("option", { name: "Search chats" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await search.press("Enter");
  await expect(search).toHaveAttribute("aria-label", "Search chats");
  await search.press("Enter");
  await expect(palette).toBeHidden();
});

test("command palette loads model results when settings resolve after providers", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  const settings = await page.evaluate(async () => {
    const { ipc } = (
      window as unknown as {
        aidenAPI: { ipc: { invoke(channel: string): Promise<Record<string, unknown>> } };
      }
    ).aidenAPI;
    const settings = await ipc.invoke("settings:get");
    delete settings.hiddenModelsByProvider;
    return settings;
  });
  await app.evaluate(({ ipcMain }, settings) => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    Object.assign(globalThis, { paletteReleaseSettings: release });
    ipcMain.removeHandler("settings:get");
    ipcMain.handle("settings:get", async () => {
      await gate;
      return settings;
    });
    const providers = ["first", "second"].map((id) => ({
      id: `late-settings-${id}`,
      kind: "openai",
      label: "Delayed settings provider",
      baseUrl: "http://127.0.0.1:1234/v1",
      models: ["readiness-model"],
      needsKey: false,
      hasKey: false,
      deployment: "local",
    }));
    // Startup reads the list and then the stale-catalog refresh; the renderer
    // keeps whichever answers last, so both must report the same inventory.
    ipcMain.removeHandler("providers:list");
    ipcMain.handle("providers:list", () => providers);
    ipcMain.removeHandler("providers:refreshIfStale");
    ipcMain.handle("providers:refreshIfStale", () => ({ providers, errors: [] }));
  }, settings);
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+k`);
  const palette = page.locator("[data-command-palette-content]");
  await palette.getByRole("option", { name: "Change model" }).click();
  const search = palette.getByRole("combobox", { name: "Search models" });
  await expect(search).toBeVisible();
  await expect(palette.getByText("Loading models…", { exact: true })).toBeHidden();
  await expect(palette.getByRole("option")).toHaveCount(0);
  await app.evaluate(() => {
    (globalThis as unknown as { paletteReleaseSettings: () => void }).paletteReleaseSettings();
  });
  await expect(palette.getByRole("option")).toHaveCount(2);
  await search.fill("Delayed settings provider");
  await expect(palette.getByRole("option")).toHaveCount(2);
  await expect(palette.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  await search.press("Enter");
  await expect(palette).toBeHidden();
});

test("command palette prefers matching provider actions over forced retries", async ({ aiden }) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  await app.evaluate(({ ipcMain }) => {
    const state = { listCalls: 0, refreshCalls: 0, releaseRefresh: () => {} };
    const refreshGate = new Promise<void>((resolve) => {
      state.releaseRefresh = resolve;
    });
    Object.assign(globalThis, { paletteProviderError: state });
    ipcMain.removeHandler("providers:list");
    ipcMain.handle("providers:list", () => {
      state.listCalls++;
      throw new Error("Intentional palette provider failure");
    });
    ipcMain.removeHandler("providers:refresh");
    ipcMain.handle("providers:refresh", async () => {
      state.refreshCalls++;
      await refreshGate;
      throw new Error("Intentional catalog refresh failure");
    });
  });
  await page.reload();
  await expect(page.locator("textarea")).toBeVisible();
  await app.evaluate(({ BrowserWindow }) => {
    for (const window of BrowserWindow.getAllWindows()) {
      window.webContents.send("app:command", { commandId: "provider.manage" });
    }
  });
  const palette = page.locator("[data-command-palette-content]");
  const search = palette.getByRole("combobox", { name: "Search providers" });
  const retry = palette.getByRole("option", { name: /Providers could not be loaded/u });
  const refresh = palette.getByRole("option", {
    name: /Refresh.*providers|Refresh provider catalogs/u,
  });
  await expect(retry).toBeVisible();
  await search.fill("Retry");
  await expect(retry).toHaveAttribute("aria-selected", "true");
  await search.fill("Refresh");
  // Activate immediately after editing, without waiting for selection or arrows.
  await search.press("Enter");
  await expect
    .poll(() =>
      app.evaluate(
        () =>
          (globalThis as unknown as { paletteProviderError: { refreshCalls: number } })
            .paletteProviderError.refreshCalls,
      ),
    )
    .toBe(1);
  // Refresh is disabled while busy, so the visible retry becomes the fallback.
  await expect(refresh).toHaveAttribute("aria-disabled", "true");
  await expect(retry).toHaveAttribute("aria-selected", "true");
  await search.fill("🧪 no matching palette result");
  await expect(retry).toHaveAttribute("aria-selected", "true");
  const callsBeforeRetry = await app.evaluate(
    () =>
      (globalThis as unknown as { paletteProviderError: { listCalls: number } })
        .paletteProviderError.listCalls,
  );
  await search.press("Enter");
  await expect
    .poll(() =>
      app.evaluate(
        () =>
          (globalThis as unknown as { paletteProviderError: { listCalls: number } })
            .paletteProviderError.listCalls,
      ),
    )
    .toBeGreaterThan(callsBeforeRetry);
  await search.fill("");
  await expect(retry).toHaveAttribute("aria-selected", "true");
  await search.fill("Refresh");
  await expect(retry).toHaveAttribute("aria-selected", "true");
  await app.evaluate(() => {
    (
      globalThis as unknown as { paletteProviderError: { releaseRefresh: () => void } }
    ).paletteProviderError.releaseRefresh();
  });
  await expect(refresh).toHaveAttribute("aria-disabled", "false");
  // The query is unchanged when Refresh becomes enabled. cmdk does not perform
  // its query-change auto-selection here; reconciliation must leave the fallback.
  await expect(refresh).toHaveAttribute("aria-selected", "true");
  await expect(retry).toHaveAttribute("aria-selected", "false");
  await search.press("Enter");
  await expect
    .poll(() =>
      app.evaluate(
        () =>
          (globalThis as unknown as { paletteProviderError: { refreshCalls: number } })
            .paletteProviderError.refreshCalls,
      ),
    )
    .toBe(2);
});

for (const mode of [
  { command: "chat.search", label: "chats", channel: "chats:list", ordinary: "New chat" },
  {
    command: "model.change",
    label: "models",
    channel: "providers:list",
    ordinary: "Aiden E2E Vision",
  },
]) {
  test(`command palette ${mode.label} retry fallback follows errors and recovery`, async ({
    aiden,
  }) => {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    const providers = await page.evaluate(() =>
      (
        window as unknown as { aidenAPI: { ipc: { invoke(channel: string): Promise<unknown> } } }
      ).aidenAPI.ipc.invoke("providers:list"),
    );
    await app.evaluate(
      ({ ipcMain }, { channel, providers }) => {
        const state = { recovered: false, calls: 0, release: () => {} };
        const gate = new Promise<void>((resolve) => {
          state.release = resolve;
        });
        // Initial provider loading gates the entire shell; let it reach error so
        // model mode can open. Chats loading leaves the palette shell available.
        if (channel === "providers:list") state.release();
        Object.assign(globalThis, { paletteRecovery: state });
        ipcMain.removeHandler(channel);
        ipcMain.handle(channel, async () => {
          state.calls++;
          await gate;
          if (!state.recovered) throw new Error("Intentional palette loading failure");
          return channel === "chats:list" ? [] : providers;
        });
      },
      { channel: mode.channel, providers },
    );
    await page.reload();
    // The composer waits on these reads; the shell and palette are available
    // while they are pending, which is the loading state under test.
    await expect(page.getByRole("button", { name: "Settings", exact: true })).toBeVisible({
      timeout: 15_000,
    });
    await app.evaluate(({ BrowserWindow }, command) => {
      for (const window of BrowserWindow.getAllWindows()) {
        window.webContents.send("app:command", { commandId: command });
      }
    }, mode.command);
    const palette = page.locator("[data-command-palette-content]");
    const search = palette.getByRole("combobox", { name: `Search ${mode.label}` });
    await search.fill("🧪 no matching palette result");
    const selected = palette.locator('[role="option"][aria-selected="true"]');
    if (mode.label === "chats") {
      await expect(palette.getByRole("option", { name: "Loading chats…" })).toHaveAttribute(
        "aria-disabled",
        "true",
      );
      await expect(selected).toHaveCount(0);
      await search.press("Enter");
      await expect(palette).toBeVisible();
      await app.evaluate(() => {
        (
          globalThis as unknown as { paletteRecovery: { release: () => void } }
        ).paletteRecovery.release();
      });
    }
    const retry = palette.getByRole("option", { name: /could not be loaded/u });
    await expect(retry).toHaveAttribute("aria-selected", "true", { timeout: 15_000 });
    await search.fill(mode.ordinary);
    if (mode.label === "chats") {
      await expect(palette.getByRole("option", { name: /^New chat/u })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await expect(retry).toHaveAttribute("aria-selected", "false");
    } else {
      // Model errors replace ordinary results; retry is the only enabled row.
      await expect(retry).toHaveAttribute("aria-selected", "true");
    }
    await search.fill("🧪 no matching palette result");
    await expect(retry).toHaveAttribute("aria-selected", "true");
    await app.evaluate(() => {
      (
        globalThis as unknown as { paletteRecovery: { recovered: boolean } }
      ).paletteRecovery.recovered = true;
    });
    await search.press("Enter");
    await expect(retry).toHaveCount(0);
    await expect(palette.getByRole("option")).toHaveCount(0);
    await expect(selected).toHaveCount(0);
    await search.fill(mode.ordinary);
    await expect(selected).toHaveCount(1);
    await search.press("Enter");
    await expect(palette).toBeHidden();
  });
}

test("a long prompt wraps inside its column, folds behind a chevron, and copies in full from the bubble's corner", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  await page.emulateMedia({ reducedMotion: "reduce" });
  // Narrow enough that one unbroken key is wider than the bubble's column.
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]!.setSize(1000, 760));
  const token = `umbrelmcp_${"63d71902b67b06ef".repeat(8)}`;
  const prompt = [
    `Add my Umbrel to the global MCP config. The auth header is Authorization: Bearer ${token}.`,
    // Taller than the window once expanded, so Find has to scroll to its match.
    ...Array.from(
      { length: 60 },
      (_, index) => `Step ${index + 1}: check the server and report what you find.`,
    ),
    "END-OF-PROMPT",
  ].join("\n");
  await page.locator("textarea").fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();

  const toggle = page.getByRole("button", { name: "Show full message" });
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  const bubble = page.locator("[data-user-message-bubble]").filter({ has: toggle });
  const body = page.locator(`[id="${await toggle.getAttribute("aria-controls")}"]`);

  const geometry = () =>
    bubble.evaluate((element) => {
      const column = element.closest(".chat-content-column")!.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      return {
        left: rect.left,
        right: rect.right,
        columnLeft: column.left,
        columnRight: column.right,
      };
    });
  const box = await geometry();
  expect(box.left, "the bubble never spills left of the transcript column").toBeGreaterThanOrEqual(
    box.columnLeft - 0.5,
  );
  expect(box.right).toBeLessThanOrEqual(box.columnRight + 0.5);

  const bodyHeight = () => body.evaluate((element) => element.getBoundingClientRect().height);
  const lineHeight = await body.evaluate((element) =>
    Number.parseFloat(getComputedStyle(element).lineHeight),
  );
  const folded = await bodyHeight();
  expect(folded, "folded to six lines").toBeLessThanOrEqual(lineHeight * 6 + 1);

  await toggle.click();
  const showLess = page.getByRole("button", { name: "Show less" });
  await expect(showLess).toHaveAttribute("aria-expanded", "true");
  await expect.poll(bodyHeight).toBeGreaterThan(folded + lineHeight * 4);
  await showLess.click();
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect.poll(bodyHeight).toBeLessThanOrEqual(lineHeight * 6 + 1);

  // Find selects a match in the hidden tail without focusing it; the fold opens so it shows.
  expect(
    await page.evaluate(() =>
      (
        window as unknown as {
          find(
            text: string,
            caseSensitive: boolean,
            backwards: boolean,
            wrapAround: boolean,
          ): boolean;
        }
      ).find("END-OF-PROMPT", false, false, true),
    ),
  ).toBe(true);
  await expect(showLess).toHaveAttribute("aria-expanded", "true");
  // The match itself ends up inside the transcript's viewport, not just unclipped.
  await expect
    .poll(() =>
      page.evaluate(() => {
        const selection = window.getSelection();
        const scroller = document.querySelector("[data-follow]");
        if (!selection || selection.rangeCount === 0 || !scroller) return false;
        const match = selection.getRangeAt(0).getBoundingClientRect();
        const view = scroller.getBoundingClientRect();
        return (
          selection.toString() === "END-OF-PROMPT" &&
          match.top >= view.top &&
          match.bottom <= view.bottom
        );
      }),
    )
    .toBe(true);
  await page.evaluate(() => window.getSelection()?.removeAllRanges());
  await showLess.click();
  await expect(toggle).toHaveAttribute("aria-expanded", "false");

  // Copy waits for the pointer (or focus inside the bubble, which the chevron
  // just had), then sits in the bubble's top-right corner.
  const copy = bubble.getByRole("button", { name: "Copy message" });
  await page.locator("textarea").focus();
  await page.mouse.move(0, 0);
  await expect.poll(() => copy.evaluate((element) => getComputedStyle(element).opacity)).toBe("0");
  await bubble.hover();
  await expect.poll(() => copy.evaluate((element) => getComputedStyle(element).opacity)).toBe("1");
  const bubbleBox = (await bubble.boundingBox())!;
  const copyBox = (await copy.boundingBox())!;
  expect(bubbleBox.x + bubbleBox.width - (copyBox.x + copyBox.width)).toBeLessThanOrEqual(12);
  expect(copyBox.y - bubbleBox.y).toBeLessThanOrEqual(12);
  await copy.click();
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(prompt);
});

// A fresh install starts in No workspace; mentions need a workspace folder.
test.describe("mentions in a workspace", () => {
  test.use({ workspaceSeed: true });

  test("@ in the composer picks a workspace file into one chip that Backspace removes whole", async ({
    aiden,
  }) => {
    const { page } = aiden;
    await writeFile(path.join(aiden.workspaceDir, "mention-target.md"), "# Notes\n");
    await finishLmStudioOnboarding(page);
    const composer = page.locator("textarea");
    const files = page.getByRole("listbox", { name: "Workspace files" });

    await composer.fill("see @mention-ta");
    await expect(files.getByRole("option", { name: /^mention-target\.md/u })).toBeVisible();
    await composer.press("Escape");
    await expect(files).toBeHidden();
    await expect(composer).toHaveValue("see @mention-ta");

    await composer.fill("");
    await composer.fill("see @mention-ta");
    await expect(files.getByRole("option", { name: /^mention-target\.md/u })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await composer.press("Enter");
    await expect(files).toBeHidden();
    await expect(composer).toHaveValue("see ");
    await expect(composer).toBeFocused();
    const chips = page.getByRole("list", { name: "Mentioned files" });
    await expect(chips.getByRole("listitem")).toHaveText(["@mention-target.md"]);

    await composer.evaluate((element: HTMLTextAreaElement) => element.setSelectionRange(0, 0));
    await composer.press("Backspace");
    await expect(chips).toHaveCount(0);
    await expect(composer).toHaveValue("see ");
  });
});

test("↑ in an empty composer shows message history with each previous reply and recalls prompts", async ({
  aiden,
}) => {
  const { app, page } = aiden;
  await finishLmStudioOnboarding(page);
  const workspaceId = await page.evaluate(() => localStorage.getItem("aiden-agent.workspaceId"));
  expect(workspaceId).toBeTruthy();
  await app.evaluate(({ ipcMain }, workspaceId) => {
    const seededChat = {
      id: "history-chat-1",
      workspaceId,
      title: "History demo",
      createdAt: 1_800_000_000_000,
      updatedAt: 1_800_000_120_000,
      messages: [
        { id: "h-u1", role: "user", content: "Plan the release", createdAt: 1_800_000_000_000 },
        {
          id: "h-a1",
          role: "assistant",
          content: "First reply with milestones.",
          createdAt: 1_800_000_010_000,
        },
        { id: "h-u2", role: "user", content: "Make it shorter", createdAt: 1_800_000_060_000 },
        {
          id: "h-a2",
          role: "assistant",
          content: "Compact two-step release summary.",
          createdAt: 1_800_000_070_000,
        },
      ],
    };
    ipcMain.removeHandler("chats:list");
    ipcMain.handle("chats:list", () => [seededChat]);
    ipcMain.removeHandler("chats:get");
    ipcMain.handle("chats:get", (_event, id) => ({
      chat: id === seededChat.id ? seededChat : null,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }));
    ipcMain.removeHandler("chats:getWindow");
    ipcMain.handle("chats:getWindow", (_event, id) => {
      const matched = id === seededChat.id ? seededChat : null;
      return {
        chat: matched,
        hasOlder: false,
        hasNewer: false,
        totalMessageCount: matched ? matched.messages.length : 0,
        windowStartIndex: 0,
        revision: matched ? `${matched.updatedAt}:${matched.messages.length}` : "0:0",
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    });
  }, workspaceId);
  await page.reload();
  const composer = page.locator("textarea");
  await expect(composer).toBeVisible();
  await expect(
    page.getByRole("complementary").getByRole("button", { name: "History demo", exact: true }),
  ).toBeVisible();
  await composer.focus();
  await page.keyboard.press(`${PRIMARY_MODIFIER}+1`);
  await expect(page.getByText("Compact two-step release summary.")).toBeVisible();

  await composer.focus();
  await composer.press("ArrowUp");
  const history = page.getByRole("listbox", { name: "Message history" });
  const replyPreview = page.locator("[data-composer-history-reply]");
  await expect(history).toBeVisible();
  await expect(composer).toHaveValue("Make it shorter");
  await expect(replyPreview).toContainText("Previous reply");
  await expect(replyPreview).toContainText("Compact two-step release summary.");

  // Stepping up moves to the older prompt and updates the paired reply preview.
  await composer.press("ArrowUp");
  await expect(composer).toHaveValue("Plan the release");
  await expect(replyPreview).toContainText("First reply with milestones.");

  // Escape closes history and restores the empty composer.
  await composer.press("Escape");
  await expect(history).toBeHidden();
  await expect(composer).toHaveValue("");

  // Reopen, step to the older prompt, and press Enter to keep it in the composer without sending.
  await composer.press("ArrowUp");
  await composer.press("ArrowUp");
  await composer.press("Enter");
  await expect(history).toBeHidden();
  await expect(composer).toHaveValue("Plan the release");
  await expect(composer).toBeFocused();
});
