import * as React from "react";
import { createImagesIpc } from "../lib/create-images-ipc";
import type { GraphIssue } from "../shared/images/ipc-types";
import type { ImageRunConsentPlan, RunScope, RunSnapshot, RunSummary } from "../shared/images/run-types";
import {
  acceptSnapshot,
  ownValue,
  readRunConfirmationMode,
  shouldConfirmRun,
  START_ERROR_MESSAGES,
} from "./run-view-core";
import type { WorkflowController } from "./use-workflow-controller";

const failureText = (failure: unknown, fallback: string) => (failure instanceof Error ? failure.message : fallback);

export function useImageRun(
  workflowId: string,
  controller: Pick<WorkflowController, "flush" | "addAssetUrls" | "assetUrls" | "refreshOutputs">,
) {
  const [snapshot, setSnapshot] = React.useState<RunSnapshot | null>(null);
  const [runs, setRuns] = React.useState<readonly RunSummary[]>([]);
  const [inspectedSnapshot, setInspectedSnapshot] = React.useState<RunSnapshot | null>(null);
  const [plan, setPlan] = React.useState<ImageRunConsentPlan | null>(null);
  const [issues, setIssues] = React.useState<GraphIssue[]>([]);
  const [busy, setBusy] = React.useState(false);
  const [stopping, setStopping] = React.useState(false);
  const [skipUnchanged, setSkipUnchanged] = React.useState(false);
  const skipUnchangedRef = React.useRef(skipUnchanged);
  skipUnchangedRef.current = skipUnchanged;
  // Ref guards prevent double-submit before React re-renders.
  const preparing = React.useRef(false);
  const confirming = React.useRef(false);
  const stoppingRef = React.useRef(false);
  const mounted = React.useRef(true);
  const inspectSeq = React.useRef(0);
  const { addAssetUrls, flush, refreshOutputs, assetUrls } = controller;
  const latestSnapshot = React.useRef(snapshot);
  latestSnapshot.current = snapshot;

  React.useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const refreshRuns = React.useCallback(async () => {
    try {
      const listed = await createImagesIpc.listRuns(workflowId);
      if (mounted.current) setRuns(listed.runs);
    } catch {
      // Past-run listing is supplementary; the active snapshot still shows.
    }
  }, [workflowId]);

  // Subscribe first, then read the current snapshot and recent runs: nothing between them is lost.
  React.useEffect(() => {
    let active = true;
    setInspectedSnapshot(null);
    const accept = (next: RunSnapshot) => {
      if (next.run.workflowId !== workflowId) return;
      setSnapshot((current) => acceptSnapshot(current, next));
      setRuns((current) => {
        const index = current.findIndex((entry) => entry.runId === next.run.runId);
        if (index < 0) return [next.run, ...current];
        const copy = [...current];
        copy[index] = next.run;
        return copy;
      });
      if (next.run.state === "running") {
        // When a new run starts, jump back to the live run so progress is visible.
        setInspectedSnapshot(null);
      } else {
        stoppingRef.current = false;
        setStopping(false);
      }
    };
    const unsubscribe = createImagesIpc.onRunChanged(accept);
    createImagesIpc.getRun({ workflowId }).then(
      (response) => {
        if (!active) return;
        addAssetUrls(response.assetUrls);
        if (response.snapshot) accept(response.snapshot);
      },
      (failure: unknown) => {
        if (active) setIssues([{ code: "error", message: failureText(failure, "Aiden could not read this workflow's last run.") }]);
      },
    );
    void refreshRuns();
    return () => {
      active = false;
      unsubscribe();
    };
  }, [workflowId, addAssetUrls, refreshRuns]);

  // Broadcast snapshots carry asset ids only; fetch this document's grants for new outputs.
  // Read the grants through a ref so the fetch runs once per snapshot version, not per URL update.
  const grantedUrls = React.useRef(assetUrls);
  grantedUrls.current = assetUrls;
  React.useEffect(() => {
    if (!snapshot) return;
    const missing = snapshot.attempts.some((attempt) => attempt.output.some((ref) => ownValue(grantedUrls.current, ref.assetId) === undefined));
    if (!missing) return;
    createImagesIpc.getRun({ runId: snapshot.run.runId }).then(
      (response) => {
        if (mounted.current) addAssetUrls(response.assetUrls);
      },
      // The images stay as loading placeholders; the next snapshot or reopening the workflow asks again.
      () => undefined,
    );
  }, [snapshot?.run.runId, snapshot?.version, addAssetUrls]);

  // A settled run changes what each node last produced and which nodes are out of date
  // (a node-only retry leaves its descendants behind), so re-read both once it ends.
  const settledRunId = snapshot && snapshot.run.state !== "running" ? snapshot.run.runId : null;
  React.useEffect(() => {
    if (!settledRunId) return;
    void refreshOutputs();
    void refreshRuns();
  }, [settledRunId, refreshOutputs, refreshRuns]);

  const selectRun = React.useCallback(
    async (runId: string) => {
      if (latestSnapshot.current?.run.runId === runId) {
        setInspectedSnapshot(null);
        return;
      }
      const seq = ++inspectSeq.current;
      try {
        const response = await createImagesIpc.getRun({ runId });
        if (!mounted.current || seq !== inspectSeq.current) return;
        addAssetUrls(response.assetUrls);
        if (response.snapshot) setInspectedSnapshot(response.snapshot);
      } catch (failure) {
        if (mounted.current && seq === inspectSeq.current) {
          setIssues([{ code: "error", message: failureText(failure, "Aiden could not load that run.") }]);
        }
      }
    },
    [addAssetUrls],
  );

  // Run All, Run from Here and Retry all come through here as a scope.
  // Default ("instant") starts immediately via runDirect; "large-batch" confirms above 8 requests;
  // "always" opens ConsentSheet before starting.
  const prepareAsync = React.useCallback(
    async (scope: RunScope): Promise<boolean> => {
      if (preparing.current) return false;
      preparing.current = true;
      setBusy(true);
      setIssues([]);
      try {
        const revision = await flush();
        if (!mounted.current) return false;
        if (revision === null) {
          setIssues([{ code: "unsaved", message: "Aiden could not save this workflow, so it cannot run yet." }]);
          return false;
        }
        const mode = readRunConfirmationMode();
        const skipOption = skipUnchangedRef.current ? { skipUnchanged: true as const } : {};
        if (mode === "instant") {
          const response = await createImagesIpc.runDirect({ workflowId, revision, scope, ...skipOption });
          if (!mounted.current) return false;
          if ("issues" in response) {
            setIssues(response.issues);
            return false;
          }
          setInspectedSnapshot(null);
          return true;
        }
        const response = await createImagesIpc.prepareRun({ workflowId, revision, scope, ...skipOption });
        if (!mounted.current) return false;
        if ("issues" in response) {
          setIssues(response.issues);
          return false;
        }
        if (shouldConfirmRun(mode, response.plan.totalRequests)) {
          setPlan(response.plan);
          return false;
        }
        const started = await createImagesIpc.startRun(response.plan.consentId);
        if (!mounted.current) return false;
        if ("error" in started) {
          setIssues([{ code: started.error, message: START_ERROR_MESSAGES[started.error] }]);
          return false;
        }
        setInspectedSnapshot(null);
        return true;
      } catch (failure) {
        if (mounted.current) setIssues([{ code: "error", message: failureText(failure, "The run could not be started.") }]);
        return false;
      } finally {
        preparing.current = false;
        if (mounted.current) setBusy(false);
      }
    },
    [flush, workflowId],
  );
  // Stable identity: nodes read Run from Here through the editor context.
  const prepare = React.useCallback((scope: RunScope) => void prepareAsync(scope), [prepareAsync]);

  const confirmAsync = React.useCallback(async (): Promise<boolean> => {
    if (!plan || confirming.current) return false;
    confirming.current = true;
    setBusy(true);
    try {
      const response = await createImagesIpc.startRun(plan.consentId);
      if (!mounted.current) return false;
      if ("error" in response) {
        setIssues([{ code: response.error, message: START_ERROR_MESSAGES[response.error] }]);
        return false;
      }
      setInspectedSnapshot(null);
      return true;
    } catch (failure) {
      if (mounted.current) setIssues([{ code: "error", message: failureText(failure, "The run could not be started.") }]);
      return false;
    } finally {
      confirming.current = false;
      if (mounted.current) {
        setPlan(null);
        setBusy(false);
      }
    }
  }, [plan]);

  const stop = React.useCallback(() => {
    const active = latestSnapshot.current;
    if (active?.run.state !== "running" || stoppingRef.current) return;
    stoppingRef.current = true;
    setStopping(true);
    const stopFailed = (detail?: string) => {
      stoppingRef.current = false;
      if (mounted.current) {
        setStopping(false);
        setIssues([{ code: "error", message: detail ?? "Aiden could not stop this run. Try Stop again." }]);
      }
    };
    createImagesIpc.cancelRun(active.run.runId).then(
      (result) => {
        if (!mounted.current) return;
        // A refusal for a run that has since ended is the race with its last request, not a failure.
        if (!result.ok && latestSnapshot.current?.run.runId === active.run.runId && latestSnapshot.current.run.state === "running") {
          stopFailed();
        } else if (latestSnapshot.current?.run.state !== "running") {
          stoppingRef.current = false;
          setStopping(false);
        }
      },
      (failure: unknown) => stopFailed(failureText(failure, "Aiden could not stop this run. Try Stop again.")),
    );
  }, []);

  const displayedSnapshot = inspectedSnapshot ?? snapshot;

  return {
    snapshot,
    displayedSnapshot,
    runs,
    selectedRunId: displayedSnapshot?.run.runId ?? null,
    selectRun: (runId: string) => void selectRun(runId),
    refreshRuns,
    plan,
    issues,
    busy,
    stopping,
    running: snapshot?.run.state === "running",
    skipUnchanged,
    setSkipUnchanged,
    prepare,
    prepareAsync,
    confirm: () => void confirmAsync(),
    confirmAsync,
    // Dismissing sends nothing; the unused consent expires in main.
    dismiss: () => setPlan(null),
    stop,
    clearIssues: () => setIssues([]),
  };
}
