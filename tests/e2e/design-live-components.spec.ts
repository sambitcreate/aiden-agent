// Live component cards end to end (design mode v2 Phases 6a & 6b, Scenarios A,
// B, C, D, E, F, G). Runs fully offline using
// tests/fixtures/design-live-components and
// tests/fixtures/design-live-next-components.

import { existsSync } from "node:fs";
import { cp, mkdir, readFile, symlink, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator, Page, TestInfo } from "@playwright/test";
import { readBundledRunnerSpec } from "../../main/services/design-canvas/components/board-runtime-install";
import type { DesignBoardSnapshot } from "../../renderer/shared/design-app";
import type { DesignCanvas } from "../../renderer/shared/design-canvas/schema";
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
} from "./design-live-helpers";
import {
  hostResolverRules,
  nonLoopbackAddress,
  startHttpObserver,
  type HttpObserver,
} from "./design-live-observer";
import {
  chooseWorkspace,
  designCanvas,
  sendFirstMessage,
  setDisplayWidth,
  setWindowWidth,
  typeSlashCommand,
  WORKSPACE_NAME,
} from "./design-mode-helpers";
import {
  expect,
  finishLmStudioOnboarding,
  REPOSITORY_ROOT,
  test,
  waitForToastsToClear,
  type AidenE2e,
} from "./fixtures";

const FIXTURE = fileURLToPath(new URL("../fixtures/design-live-components/", import.meta.url));
const NEXT_FIXTURE = fileURLToPath(
  new URL("../fixtures/design-live-next-components/", import.meta.url),
);
const BUNDLED_RUNNER_DIR = path.join(REPOSITORY_ROOT, "resources", "design-board-runner");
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
const inspectButton = (page: Page) =>
  designCanvas(page).getByRole("button", { name: "Inspect", exact: true });
const inspectorDialog = (page: Page) => page.getByRole("dialog", { name: /^Inspector, / });

async function boardSnapshot(page: Page, chatId: string): Promise<DesignBoardSnapshot> {
  return page.evaluate(
    (id) =>
      (window as unknown as Ipc).aidenAPI.ipc.invoke<DesignBoardSnapshot>(
        "designApp:boardStatus:get",
        id,
      ),
    chatId,
  );
}

/** Captures Light, Dark, and Berry screenshots into testInfo's output folder. */
async function shootThemes(
  page: Page,
  testInfo: TestInfo,
  name: string,
  options?: {
    ready?: (variant: { label: string; mode: "light" | "dark"; preset?: string }) => Promise<void>;
  },
): Promise<void> {
  const variants: Array<{ label: string; mode: "light" | "dark"; preset?: string }> = [
    { label: "light", mode: "light" },
    { label: "dark", mode: "dark" },
    { label: "berry", mode: "dark", preset: "berry" },
  ];
  const original = await page.evaluate(() =>
    (window as unknown as Ipc).aidenAPI.ipc.invoke<Record<string, unknown>>(
      "settings:getAppearance",
    ),
  );
  // Clear Playwright's default colorScheme='light' CDP override so Electron's real nativeTheme.themeSource drives live iframes.
  await page.emulateMedia({ colorScheme: null });
  for (const variant of variants) {
    await page.evaluate(
      ({ saved, next }) => {
        const modeObj =
          saved[next.mode] && typeof saved[next.mode] === "object"
            ? (saved[next.mode] as Record<string, unknown>)
            : {};
        return (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", {
          ...saved,
          mode: next.mode,
          ...(next.preset ? { [next.mode]: { ...modeObj, preset: next.preset } } : {}),
        });
      },
      { saved: original, next: variant },
    );
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", variant.mode);
    if (options?.ready) await options.ready(variant);
    await page.screenshot({
      path: testInfo.outputPath(`1440-${name}-${variant.label}.png`),
      animations: "disabled",
    });
  }
  await page.evaluate(
    (saved) => (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", saved),
    original,
  );
}

async function inspectSnapshotPng(
  page: Page,
  dataUrl: string,
  probeColor?: [number, number, number],
): Promise<{
  width: number;
  height: number;
  inset: [number, number, number];
  nonBlank: boolean;
  matchedColor: boolean;
}> {
  return page.evaluate(
    async ({ src, target }) => {
      const img = new Image();
      img.src = src;
      await img.decode();
      const canvas = document.createElement("canvas");
      canvas.width = img.naturalWidth;
      canvas.height = img.naturalHeight;
      const ctx = canvas.getContext("2d")!;
      ctx.drawImage(img, 0, 0);
      const { data, width, height } = ctx.getImageData(0, 0, canvas.width, canvas.height);
      const sx = Math.min(8, Math.max(0, width - 1));
      const sy = Math.min(8, Math.max(0, height - 1));
      const idx = (sy * width + sx) * 4;
      const inset: [number, number, number] = [data[idx]!, data[idx + 1]!, data[idx + 2]!];
      let nonBlank = false;
      let matchedColor = false;
      for (let i = 0; i < data.length; i += 4) {
        const r = data[i]!;
        const g = data[i + 1]!;
        const b = data[i + 2]!;
        if (
          !nonBlank &&
          (Math.abs(r - inset[0]) > 10 ||
            Math.abs(g - inset[1]) > 10 ||
            Math.abs(b - inset[2]) > 10)
        ) {
          nonBlank = true;
        }
        if (
          target &&
          !matchedColor &&
          Math.abs(r - target[0]) <= 14 &&
          Math.abs(g - target[1]) <= 14 &&
          Math.abs(b - target[2]) <= 14
        ) {
          matchedColor = true;
        }
        if (nonBlank && (!target || matchedColor)) break;
      }
      return { width, height, inset, nonBlank, matchedColor };
    },
    { src: dataUrl, target: probeColor ?? null },
  );
}

