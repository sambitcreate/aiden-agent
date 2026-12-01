// Live component cards end to end (design mode v2 Phase 6a, Scenarios A, B, E,
// F, G). Runs fully offline using tests/fixtures/design-live-components with
// node_modules symlinked to the repo's node_modules.

import { existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator, Page, TestInfo } from "@playwright/test";
import type { DesignBoardSnapshot } from "../../renderer/shared/design-app";
import { auditAccessibility } from "./axe-gate";
import {
  appIframe,
  chatIdFor,
  frameGroup,
  inside,
  LIVE_OFF,
  over,
  runCard,
  savedCanvas,
  seedFixture,
} from "./design-live-helpers";
import { hostResolverRules, nonLoopbackAddress, startHttpObserver, type HttpObserver } from "./design-live-observer";
import {
  chooseWorkspace,
  designCanvas,
  sendFirstMessage,
  setDisplayWidth,
  setWindowWidth,
  typeSlashCommand,
  WORKSPACE_NAME,
} from "./design-mode-helpers";
import { expect, finishLmStudioOnboarding, test, waitForToastsToClear, type AidenE2e } from "./fixtures";

const FIXTURE = fileURLToPath(new URL("../fixtures/design-live-components/", import.meta.url));
type Ipc = { aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } } };

const live = test.extend<{ external: HttpObserver }>({
  external: async ({ workspaceSeed: _seed }, use) => {
    const observer = await startHttpObserver(nonLoopbackAddress());
    await use(observer);
    await observer.close();
  },
  appArgs: async ({ external }, use) => {
    await use([
      hostResolverRules(external.host, external.port),
      ...(process.platform === "linux" ? ["--disable-seccomp-filter-sandbox"] : []),
    ]);
  },
});

live.use({ workspaceSeed: true });

const boardConsentCard = (page: Page) => page.locator('[data-consent-kind="board"]');
const liveChip = (page: Page) => page.getByRole("button", { name: /^Live app:/u });
const inspectButton = (page: Page) => designCanvas(page).getByRole("button", { name: "Inspect", exact: true });
const inspectorDialog = (page: Page) => page.getByRole("dialog", { name: /^Inspector, / });

async function boardSnapshot(page: Page, chatId: string): Promise<DesignBoardSnapshot> {
  return page.evaluate(
    (id) => (window as unknown as Ipc).aidenAPI.ipc.invoke<DesignBoardSnapshot>("designApp:boardStatus:get", id),
    chatId,
  );
}

/** Captures Light, Dark, and Berry screenshots into testInfo's output folder. */
async function shootThemes(page: Page, testInfo: TestInfo, name: string): Promise<void> {
  const variants: Array<{ label: string; mode: "light" | "dark"; preset?: string }> = [
    { label: "light", mode: "light" },
    { label: "dark", mode: "dark" },
    { label: "berry", mode: "dark", preset: "berry" },
  ];
  const original = await page.evaluate(() =>
    (window as unknown as Ipc).aidenAPI.ipc.invoke<Record<string, unknown>>("settings:getAppearance"),
  );
  for (const variant of variants) {
    await page.evaluate(
      ({ saved, next }) => {
        const modeObj = saved[next.mode] && typeof saved[next.mode] === "object" ? (saved[next.mode] as Record<string, unknown>) : {};
        return (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", {
          ...saved,
          mode: next.mode,
          ...(next.preset ? { [next.mode]: { ...modeObj, preset: next.preset } } : {}),
        });
      },
      { saved: original, next: variant },
    );
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", variant.mode);
    await page.screenshot({ path: testInfo.outputPath(`1440-${name}-${variant.label}.png`), animations: "disabled" });
  }
  await page.evaluate(
    (saved) => (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", saved),
    original,
  );
}

/** Opens design mode on the seeded component fixture without starting the app dev server. */
async function openComponentsChat(aiden: AidenE2e, title = "Design button components"): Promise<{ chatId: string }> {
  const { app, page, workspaceDir } = aiden;
  await seedFixture(workspaceDir, FIXTURE);
  await writeFile(path.join(workspaceDir, ".env"), "SECRET_TOKEN=must-not-leak-to-board\n", "utf8");
  await finishLmStudioOnboarding(page);
  await waitForToastsToClear(page);
  await setDisplayWidth(app, 1440);
  await setWindowWidth(app, page, 1440);
  await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
  await sendFirstMessage(page, title);
  const chatId = await chatIdFor(page, title);
  await typeSlashCommand(page, "/design");
  await expect(designCanvas(page)).toBeVisible();
  // Decline the app dev server prompt if it appeared so the app stays stopped (UI m4: waitFor instead of racy isVisible timeout).
  if (await runCard(page).waitFor({ state: "visible", timeout: 3_000 }).then(() => true, () => false)) {
    await runCard(page).getByRole("button", { name: "Not now" }).click();
  }
  return { chatId };
}

