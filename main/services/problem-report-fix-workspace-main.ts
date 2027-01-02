// Main-process binding for the optional "Open fix workspace" handoff on Aiden
// Agent problem reports. Loads heavy services lazily inside callbacks so
// importing this module adds zero startup overhead.

import {
  findLocalAidenWorkspace,
  openProblemReportFixWorkspace,
  type ProblemReportFixDraftInput,
  type ProblemReportFixWorkspaceDeps,
  type ProblemReportFixWorkspaceResult,
  type ResolvedAidenWorkspace,
} from "./problem-report-fix-workspace.js";

function mainFixWorkspaceDeps(): ProblemReportFixWorkspaceDeps {
  return {
    listWorkspaces: async () => {
      const { configStore } = await import("./config-store.js");
      return configStore.listWorkspaces();
    },
    resolveRepository: async (folderPath, signal) => {
      const { githubRepositories } = await import("./github/github-runtime-main.js");
      return githubRepositories.resolve(folderPath, signal);
    },
    previewClone: async (url) => {
      const { workspaceIntakeService } = await import("./workspace-intake-main.js");
      return workspaceIntakeService.previewClone(url);
    },
    openFolder: async (folderPath, options) => {
      const { workspaceIntakeService } = await import("./workspace-intake-main.js");
      return workspaceIntakeService.open(folderPath, options);
    },
    cloneRepository: async (input, options) => {
      const { workspaceIntakeService } = await import("./workspace-intake-main.js");
      return workspaceIntakeService.clone(input, options);
    },
    notifyWorkspacesChanged: () => {
      void import("../platform.js").then(({ ipcMain }) => {
        ipcMain.broadcast("workspaces:changed", {});
      });
    },
    putDraftTicket: (input) => {
      // Loaded synchronously via cached module once desktop handoff is active;
      // use a dedicated helper below when running through mainFixWorkspaceDeps.
      void input;
      throw new Error("putDraftTicket must be bound via resolveMainFixWorkspaceDeps.");
    },
    claimDraftTicket: (ticketId) => {
      void ticketId;
      return null;
    },
    requestAppPath: async (path) => {
      const { requestAppPath } = await import("./app-navigation.js");
      return requestAppPath(path);
    },
  };
}

async function resolveMainFixWorkspaceDeps(
  overrides?: Partial<ProblemReportFixWorkspaceDeps>,
): Promise<ProblemReportFixWorkspaceDeps> {
  const base = mainFixWorkspaceDeps();
  const needsTickets = !overrides?.putDraftTicket || !overrides?.claimDraftTicket;
  if (!needsTickets) {
    return { ...base, ...overrides };
  }
  const { desktopHandoffTickets } = await import("./desktop-stream-handoff-main.js");
  return {
    ...base,
    putDraftTicket: (input) => desktopHandoffTickets.putDraft(input),
    claimDraftTicket: (ticketId) => desktopHandoffTickets.claimDraft(ticketId),
    ...overrides,
  };
}

export async function findLocalAidenWorkspaceMain(
  signal?: AbortSignal,
  depsOverride?: Partial<
    Pick<ProblemReportFixWorkspaceDeps, "listWorkspaces" | "resolveRepository">
  >,
): Promise<ResolvedAidenWorkspace | undefined> {
  const base = mainFixWorkspaceDeps();
  return findLocalAidenWorkspace({ ...base, ...depsOverride }, signal);
}

export async function openProblemReportFixWorkspaceMain(
  input: ProblemReportFixDraftInput & { allowClone?: boolean; signal?: AbortSignal },
  depsOverride?: Partial<ProblemReportFixWorkspaceDeps>,
): Promise<ProblemReportFixWorkspaceResult> {
  const deps = await resolveMainFixWorkspaceDeps(depsOverride);
  return openProblemReportFixWorkspace(deps, input);
}