function rgbClose(
  actual: [number, number, number],
  expected: [number, number, number],
  tolerance = 10,
): boolean {
  return (
    Math.abs(actual[0] - expected[0]) <= tolerance &&
    Math.abs(actual[1] - expected[1]) <= tolerance &&
    Math.abs(actual[2] - expected[2]) <= tolerance
  );
}

async function patchCanvasFrames(
  page: Page,
  chatId: string,
  workspaceId: string,
  updates: Record<
    string,
    { viewport: { width: number; height: number }; scale: number; w: number; h: number }
  >,
): Promise<void> {
  const ok = await page.evaluate(
    async ({ id, wsId, patch }) => {
      const ipc = (window as unknown as Ipc).aidenAPI.ipc;
      const doc = await ipc.invoke<DesignCanvas>("designCanvas:get", id);
      const next: DesignCanvas = {
        ...doc,
        frames: doc.frames.map((frame) => {
          const u = patch[frame.title];
          return u ? { ...frame, viewport: u.viewport, scale: u.scale, w: u.w, h: u.h } : frame;
        }),
      };
      const res = await ipc.invoke<{ ok?: boolean }>("designCanvas:save", id, next, doc.revision, {
        workspaceId: wsId,
      });
      return res?.ok === true;
    },
    { id: chatId, wsId: workspaceId, patch: updates },
  );
  expect(ok).toBe(true);
}