async function openComponentPicker(page: Page): Promise<Locator> {
  await designCanvas(page).getByRole("button", { name: "Add", exact: true }).click();
  const item = page.getByRole("menuitem", { name: /Component cards…/u });
  await expect(item).toBeVisible();
  await item.click();
  const dialog = page.getByRole("dialog", { name: "Add component cards" });
  await expect(dialog).toBeVisible();
  return dialog;
}

live(
  "Scenarios A & G: Discovery, consent, 6-live cap, zero repo cache writes, accessibility, and theme screenshots",
  async ({ aiden }, testInfo) => {
    const { page, workspaceDir } = aiden;
    const { chatId } = await openComponentsChat(aiden);

    // S411: board never auto-starts on design-mode entry.
    const initialBoards = await boardSnapshot(page, chatId);
    expect(initialBoards.boards).toHaveLength(0);
    await expect(boardConsentCard(page)).toHaveCount(0);

    // UI n1-R2: wait for design-mode entry's persisted canvas, then remove the stopped `/` app frame deterministically if present
    // so the 8 Button cards fill the shared 6-live cap cleanly (6 live + 2 Not live).
    await expect.poll(async () => (await savedCanvas(aiden.userDataDir)) !== undefined, { timeout: 10_000 }).toBe(true);
    const entryDoc = await savedCanvas(aiden.userDataDir);
    if (entryDoc?.frames.some((f) => f.kind === "app" && (f.route ?? "/") === "/")) {
      await expect(frameGroup(page, "/")).toBeVisible({ timeout: 10_000 });
      await frameGroup(page, "/").click();
      await page.keyboard.press("Backspace");
      await expect(frameGroup(page, "/")).toHaveCount(0);
    }

    // Open Add ▸ Component cards… and audit picker accessibility + capture themed screenshots.
    const picker = await openComponentPicker(page);
    await expect(picker.getByRole("option", { name: /Add all 8 cards · Button/u })).toBeVisible({ timeout: 15_000 });
    await auditAccessibility(page, { surface: "component-card-picker", include: '[role="dialog"]' });
    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6a-picker");

    // Add all 8 cards from Button.canvas.tsx -> board consent card appears with Not now focused.
    await picker.getByRole("button", { name: "Add 8 cards" }).click();
    const consent = boardConsentCard(page);
    await expect(consent).toBeVisible({ timeout: 20_000 });
    await expect(consent.getByRole("button", { name: "Not now" })).toBeFocused();
    await auditAccessibility(page, { surface: "board-consent-card", include: '[data-consent-kind="board"]' });
    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6a-consent");

    // Allow starts the board on 127.0.0.1 and updates the calm closed chip fallback.
    await consent.getByRole("button", { name: "Allow" }).click();
    await expect
      .poll(async () => (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase, { timeout: 60_000 })
      .toBe("running");
    const runningBoard = (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")!;
    expect(runningBoard.origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/u);
    await expect(liveChip(page)).toContainText(`Board · :${runningBoard.port}`);

    // Fit to screen so all 8 cards are inside the viewport: 6 live + 2 "Not live".
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();

    const allTitles = ["Primary", "Secondary", "Danger", "Ghost", "Disabled", "Loading", "Large", "ExtraSmall"];
    await expect
      .poll(async () => {
        let liveCount = 0;
        let notLiveCount = 0;
        for (const title of allTitles) {
          const group = frameGroup(page, title);
          if ((await group.locator("iframe[data-app-frame-id]").count()) > 0) {
            if (
              (await inside(page, title).locator('[data-setup-wrapper="v1"]').count()) > 0 &&
              (await inside(page, title).getByTestId("fixture-button").count()) > 0
            ) {
              liveCount += 1;
            }
          } else if ((await group.getByText("Not live").count()) > 0) {
            notLiveCount += 1;
          }
        }
        return { liveCount, notLiveCount };
      }, { timeout: 30_000 })
      .toEqual({ liveCount: 6, notLiveCount: 2 });

    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6a-cards");

    // UI B1 + M1: live component iframe starts inert, Enter enters it (drops inert + sets data-app-frame-entered), Esc leaves.
    let liveTitle: string | undefined;
    for (const title of allTitles) {
      if ((await frameGroup(page, title).locator("iframe[data-app-frame-id]").count()) > 0) {
        liveTitle = title;
        break;
      }
    }
    expect(liveTitle).toBeTruthy();
    const liveIframe = appIframe(page, liveTitle!);
    await expect(liveIframe).toHaveAttribute("inert", "");
    await expect(liveIframe).not.toHaveAttribute("data-app-frame-entered", "true");
    await frameGroup(page, liveTitle!).click();
    await page.keyboard.press("Enter");
    await expect(liveIframe).not.toHaveAttribute("inert", "");
    await expect(liveIframe).toHaveAttribute("data-app-frame-entered", "true");
    await page.keyboard.press("Escape");
    await expect(liveIframe).toHaveAttribute("inert", "");

    // Clicking a "Not live" card promotes it into the 6-live set.
    let cappedTitle: string | undefined;
    for (const title of allTitles) {
      if ((await frameGroup(page, title).getByText("Not live").count()) > 0) {
        cappedTitle = title;
        break;
      }
    }
    expect(cappedTitle).toBeTruthy();
    await frameGroup(page, cappedTitle!).click();
    await expect(inside(page, cappedTitle!).locator('[data-setup-wrapper="v1"]')).toBeVisible({ timeout: 20_000 });
    await expect(inside(page, cappedTitle!).getByTestId("fixture-button")).toBeVisible({ timeout: 20_000 });

    // B2: zero repo cache writes (both .vite-cache and node_modules/.vite untouched).
    expect(existsSync(path.join(workspaceDir, ".vite-cache"))).toBe(false);
    expect(existsSync(path.join(workspaceDir, "node_modules", ".vite"))).toBe(false);
  },
);

live(
  "Scenario B: HMR updates, setup HMR, Inspect, Code tab, Error card, and localhost containment",
  async ({ aiden, external }) => {
    const { page, workspaceDir } = aiden;
    const { chatId } = await openComponentsChat(aiden, "Inspect and HMR components");

    // Place Primary, ExternalFetch, and ThrowingCard via picker.
    const picker1 = await openComponentPicker(page);
    await picker1.getByRole("option", { name: /^Primary/u }).click();
    await picker1.getByRole("button", { name: "Add" }).click();

    await expect(boardConsentCard(page)).toBeVisible({ timeout: 20_000 });
    await boardConsentCard(page).getByRole("button", { name: "Allow" }).click();
    await expect
      .poll(async () => (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase, { timeout: 60_000 })
      .toBe("running");

    const picker2 = await openComponentPicker(page);
    await picker2.getByRole("option", { name: /^ExternalFetch/u }).click();
    await picker2.getByRole("button", { name: "Add" }).click();

    const picker3 = await openComponentPicker(page);
    await picker3.getByRole("option", { name: /^ThrowingCard/u }).click();
    await picker3.getByRole("button", { name: "Add" }).click();

    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toHaveText("Don't click", { timeout: 30_000 });

    // Localhost containment: ExternalFetch is blocked, shows "1 blocked" badge on card, and observer sees zero requests (UI m5).
    await expect(inside(page, "ExternalFetch").getByTestId("fetch-status")).toHaveText("blocked", { timeout: 20_000 });
    await expect(frameGroup(page, "ExternalFetch").getByRole("button", { name: /1 blocked/u })).toBeVisible({ timeout: 10_000 });
    expect(external.counts.connections).toBe(0);
    expect(external.paths).toHaveLength(0);

    // ThrowingCard shows an error card / Fix with Aiden.
    await expect(frameGroup(page, "ThrowingCard").getByRole("button", { name: "Fix with Aiden" })).toBeVisible({ timeout: 20_000 });

    // HMR on component source and .aiden/canvas/setup.tsx updates Primary live and lights [data-updated-dot] (UI m5).
    const btnPath = path.join(workspaceDir, "src", "components", "Button.tsx");
    // check-aiden-rules: allow no-source-grep-test edits the temp fixture copy in workspaceDir to trigger Vite HMR, never reads production source
    const btnSrc = await readFile(btnPath, "utf8");
    await writeFile(btnPath, btnSrc.replace('data-testid="fixture-button"', 'data-testid="fixture-button" data-hmr="updated"'), "utf8");
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toHaveAttribute("data-hmr", "updated", { timeout: 20_000 });
    const updatedDot = frameGroup(page, "Primary").locator("[data-updated-dot]");
    await expect(updatedDot).toBeVisible({ timeout: 10_000 });
    await updatedDot.click();
    await expect(updatedDot).toHaveCount(0);

    const setupPath = path.join(workspaceDir, ".aiden", "canvas", "setup.tsx");
    // check-aiden-rules: allow no-source-grep-test edits the temp fixture copy in workspaceDir to trigger Vite HMR, never reads production source
    const setupSrc = await readFile(setupPath, "utf8");
    await writeFile(setupPath, setupSrc.replace('data-setup-wrapper="v1"', 'data-setup-wrapper="v2"'), "utf8");
    await expect(inside(page, "Primary").locator('[data-setup-wrapper="v2"]')).toBeVisible({ timeout: 20_000 });
    await expect(frameGroup(page, "Primary").locator("[data-updated-dot]")).toBeVisible({ timeout: 10_000 });

    // Code tab shows Button.canvas.tsx when Primary is selected.
    await frameGroup(page, "Primary").click();
    const showPanel = page.getByRole("button", { name: "Show side panel" });
    if (await showPanel.isVisible().catch(() => false)) await showPanel.click();
    await page.getByRole("radio", { name: "Code" }).click();
    await expect(page.getByText("src/components/Button.canvas.tsx")).toBeVisible({ timeout: 10_000 });
    await expect(page.getByLabel("Code", { exact: true })).toContainText("export function Primary");

    // Close side panel so Primary is unobstructed, then Inspect (X) resolves Button and src/components/Button.tsx.
    const hidePanel = page.getByRole("button", { name: "Hide side panel" });
    if (await hidePanel.isVisible().catch(() => false)) await hidePanel.click();
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await inspectButton(page).click();
    const pt = await over(page, "Primary", '[data-testid="fixture-button"]', { width: 260 });
    await page.mouse.move(pt.x, pt.y);
    await page.mouse.click(pt.x, pt.y);
    const dlg = inspectorDialog(page);
    await expect(dlg).toBeVisible({ timeout: 10_000 });
    await expect(dlg).toContainText(/Button/u);
    await expect(dlg).toContainText(/src\/components\/Button\.tsx/u);
  },
);

live(
  "Scenario E: Agent flow (components discovery, write auto-place, removal persistence, undo/redo, design_inspect)",
  async ({ aiden }) => {
    const { page, userDataDir, workspaceDir, lmStudio } = aiden;
    const { chatId } = await openComponentsChat(aiden, "Agent component cards flow");

    // Turn 1: agent inspects components, writes Badge.canvas.tsx (auto-placed), and starts board.
    const badgeContent = [
      'export const meta = { title: "Badge", width: 220, height: 120 };',
      'export function Default() { return <span data-testid="badge-default">New</span>; }',
      'export function Subtle() { return <span data-testid="badge-subtle">Draft</span>; }',
      "",
    ].join("\n");
    const prompt1 = "Discover components and write Badge.canvas.tsx";
    const s1 = lmStudio.enqueueToolScenario!({
      prompt: prompt1,
      calls: [
        { name: "design_app", arguments: { action: "components" } },
        { name: "write_file", arguments: { path: "src/components/Badge.canvas.tsx", content: badgeContent } },
      ],
      finalText: "Added Badge.canvas.tsx.",
    });
    const composer = page.locator("textarea").first();
    await composer.fill(prompt1);
    await composer.press("Enter");
    await expect.poll(() => s1.completed, { timeout: 30_000 }).toBe(true);
    expect(s1.error).toBeUndefined();

    // Auto-placed cards appear on canvas!
    await expect(frameGroup(page, "Default")).toBeVisible({ timeout: 15_000 });
    await expect(frameGroup(page, "Subtle")).toBeVisible({ timeout: 15_000 });

    // Start board via Default card's Start board button and approve consent.
    await frameGroup(page, "Default").getByRole("button", { name: "Start board" }).click();
    await expect(boardConsentCard(page)).toBeVisible({ timeout: 20_000 });
    await boardConsentCard(page).getByRole("button", { name: "Allow" }).click();
    await expect
      .poll(async () => (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase, { timeout: 60_000 })
      .toBe("running");
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await expect(inside(page, "Default").getByTestId("badge-default")).toHaveText("New", { timeout: 30_000 });

    // Remove Subtle -> persisted in removedComponentCards, editing file does not re-place it.
    await frameGroup(page, "Subtle").click();
    await page.keyboard.press("Backspace");
    await expect(frameGroup(page, "Subtle")).toHaveCount(0);
    await expect
      .poll(async () => {
        const doc = (await savedCanvas(userDataDir)) as unknown as { removedComponentCards?: string[] } | undefined;
        return doc?.removedComponentCards?.some((k) => k.includes("Badge.canvas.tsx") && k.includes("Subtle")) ?? false;
      }, { timeout: 10_000 })
      .toBe(true);

    // Undo brings Subtle back; Redo removes it again cleanly (M7).
    const mod = process.platform === "darwin" ? "Meta" : "Control";
    await page.keyboard.press(`${mod}+z`);
    await expect(frameGroup(page, "Subtle")).toBeVisible({ timeout: 10_000 });
    await page.keyboard.press(`${mod}+Shift+z`);
    await expect(frameGroup(page, "Subtle")).toHaveCount(0, { timeout: 10_000 });

    // Editing Badge.canvas.tsx directly on disk does not re-place removed Subtle (UI n6).
    await writeFile(
      path.join(workspaceDir, "src/components/Badge.canvas.tsx"),
      badgeContent.replace("New", "Updated"),
      "utf8",
    );
    await expect(inside(page, "Default").getByTestId("badge-default")).toHaveText("Updated", { timeout: 20_000 });
    await expect(frameGroup(page, "Subtle")).toHaveCount(0);

    // Agent calls design_inspect on live Default component card.
    const defaultId = (await savedCanvas(userDataDir))?.frames.find((f) => f.title === "Default")?.id;
    expect(defaultId).toBeTruthy();
    const prompt2 = "Inspect the Default badge card";
    const s2 = lmStudio.enqueueToolScenario!({
      prompt: prompt2,
      calls: [{ name: "design_inspect", arguments: { frameId: defaultId, selector: '[data-testid="badge-default"]' } }],
      finalText: "Inspected Default badge.",
    });
    await composer.fill(prompt2);
    await composer.press("Enter");
    await expect.poll(() => s2.completed, { timeout: 60_000 }).toBe(true);
    expect(s2.error).toBeUndefined();
    const inspectText = s2.results
      .map((result) => (typeof result.content === "string" ? result.content : JSON.stringify(result.content)))
      .join("\n");
    expect(inspectText).toContain(`Frame ${defaultId}`);
    // UI m5: assert actual inspected element text ("Updated") rather than matching fallback strings.
    expect(inspectText).toContain("Updated");
  },
);

live(
  "Scenario F: Kill switch AIDEN_DESIGN_LIVE=0 preserves stored cards as Live apps are off and hides Component cards…",
  async ({ aiden }) => {
    const { chatId } = await openComponentsChat(aiden, "Kill switch components");

    // Place a card while live is on.
    const picker = await openComponentPicker(aiden.page);
    await picker.getByRole("option", { name: /^Primary/u }).click();
    await picker.getByRole("button", { name: "Add" }).click();
    await expect(frameGroup(aiden.page, "Primary")).toBeVisible({ timeout: 15_000 });
    // Decline board consent so test closes cleanly before relaunch (UI m4: waitFor instead of racy isVisible timeout).
    if (await boardConsentCard(aiden.page).waitFor({ state: "visible", timeout: 5_000 }).then(() => true, () => false)) {
      await boardConsentCard(aiden.page).getByRole("button", { name: "Not now" }).click();
    }
    await expect
      .poll(async () => (await savedCanvas(aiden.userDataDir))?.frames.some((f) => f.kind === "component" && f.title === "Primary"), {
        timeout: 10_000,
      })
      .toBe(true);

    // Relaunch with AIDEN_DESIGN_LIVE=0.
    const page = await aiden.relaunch(undefined, LIVE_OFF);
    await setDisplayWidth(aiden.app, 1440);
    await setWindowWidth(aiden.app, page, 1440);
    await expect(designCanvas(page)).toBeVisible({ timeout: 20_000 });
    await expect(frameGroup(page, "Primary")).toBeVisible({ timeout: 15_000 });
    await expect(frameGroup(page, "Primary")).toContainText("Live apps are off");
    await expect(appIframe(page, "Primary")).toHaveCount(0);

    // Add ▸ Component cards… is absent.
    await designCanvas(page).getByRole("button", { name: "Add", exact: true }).click();
    const menu = page.getByRole("menu");
    await expect(menu).toBeVisible();
    await expect(menu.getByText(/Component cards/u)).toHaveCount(0);

    // Zero board process spawned: boardStatus:get explicitly refuses with UNAVAILABLE when AIDEN_DESIGN_LIVE=0 (UI m5, n2-R2).
    const boardGetError = await boardSnapshot(page, chatId).then(
      () => null,
      (error) => String(error),
    );
    expect(boardGetError).toContain("Live apps are not available.");
  },
);