/** Opens design mode on a seeded component fixture without starting the app dev server. */
async function openComponentsChat(
  aiden: AidenE2e,
  title = "Design button components",
  seed?: (workspaceDir: string) => Promise<void>,
): Promise<{ chatId: string }> {
  const { app, page, workspaceDir } = aiden;
  if (seed) {
    await seed(workspaceDir);
  } else {
    // Isolate workspaceDir/node_modules as a real directory with per-package symlinks so a
    // pre-existing REPOSITORY_ROOT/node_modules/.vite (from an earlier Vite step or test sharing
    // the repo checkout) cannot leak into the B2 zero-cache assertion.
    await cp(FIXTURE, workspaceDir, { recursive: true });
    await mkdir(path.join(workspaceDir, "node_modules"), { recursive: true });
    for (const entry of ["vite", "@vitejs", "react", "react-dom", "scheduler", "csstype", ".bin"]) {
      const source = path.join(REPOSITORY_ROOT, "node_modules", entry);
      if (existsSync(source)) {
        await symlink(source, path.join(workspaceDir, "node_modules", entry), "dir");
      }
    }
    await writeFile(
      path.join(workspaceDir, ".env"),
      "SECRET_TOKEN=must-not-leak-to-board\n",
      "utf8",
    );
  }
  await finishLmStudioOnboarding(page);
  await waitForToastsToClear(page);
  await setDisplayWidth(app, 1440);
  await setWindowWidth(app, page, 1440);
  await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
  await sendFirstMessage(page, title);
  const chatId = await chatIdFor(page, title);
  await typeSlashCommand(page, "/design");
  await expect(designCanvas(page)).toBeVisible();
  // Wait deterministically for design mode's app dev-server consent card and decline it so the app stays stopped
  // and the card can never arrive late to steal focus from the board consent card (UI m3).
  await expect(runCard(page)).toBeVisible({ timeout: 20_000 });
  await runCard(page).getByRole("button", { name: "Not now" }).click();
  await expect(runCard(page)).toHaveCount(0);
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
  "Scenarios A & G: Discovery, consent, 6-live cap, offscreen snapshots (6c), zero repo cache writes, accessibility, and theme screenshots",
  async ({ aiden, external }, testInfo) => {
    const { page, workspaceDir } = aiden;
    const { chatId } = await openComponentsChat(aiden);

    // S411: board never auto-starts on design-mode entry.
    const initialBoards = await boardSnapshot(page, chatId);
    expect(initialBoards.boards).toHaveLength(0);
    await expect(boardConsentCard(page)).toHaveCount(0);

    // UI n1-R2: wait for design-mode entry's persisted canvas, then remove the stopped `/` app frame deterministically if present
    // so the 8 Button cards fill the shared 6-live cap cleanly (6 live + 2 off-live).
    await expect
      .poll(async () => (await savedCanvas(aiden.userDataDir)) !== undefined, { timeout: 10_000 })
      .toBe(true);
    const entryDoc = await savedCanvas(aiden.userDataDir);
    if (entryDoc?.frames.some((f) => f.kind === "app" && (f.route ?? "/") === "/")) {
      await expect(frameGroup(page, "/")).toBeVisible({ timeout: 10_000 });
      await frameGroup(page, "/").click();
      await page.keyboard.press("Backspace");
      await expect(frameGroup(page, "/")).toHaveCount(0);
    }

    // Open Add ▸ Component cards… and audit picker accessibility + capture themed screenshots.
    const picker = await openComponentPicker(page);
    await expect(picker.getByRole("option", { name: /Add all 8 cards · Button/u })).toBeVisible({
      timeout: 15_000,
    });
    await auditAccessibility(page, {
      surface: "component-card-picker",
      include: '[role="dialog"]',
    });
    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6a-picker");

    // Add all 8 cards from Button.canvas.tsx -> board consent card appears with Not now focused.
    await picker.getByRole("button", { name: "Add 8 cards" }).click();
    const consent = boardConsentCard(page);
    await expect(consent).toBeVisible({ timeout: 20_000 });
    await expect(consent.getByRole("button", { name: "Not now" })).toBeFocused();
    await auditAccessibility(page, {
      surface: "board-consent-card",
      include: '[data-consent-kind="board"]',
    });
    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6a-consent");

    // Allow starts the board on 127.0.0.1 and updates the calm closed chip fallback.
    await consent.getByRole("button", { name: "Allow" }).click();
    await expect
      .poll(
        async () =>
          (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase,
        { timeout: 60_000 },
      )
      .toBe("running");
    const runningBoard = (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")!;
    expect(runningBoard.origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/u);
    await expect(liveChip(page)).toContainText(`Board · :${runningBoard.port}`);

    // Fit to screen so all 8 cards are inside the viewport: 6 live + 2 off-live.
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();

    const allTitles = [
      "Primary",
      "Secondary",
      "Danger",
      "Ghost",
      "Disabled",
      "Loading",
      "Large",
      "ExtraSmall",
    ];
    const countCardStates = async () => {
      let liveCount = 0;
      let offLiveCount = 0;
      let snapshotCount = 0;
      const liveTitles: string[] = [];
      const offLiveTitles: string[] = [];
      for (const title of allTitles) {
        const group = frameGroup(page, title);
        if ((await group.locator("iframe[data-app-frame-id]").count()) > 0) {
          if (
            (await inside(page, title).locator('[data-setup-wrapper="v1"]').count()) > 0 &&
            (await inside(page, title).getByTestId("fixture-button").count()) > 0
          ) {
            liveCount += 1;
            liveTitles.push(title);
          }
        } else {
          const snapImg = group.locator('img[data-component-snapshot="true"]');
          const hasSnap = (await snapImg.count()) > 0;
          const hasNotLive = (await group.getByText("Not live").count()) > 0;
          if (hasSnap || hasNotLive) {
            offLiveCount += 1;
            offLiveTitles.push(title);
          }
          if (hasSnap && !hasNotLive) {
            const ok = await snapImg.evaluate(
              (el: HTMLImageElement) =>
                el.src.startsWith("data:image/png;base64,") && el.complete && el.naturalWidth > 0,
            );
            if (ok) snapshotCount += 1;
          }
        }
      }
      return { liveCount, offLiveCount, snapshotCount, liveTitles, offLiveTitles };
    };

    // Phase 6c (M6): first verify 6 live + 2 off-live, then both off-live cards finish offscreen snapshots.
    await expect
      .poll(
        async () => {
          const s = await countCardStates();
          return { liveCount: s.liveCount, offLiveCount: s.offLiveCount };
        },
        { timeout: 30_000 },
      )
      .toEqual({ liveCount: 6, offLiveCount: 2 });

    await expect
      .poll(
        async () => {
          const s = await countCardStates();
          return { liveCount: s.liveCount, snapshotCount: s.snapshotCount };
        },
        { timeout: 30_000 },
      )
      .toEqual({ liveCount: 6, snapshotCount: 2 });

    // Phase 6c (R2-m3, M7, m8): 3-color @media breakpoints + Linux/X11 post-load setContentSize proof.
    // Step 1: Large -> 480x200 @ scale 0.4 (192x116 = 22,272 px²; x1.5 = 33,408 < 45,760),
    // ExtraSmall -> 260x140 @ scale 0.7 (182x134 = 24,388 px²; x1.5 = 36,582 < 45,760) so BOTH are deterministically off-live.
    await patchCanvasFrames(page, chatId, runningBoard.workspaceId, {
      Large: { viewport: { width: 480, height: 200 }, scale: 0.4, w: 192, h: 116 },
      ExtraSmall: { viewport: { width: 260, height: 140 }, scale: 0.7, w: 182, h: 134 },
    });
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();

    let largeMediumSrc = "";
    let extraNarrowSrc = "";
    await expect
      .poll(
        async () => {
          const largeGroup = frameGroup(page, "Large");
          const xsGroup = frameGroup(page, "ExtraSmall");
          if ((await largeGroup.locator("iframe[data-app-frame-id]").count()) > 0) return false;
          if ((await xsGroup.locator("iframe[data-app-frame-id]").count()) > 0) return false;
          const lImg = largeGroup.locator('img[data-component-snapshot="true"]');
          const xImg = xsGroup.locator('img[data-component-snapshot="true"]');
          if ((await lImg.count()) === 0 || (await xImg.count()) === 0) return false;
          const lSrc = await lImg.getAttribute("src");
          const xSrc = await xImg.getAttribute("src");
          if (
            !lSrc ||
            !xSrc ||
            !lSrc.startsWith("data:image/png;base64,") ||
            !xSrc.startsWith("data:image/png;base64,")
          )
            return false;
          const lInfo = await inspectSnapshotPng(page, lSrc);
          const xInfo = await inspectSnapshotPng(page, xSrc);
          if (!lInfo.nonBlank || !xInfo.nonBlank) return false;
          if (!rgbClose(lInfo.inset, [219, 234, 254])) return false; // #dbeafe (321..1400px)
          if (!rgbClose(xInfo.inset, [254, 243, 199])) return false; // #fef3c7 (<=320px)
          largeMediumSrc = lSrc;
          extraNarrowSrc = xSrc;
          return true;
        },
        { timeout: 30_000 },
      )
      .toBe(true);
    expect(largeMediumSrc).not.toBe(extraNarrowSrc);

    // Step 2 (R2-m3, m8): ExtraSmall -> 1600x900 @ scale 0.1 (160x126 = 20,160 px²; x1.5 = 30,240 < 45,760) -> #ede9fe (>1400px).
    await patchCanvasFrames(page, chatId, runningBoard.workspaceId, {
      ExtraSmall: { viewport: { width: 1600, height: 900 }, scale: 0.1, w: 160, h: 126 },
    });
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();

    await expect
      .poll(
        async () => {
          const xsGroup = frameGroup(page, "ExtraSmall");
          if ((await xsGroup.locator("iframe[data-app-frame-id]").count()) > 0) return false;
          const xImg = xsGroup.locator('img[data-component-snapshot="true"]');
          if ((await xImg.count()) === 0) return false;
          const xSrc = await xImg.getAttribute("src");
          if (!xSrc || xSrc === extraNarrowSrc) return false;
          const xInfo = await inspectSnapshotPng(page, xSrc);
          return xInfo.nonBlank && rgbClose(xInfo.inset, [237, 233, 254]); // #ede9fe (>=1401px)
        },
        { timeout: 30_000 },
      )
      .toBe(true);

    // Phase 6c (B1, R2-m4): Dark appearance parity — verify BOTH live card AND off-live snapshot switch to dark (#111827).
    const stateBeforeDark = await countCardStates();
    const parityLiveTitle = stateBeforeDark.liveTitles[0];
    expect(parityLiveTitle).toBeTruthy();
    // Clear Playwright's default colorScheme='light' CDP override so Electron's nativeTheme.themeSource drives live iframes.
    await page.emulateMedia({ colorScheme: null });
    const savedAppearance = await page.evaluate(() =>
      (window as unknown as Ipc).aidenAPI.ipc.invoke<Record<string, unknown>>(
        "settings:getAppearance",
      ),
    );
    await page.evaluate(
      (saved) =>
        (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", {
          ...saved,
          mode: "dark",
        }),
      savedAppearance,
    );
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", "dark");
    await expect(inside(page, parityLiveTitle!).locator('[data-color-scheme="dark"]')).toBeVisible({
      timeout: 15_000,
    });
    await expect
      .poll(
        async () => {
          const lImg = frameGroup(page, "Large").locator('img[data-component-snapshot="true"]');
          if ((await lImg.count()) === 0) return false;
          const src = await lImg.getAttribute("src");
          if (!src || src === largeMediumSrc) return false;
          const info = await inspectSnapshotPng(page, src);
          return info.nonBlank && rgbClose(info.inset, [17, 24, 39]); // #111827
        },
        { timeout: 30_000 },
      )
      .toBe(true);

    // Restore original Light appearance and wait for off-live Large snapshot to return to #dbeafe.
    await page.evaluate(
      (saved) =>
        (window as unknown as Ipc).aidenAPI.ipc.invoke("settings:previewAppearance", saved),
      savedAppearance,
    );
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", "light");
    let beforeSaveSrc = "";
    await expect
      .poll(
        async () => {
          const lImg = frameGroup(page, "Large").locator('img[data-component-snapshot="true"]');
          if ((await lImg.count()) === 0) return false;
          const src = await lImg.getAttribute("src");
          if (!src) return false;
          const info = await inspectSnapshotPng(page, src);
          if (!info.nonBlank || !rgbClose(info.inset, [219, 234, 254])) return false;
          beforeSaveSrc = src;
          return true;
        },
        { timeout: 30_000 },
      )
      .toBe(true);

    // Phase 6c (M3): Save refresh verification — edit Button.tsx (#2563eb -> #16a34a) and verify off-live Large snapshot updates with green pixels.
    const btnPath = path.join(workspaceDir, "src", "components", "Button.tsx");
    // check-aiden-rules: allow no-source-grep-test edits the temp fixture copy in workspaceDir to trigger Vite HMR, never reads production source
    const btnSrc = await readFile(btnPath, "utf8");
    await writeFile(btnPath, btnSrc.replace("#2563eb", "#16a34a"), "utf8");
    await expect
      .poll(
        async () => {
          const lImg = frameGroup(page, "Large").locator('img[data-component-snapshot="true"]');
          if ((await lImg.count()) === 0) return false;
          const src = await lImg.getAttribute("src");
          if (!src || src === beforeSaveSrc) return false;
          const info = await inspectSnapshotPng(page, src, [22, 163, 74]); // #16a34a
          return info.nonBlank && info.matchedColor;
        },
        { timeout: 25_000 },
      )
      .toBe(true);

    // Phase 6c (M7): zero external network requests across all offscreen captures.
    expect(external.counts.connections).toBe(0);
    expect(external.paths).toEqual([]);

    // Accessibility audit + Light / Dark / Berry theme screenshots waiting for both off-live snapshots to match scheme (R2-m2).
    await waitForToastsToClear(page);
    await auditAccessibility(page, {
      surface: "component-cards-snapshots",
      include: '[aria-label="Design canvas"]',
    });
    await shootThemes(page, testInfo, "p6c-snapshots", {
      ready: async (variant) => {
        const expectedLargeInset: [number, number, number] =
          variant.mode === "dark" ? [17, 24, 39] : [219, 234, 254];
        await expect
          .poll(
            async () => {
              const s = await countCardStates();
              if (s.snapshotCount !== 2) return false;
              const lSrc = await frameGroup(page, "Large")
                .locator('img[data-component-snapshot="true"]')
                .getAttribute("src");
              if (!lSrc) return false;
              const info = await inspectSnapshotPng(page, lSrc);
              return info.nonBlank && rgbClose(info.inset, expectedLargeInset);
            },
            { timeout: 30_000 },
          )
          .toBe(true);
      },
    });
    // Wait for appearance restore after shootThemes to return to light
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", "light");

    // UI B1 + M1: live component iframe starts inert, Enter enters it (drops inert + sets data-app-frame-entered), Esc leaves.
    const liveTitle = (await countCardStates()).liveTitles[0];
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

    // Phase 6c (M6): Clicking an off-live snapshot card promotes it into the 6-live set.
    const cappedTitle = (await countCardStates()).offLiveTitles[0];
    expect(cappedTitle).toBeTruthy();
    await expect(
      frameGroup(page, cappedTitle!).locator('img[data-component-snapshot="true"]'),
    ).toBeVisible({ timeout: 10_000 });
    await frameGroup(page, cappedTitle!).click();
    await expect(inside(page, cappedTitle!).locator('[data-setup-wrapper="v1"]')).toBeVisible({
      timeout: 20_000,
    });
    await expect(inside(page, cappedTitle!).getByTestId("fixture-button")).toBeVisible({
      timeout: 20_000,
    });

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
      .poll(
        async () =>
          (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase,
        { timeout: 60_000 },
      )
      .toBe("running");

    const picker2 = await openComponentPicker(page);
    await picker2.getByRole("option", { name: /^ExternalFetch/u }).click();
    await picker2.getByRole("button", { name: "Add" }).click();

    const picker3 = await openComponentPicker(page);
    await picker3.getByRole("option", { name: /^ThrowingCard/u }).click();
    await picker3.getByRole("button", { name: "Add" }).click();

    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toHaveText("Don't click", {
      timeout: 30_000,
    });

    // Localhost containment: ExternalFetch is blocked, shows "1 blocked" badge on card, and observer sees zero requests (UI m5).
    await expect(inside(page, "ExternalFetch").getByTestId("fetch-status")).toHaveText("blocked", {
      timeout: 20_000,
    });
    await expect(
      frameGroup(page, "ExternalFetch").getByRole("button", { name: /1 blocked/u }),
    ).toBeVisible({ timeout: 10_000 });
    expect(external.counts.connections).toBe(0);
    expect(external.paths).toHaveLength(0);

    // ThrowingCard shows an error card / Fix with Aiden.
    await expect(
      frameGroup(page, "ThrowingCard").getByRole("button", { name: "Fix with Aiden" }),
    ).toBeVisible({ timeout: 20_000 });

    // HMR on component source and .aiden/canvas/setup.tsx updates Primary live and lights [data-updated-dot] (UI m5).
    const btnPath = path.join(workspaceDir, "src", "components", "Button.tsx");
    // check-aiden-rules: allow no-source-grep-test edits the temp fixture copy in workspaceDir to trigger Vite HMR, never reads production source
    const btnSrc = await readFile(btnPath, "utf8");
    await writeFile(
      btnPath,
      btnSrc.replace(
        'data-testid="fixture-button"',
        'data-testid="fixture-button" data-hmr="updated"',
      ),
      "utf8",
    );
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toHaveAttribute(
      "data-hmr",
      "updated",
      { timeout: 20_000 },
    );
    const updatedDot = frameGroup(page, "Primary").locator("[data-updated-dot]");
    await expect(updatedDot).toBeVisible({ timeout: 10_000 });
    await updatedDot.click();
    await expect(updatedDot).toHaveCount(0);

    const setupPath = path.join(workspaceDir, ".aiden", "canvas", "setup.tsx");
    // check-aiden-rules: allow no-source-grep-test edits the temp fixture copy in workspaceDir to trigger Vite HMR, never reads production source
    const setupSrc = await readFile(setupPath, "utf8");
    await writeFile(
      setupPath,
      setupSrc.replace('data-setup-wrapper="v1"', 'data-setup-wrapper="v2"'),
      "utf8",
    );
    await expect(inside(page, "Primary").locator('[data-setup-wrapper="v2"]')).toBeVisible({
      timeout: 20_000,
    });
    await expect(frameGroup(page, "Primary").locator("[data-updated-dot]")).toBeVisible({
      timeout: 10_000,
    });

    // Code tab shows Button.canvas.tsx when Primary is selected.
    await frameGroup(page, "Primary").click();
    const showPanel = page.getByRole("button", { name: "Show side panel" });
    if (await showPanel.isVisible().catch(() => false)) await showPanel.click();
    await page.getByRole("radio", { name: "Code" }).click();
    await expect(page.getByText("src/components/Button.canvas.tsx")).toBeVisible({
      timeout: 10_000,
    });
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
        {
          name: "write_file",
          arguments: { path: "src/components/Badge.canvas.tsx", content: badgeContent },
        },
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
      .poll(
        async () =>
          (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase,
        { timeout: 60_000 },
      )
      .toBe("running");
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await expect(inside(page, "Default").getByTestId("badge-default")).toHaveText("New", {
      timeout: 30_000,
    });

    // Remove Subtle -> persisted in removedComponentCards, editing file does not re-place it.
    await frameGroup(page, "Subtle").click();
    await page.keyboard.press("Backspace");
    await expect(frameGroup(page, "Subtle")).toHaveCount(0);
    await expect
      .poll(
        async () => {
          const doc = (await savedCanvas(userDataDir)) as unknown as
            | { removedComponentCards?: string[] }
            | undefined;
          return (
            doc?.removedComponentCards?.some(
              (k) => k.includes("Badge.canvas.tsx") && k.includes("Subtle"),
            ) ?? false
          );
        },
        { timeout: 10_000 },
      )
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
    await expect(inside(page, "Default").getByTestId("badge-default")).toHaveText("Updated", {
      timeout: 20_000,
    });
    await expect(frameGroup(page, "Subtle")).toHaveCount(0);

    // Agent calls design_inspect on live Default component card.
    const defaultId = (await savedCanvas(userDataDir))?.frames.find(
      (f) => f.title === "Default",
    )?.id;
    expect(defaultId).toBeTruthy();
    const prompt2 = "Inspect the Default badge card";
    const s2 = lmStudio.enqueueToolScenario!({
      prompt: prompt2,
      calls: [
        {
          name: "design_inspect",
          arguments: { frameId: defaultId, selector: '[data-testid="badge-default"]' },
        },
      ],
      finalText: "Inspected Default badge.",
    });
    await composer.fill(prompt2);
    await composer.press("Enter");
    await expect.poll(() => s2.completed, { timeout: 60_000 }).toBe(true);
    expect(s2.error).toBeUndefined();
    const inspectText = s2.results
      .map((result) =>
        typeof result.content === "string" ? result.content : JSON.stringify(result.content),
      )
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
    if (
      await boardConsentCard(aiden.page)
        .waitFor({ state: "visible", timeout: 5_000 })
        .then(
          () => true,
          () => false,
        )
    ) {
      await boardConsentCard(aiden.page).getByRole("button", { name: "Not now" }).click();
    }
    await expect
      .poll(
        async () =>
          (await savedCanvas(aiden.userDataDir))?.frames.some(
            (f) => f.kind === "component" && f.title === "Primary",
          ),
        {
          timeout: 10_000,
        },
      )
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

live(
  "Scenario C (6b): DESIGN.md component links show live File not found -> Show cards flip, place & start board, then Focus cards",
  async ({ aiden, external }, testInfo) => {
    const { page, workspaceDir, userDataDir } = aiden;
    const { chatId } = await openComponentsChat(aiden, "Styles component links");

    // Seed DESIGN.md inside this test's workspace copy only (leaving tests/fixtures/design-live-components untouched, m8).
    const designMd = [
      "---",
      "version: alpha",
      "name: Button System",
      "description: Phase 6b Scenario C DESIGN.md with component links.",
      "colors:",
      '  primary: "#1A1C1E"',
      "typography:",
      "  body:",
      "    fontFamily: sans-serif",
      "    fontSize: 16px",
      '    lineHeight: "1.5"',
      "rounded:",
      "  md: 8px",
      "spacing:",
      "  md: 16px",
      "components:",
      "  button:",
      '    backgroundColor: "{colors.primary}"',
      "---",
      "",
      "## Overview",
      "",
      "Buttons for the fixture app.",
      "",
      "## Components",
      "",
      "Primary button cards live in @src/components/Button.canvas.tsx.",
      "Upcoming badge cards live in @src/components/Missing.canvas.tsx.",
      "",
      "## Do's and Don'ts",
      "",
      "- Do keep button labels concise.",
      "",
    ].join("\n");
    await writeFile(path.join(workspaceDir, "DESIGN.md"), designMd, "utf8");

    // Remove the stopped `/` app frame so Styles + Button cards fit cleanly above the 25% live zoom floor.
    await expect
      .poll(async () => (await savedCanvas(userDataDir)) !== undefined, { timeout: 10_000 })
      .toBe(true);
    const entryDoc = await savedCanvas(userDataDir);
    if (entryDoc?.frames.some((f) => f.kind === "app" && (f.route ?? "/") === "/")) {
      await expect(frameGroup(page, "/")).toBeVisible({ timeout: 10_000 });
      await frameGroup(page, "/").click();
      await page.keyboard.press("Backspace");
      await expect(frameGroup(page, "/")).toHaveCount(0);
    }

    // Add Styles frame via Add ▸ Styles frame.
    const stylesRegion = designCanvas(page).getByRole("region", { name: /^Styles for /u });
    await designCanvas(page).getByRole("button", { name: "Add", exact: true }).click();
    await page.getByRole("menuitem", { name: "Styles frame", exact: true }).click();
    let stylesId: string | undefined;
    await expect
      .poll(
        async () =>
          (stylesId = (await savedCanvas(userDataDir))?.frames.find(
            (frame) => frame.kind === "styles",
          )?.id),
        { timeout: 15_000 },
      )
      .toBeTruthy();
    const stylesNode = designCanvas(page).locator(`.react-flow__node[data-id="${stylesId!}"]`);
    await expect(stylesNode).toBeVisible();
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();

    // Unentered Styles frame draws Show cards + File not found with zero interactive buttons.
    await expect(stylesRegion).toContainText("src/components/Button.canvas.tsx", {
      timeout: 15_000,
    });
    await expect(stylesRegion).toContainText("Show cards");
    await expect(stylesRegion).toContainText("File not found");
    await expect(stylesRegion.getByRole("button")).toHaveCount(0);

    // M6 live refresh: creating Missing.canvas.tsx on disk flips File not found -> Show cards without editing DESIGN.md!
    await writeFile(
      path.join(workspaceDir, "src", "components", "Missing.canvas.tsx"),
      'export function Later() { return <span data-testid="later-card">Later</span>; }\n',
      "utf8",
    );
    const refRows = stylesRegion.locator("[data-component-ref]");
    await expect(refRows).toHaveCount(2);
    await expect(refRows.filter({ hasText: "Show cards" })).toHaveCount(2, { timeout: 15_000 });
    await expect(stylesRegion).not.toContainText("File not found");
    await expect(stylesRegion).not.toContainText("Can't read file");

    // Enter Styles frame (click + Enter), audit accessibility, and capture Light/Dark/Berry screenshots.
    await stylesNode.click();
    await designCanvas(page).focus();
    await page.keyboard.press("Enter");
    await expect(stylesRegion.locator(":focus")).toHaveCount(1);
    const showBtn = stylesRegion.getByRole("button", {
      name: /Show cards for .*Button\.canvas\.tsx/u,
    });
    await expect(showBtn).toBeVisible();
    await auditAccessibility(page, {
      surface: "styles-component-links",
      include: '[role="region"][aria-label^="Styles for "]',
    });
    await waitForToastsToClear(page);
    await shootThemes(page, testInfo, "p6b-styles-links");

    // Clicking Show cards places Button cards, prompts board consent, starts the board, and focuses the Button cards above the 25% live zoom floor.
    await showBtn.click();
    await expect(boardConsentCard(page)).toBeVisible({ timeout: 20_000 });
    await boardConsentCard(page).getByRole("button", { name: "Allow" }).click();
    await expect
      .poll(
        async () =>
          (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase,
        { timeout: 60_000 },
      )
      .toBe("running");

    // Do NOT zoom out below 25%: activateComponentCards already focused the newly placed Button cards into view.
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toBeVisible({
      timeout: 30_000,
    });

    // Record Button component frame count before Focus cards so we verify zero duplicate frames are added (UI m2).
    const countButtonFrames = async () =>
      ((await savedCanvas(userDataDir))?.frames ?? []).filter(
        (frame) =>
          frame.kind === "component" &&
          (frame as { componentFile?: string }).componentFile ===
            "src/components/Button.canvas.tsx",
      ).length;
    const beforeFocusCount = await countButtonFrames();
    expect(beforeFocusCount).toBe(8);

    // Fit all frames so Styles frame is back in view, select it, Zoom to selection (Shift+2 keeps zoom > 25%), re-enter, verify Focus cards, and click it.
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await stylesNode.click();
    await designCanvas(page).focus();
    await page.keyboard.press("Shift+2");
    await page.keyboard.press("Enter");
    await expect(stylesRegion.locator(":focus")).toHaveCount(1);
    const focusBtn = stylesRegion.getByRole("button", {
      name: /Focus cards for .*Button\.canvas\.tsx/u,
    });
    await expect(focusBtn).toBeVisible();
    await focusBtn.click();
    await expect(stylesRegion.getByRole("button")).toHaveCount(0);

    // Focus cards selects the existing Button cards, brings them back live without duplicating frames, and makes zero external connections (UI m1/m2).
    await expect(inside(page, "Primary").getByTestId("fixture-button")).toBeVisible({
      timeout: 20_000,
    });
    await expect(designCanvas(page).locator(".react-flow__node.selected")).toHaveCount(
      beforeFocusCount,
    );
    expect(await countButtonFrames()).toBe(beforeFocusCount);
    expect(external.counts.connections).toBe(0);
    expect(external.paths).toEqual([]);
  },
);

live.describe("Scenario D (6b): Next.js bundled Vite 8.3.5 runtime & zero-network shims", () => {
  live.use({
    appEnvironment: {
      AIDEN_E2E_DESIGN_BOARD_NODE_MODULES: path.join(REPOSITORY_ROOT, "node_modules"),
    },
  });

  live(
    "consents and runs Next.js Hero.canvas.tsx via bundled Vite runtime without node_modules/next or external network",
    async ({ aiden, external }, testInfo) => {
      const { page, workspaceDir, userDataDir } = aiden;

      // Compute expected lockHash through the real production helper (m8).
      const spec = await readBundledRunnerSpec(BUNDLED_RUNNER_DIR);

      const { chatId } = await openComponentsChat(
        aiden,
        "Design Next.js hero card",
        async (dir) => {
          // Seed offline Next.js fixture with ONLY react, react-dom, and scheduler in node_modules (NO next, NO vite).
          await cp(NEXT_FIXTURE, dir, { recursive: true });
          await mkdir(path.join(dir, "node_modules"), { recursive: true });
          for (const pkg of ["react", "react-dom", "scheduler"]) {
            await symlink(
              path.join(REPOSITORY_ROOT, "node_modules", pkg),
              path.join(dir, "node_modules", pkg),
              "dir",
            );
          }
          await writeFile(path.join(dir, ".env"), "NEXT_PUBLIC_FOO=secret-must-not-leak\n", "utf8");
          expect(existsSync(path.join(dir, "node_modules", "next"))).toBe(false);
          expect(existsSync(path.join(dir, "node_modules", "vite"))).toBe(false);
        },
      );

      // Open Add ▸ Component cards… and pick HeroBanner from Hero.canvas.tsx.
      const picker = await openComponentPicker(page);
      await expect(picker.getByRole("option", { name: /^HeroBanner/u })).toBeVisible({
        timeout: 15_000,
      });
      await picker.getByRole("option", { name: /^HeroBanner/u }).click();
      await picker.getByRole("button", { name: "Add" }).click();

      // Bundled-vite board consent card discloses npm ci --ignore-scripts, pinned packages, bundled scope copy, and app-data cache.
      const consent = boardConsentCard(page);
      await expect(consent).toBeVisible({ timeout: 20_000 });
      await expect(consent.getByRole("button", { name: "Not now" })).toBeFocused();
      await expect(consent).toContainText("npm ci --ignore-scripts --no-audit --no-fund");
      await expect(consent).toContainText("vite 8.3.5");
      await expect(consent).toContainText("@vitejs/plugin-react 6.0.3");
      await expect(consent).toContainText("The packages' install scripts don't run.");
      await expect(consent).toContainText("Saved once in Aiden's app data");
      await expect(consent).toContainText(
        "runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths",
      );
      await expect(consent).not.toContainText("own Vite config");
      await auditAccessibility(page, {
        surface: "next-board-consent-card",
        include: '[data-consent-kind="board"]',
      });
      await waitForToastsToClear(page);
      await shootThemes(page, testInfo, "p6b-next-consent");

      // Approve -> board installs/links into userData runtime dir and runs on loopback.
      await consent.getByRole("button", { name: "Allow" }).click();
      await expect
        .poll(
          async () =>
            (await boardSnapshot(page, chatId)).boards.find((b) => b.appRoot === ".")?.phase,
          { timeout: 60_000 },
        )
        .toBe("running");
      const runningBoard = (await boardSnapshot(page, chatId)).boards.find(
        (b) => b.appRoot === ".",
      )!;
      expect(runningBoard.runtime).toBe("bundled-vite");
      expect(runningBoard.origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/u);

      // Verify S8 stamp in <userData>/design-board-runtime/<lockHash>-e2e/.aiden-runtime-complete.json and zero workspace caches.
      const stampPath = path.join(
        userDataDir,
        "design-board-runtime",
        `${spec.lockHash}-e2e`,
        ".aiden-runtime-complete.json",
      );
      expect(existsSync(stampPath)).toBe(true);
      const stamp = JSON.parse(await readFile(stampPath, "utf8")) as {
        version: number;
        lockHash: string;
        source: string;
      };
      expect(stamp.version).toBe(1);
      expect(stamp.lockHash).toBe(spec.lockHash);
      expect(stamp.source).toBe("e2e");
      expect(existsSync(path.join(workspaceDir, ".vite-cache"))).toBe(false);
      expect(existsSync(path.join(workspaceDir, "node_modules", ".vite"))).toBe(false);
      expect(existsSync(path.join(workspaceDir, ".next"))).toBe(false);

      // Fit to screen and verify HeroBanner renders live with all Next.js shims + tsconfig alias + env isolation.
      await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
      const card = inside(page, "HeroBanner");
      await expect(card.locator('[data-next-setup="v1"]')).toBeVisible({ timeout: 30_000 });
      await expect(card.getByTestId("alias-copy")).toHaveText("Next.js alias resolved");
      await expect(card.getByTestId("nav-path")).toHaveText("/");
      await expect(card.getByTestId("env-value")).toHaveText("unset");

      // next/font/google class + system font fallback applied.
      const heroFont = await card.getByTestId("next-hero").evaluate((el) => ({
        className: el.className,
        fontFamily: getComputedStyle(el).fontFamily,
      }));
      expect(heroFont.className.length).toBeGreaterThan(0);
      expect(heroFont.fontFamily.length).toBeGreaterThan(0);

      // next/image string & static-object images both load from public/logo.png.
      await expect
        .poll(
          async () =>
            card
              .getByTestId("img-string")
              .evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0),
          { timeout: 15_000 },
        )
        .toBe(true);
      await expect
        .poll(
          async () =>
            card
              .getByTestId("img-object")
              .evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0),
          { timeout: 15_000 },
        )
        .toBe(true);

      // Enter card (dblclick drops inert) and activate next/link: updates React state while staying on /__aiden/card (no navigation).
      await frameGroup(page, "HeroBanner").dblclick();
      await expect(appIframe(page, "HeroBanner")).not.toHaveAttribute("inert", /.*/u);
      await card.getByTestId("next-link").evaluate((el) => (el as HTMLElement).click());
      await expect(card.getByTestId("link-clicks")).toHaveText("1");
      const framePath = await card
        .getByTestId("next-hero")
        .evaluate(() => window.location.pathname);
      expect(framePath).toBe("/__aiden/card");
      await page.keyboard.press("Escape");
      await expect(appIframe(page, "HeroBanner")).toHaveAttribute("inert", "");

      // /.env is blocked with HTTP 403 by board runner.
      const envRes = await fetch(`${runningBoard.origin}/.env`);
      expect(envRes.status).toBe(403);

      // Zero external network traffic (next/font/google & next/script never touch the network).
      expect(external.counts.connections).toBe(0);
      expect(external.paths).toEqual([]);

      await auditAccessibility(page, { surface: "next-component-card" });
      await waitForToastsToClear(page);
      await shootThemes(page, testInfo, "p6b-next-card");
    },
  );
});
