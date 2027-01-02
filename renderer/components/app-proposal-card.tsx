// Calm, minimal inline card for host-owned 1-click App Proposals (MCP, Providers,
// Workspaces, Bots, Skills, Hooks, Agents, Limits/Shortcuts/Updates).
//
// Security & performance invariants:
// - Displays full proposal details + warnings + scope narrowing.
// - Masked `<input type="password">` inputs are uncontrolled DOM refs (zero secrets in React state,
//   zero per-keystroke re-renders), cleared immediately after submit and before unmount.
// - Lazily loads via IntersectionObserver and unsubscribes from IPC once settled.

import * as React from "react";
import { ChevronDown, ChevronRight, ExternalLink, FolderGit2 } from "lucide-react";
import { Button, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui";
import { browserApi } from "../lib/ipc";
import { appProposalsApi } from "../lib/ipc-app-proposals";
import { mcpApi } from "../lib/ipc-settings";
import { useOptionalNewChatActions } from "../lib/new-chat-actions";
import {
  isSafeProposalExternalUrl,
  PROBLEM_REPORT_PROPOSAL_KIND,
  PROBLEM_REPORT_REPO_CLONE_URL,
  type AppProposalDetailRow,
  type AppProposalRef,
  type AppProposalView,
} from "../shared/app-proposals";

export function AppProposalCard({
  proposalRef,
  chatId,
}: {
  proposalRef: AppProposalRef;
  chatId: string;
}) {
  return (
    <AppProposalCardContent
      key={`${chatId}:${proposalRef.id}`}
      proposalRef={proposalRef}
      chatId={chatId}
    />
  );
}

function AppProposalCardContent({
  proposalRef,
  chatId,
}: {
  proposalRef: AppProposalRef;
  chatId: string;
}) {
  const newChatActions = useOptionalNewChatActions();
  const [view, setView] = React.useState<AppProposalView | null>(null);
  const [loadState, setLoadState] = React.useState<"idle" | "loading" | "ready" | "not_found">(
    "idle",
  );
  const [scopeId, setScopeId] = React.useState<string | undefined>(undefined);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string>("");
  const [oauthBusy, setOauthBusy] = React.useState(false);
  const [oauthDone, setOauthDone] = React.useState(false);
  const [postActionBusy, setPostActionBusy] = React.useState(false);
  const [visible, setVisible] = React.useState(() => typeof IntersectionObserver === "undefined");
  const rootRef = React.useRef<HTMLElement | null>(null);
  const passwordRefs = React.useRef<Map<string, HTMLInputElement>>(new Map());
  const loadEpochRef = React.useRef(0);

  // Gate initial IPC fetch until card approaches the viewport.
  React.useEffect(() => {
    if (visible) return;
    const node = rootRef.current;
    if (!node || typeof IntersectionObserver === "undefined") {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "200px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [visible]);

  const load = React.useCallback(async () => {
    const epoch = ++loadEpochRef.current;
    setLoadState((prev) => (prev === "idle" ? "loading" : prev));
    try {
      const next = await appProposalsApi.get(chatId, proposalRef.id);
      if (epoch !== loadEpochRef.current) return;
      if (next) {
        setView(next);
        setLoadState("ready");
        setScopeId((prev) => prev ?? next.defaultScopeId ?? next.scopeOptions?.[0]?.id);
      } else {
        setView(null);
        setLoadState("not_found");
      }
    } catch {
      if (epoch !== loadEpochRef.current) return;
      // Keep a card that is already showing: one failed refresh does not retire it.
      setLoadState((prev) => (prev === "ready" ? prev : "not_found"));
    }
  }, [chatId, proposalRef.id]);

  const isTerminal = view !== null && view.status !== "pending";

  React.useEffect(() => {
    if (visible) void load();
  }, [visible, load]);

  // No need to stay subscribed once the proposal is already settled.
  React.useEffect(() => {
    if (!visible || isTerminal) return;
    let active = true;
    const unsub = appProposalsApi.onChanged((event) => {
      if (active && event.proposalId === proposalRef.id) void load();
    });
    return () => {
      active = false;
      unsub();
    };
  }, [visible, isTerminal, load, proposalRef.id]);

  // Clear password DOM inputs before unmount so password managers do not prompt to save.
  React.useEffect(() => {
    const passwordInputs = passwordRefs.current;
    return () => {
      for (const el of passwordInputs.values()) {
        el.value = "";
      }
      passwordInputs.clear();
    };
  }, []);

  // Check real OAuth authorization state on settled OAuth cards so reloads show "Signed in".
  React.useEffect(() => {
    if (view?.status !== "approved" || !view.oauthServerId) return;
    let active = true;
    void mcpApi
      .oauthStatus(view.oauthServerId)
      .then((res) => {
        if (active && res.authorized) setOauthDone(true);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [view?.status, view?.oauthServerId]);

  const activeScope = React.useMemo(() => {
    if (!view?.scopeOptions?.length) return undefined;
    return view.scopeOptions.find((o) => o.id === scopeId) ?? view.scopeOptions[0];
  }, [view, scopeId]);

  const clearPasswordInputs = () => {
    for (const el of passwordRefs.current.values()) {
      el.value = "";
    }
  };

  const submit = async (decision: "approve" | "decline") => {
    if (!view || busy) return;
    setBusy(true);
    setError("");
    const submittedSecrets: Record<string, string> = {};
    if (decision === "approve") {
      for (const [key, el] of passwordRefs.current.entries()) {
        if (el.value) submittedSecrets[key] = el.value;
      }
    }
    try {
      const updated = await appProposalsApi.respond(chatId, {
        proposalId: view.id,
        decision,
        digest: activeScope?.digest ?? view.digest,
        ...(activeScope ? { scopeId: activeScope.id } : {}),
        ...(decision === "approve" && Object.keys(submittedSecrets).length > 0
          ? { secrets: submittedSecrets }
          : {}),
      });
      clearPasswordInputs();
      setView(updated);
      setLoadState("ready");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not apply proposal.");
    } finally {
      setBusy(false);
    }
  };

  const handleOAuthSignIn = async () => {
    if (!view?.oauthServerId || oauthBusy) return;
    setOauthBusy(true);
    setError("");
    try {
      const servers = await mcpApi.list();
      const target = servers.find((s) => s.id === view.oauthServerId);
      if (!target) throw new Error("MCP server is no longer configured.");
      const res = await mcpApi.authorize(target);
      if (!res.authorized) throw new Error(res.connectionError ?? "Sign-in was not completed.");
      setOauthDone(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Sign-in was cancelled or failed.");
    } finally {
      setOauthBusy(false);
    }
  };

  const safeExternalLink = React.useMemo(() => {
    if (view?.status !== "approved" || !view.externalLink) return null;
    const label = view.externalLink.label.trim();
    const url = view.externalLink.url.trim();
    if (!label || !isSafeProposalExternalUrl(url, view.kind)) return null;
    return { label, url };
  }, [view?.status, view?.externalLink, view?.kind]);

  const handleOpenExternalLink = async () => {
    if (!safeExternalLink || postActionBusy) return;
    setPostActionBusy(true);
    setError("");
    try {
      await browserApi.openExternal(safeExternalLink.url);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not open external link.");
    } finally {
      setPostActionBusy(false);
    }
  };

  const handleWorkspaceHandoff = async () => {
    const handoff = view?.status === "approved" ? view.workspaceHandoff : undefined;
    if (!handoff || !newChatActions || postActionBusy) return;
    setPostActionBusy(true);
    setError("");
    try {
      if (handoff.workspaceId) {
        await newChatActions.openNewChatIn(handoff.workspaceId, {
          newWorktree: true,
          initialText: handoff.initialText,
        });
      } else {
        const cloneUrl =
          view?.kind === PROBLEM_REPORT_PROPOSAL_KIND
            ? PROBLEM_REPORT_REPO_CLONE_URL
            : handoff.repoUrl?.trim() || undefined;
        await newChatActions.cloneRepositoryForNewChat({
          ...(cloneUrl ? { url: cloneUrl } : {}),
          ...(handoff.initialText.trim() ? { initialText: handoff.initialText } : {}),
        });
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not open fix workspace.");
    } finally {
      setPostActionBusy(false);
    }
  };

  // Compact calm receipt while loading or if proposal was pruned/expired.
  if (loadState === "idle" || loadState === "loading") {
    return (
      <section
        ref={rootRef}
        aria-label={proposalRef.title}
        className="my-2 flex items-center justify-between gap-2 rounded-card bg-well px-4 py-2.5"
      >
        <div className="min-w-0 flex-1 truncate">
          <span className="text-small font-medium">{proposalRef.title}</span>
          <span className="ml-2 text-mini text-secondary">{proposalRef.summary}</span>
        </div>
      </section>
    );
  }

  if (loadState === "not_found" || !view) {
    return (
      <section
        ref={rootRef}
        aria-label={proposalRef.title}
        className="my-2 flex items-center justify-between gap-2 rounded-card bg-well px-4 py-2.5"
      >
        <div className="min-w-0 flex-1">
          <span className="text-small font-medium">{proposalRef.title}</span>
          <span className="ml-2 text-mini text-secondary">Proposal no longer active.</span>
        </div>
      </section>
    );
  }

  // Calm 1-line receipt once settled (with optional post-approval actions).
  if (view.status !== "pending") {
    const showWorkspaceHandoff = Boolean(
      view.status === "approved" && view.workspaceHandoff?.label.trim() && newChatActions,
    );
    const hasPostActions = Boolean(
      (view.status === "approved" && view.oauthServerId) ||
      safeExternalLink ||
      showWorkspaceHandoff,
    );
    return (
      <section
        ref={rootRef}
        aria-label={view.title}
        className="my-2 flex flex-wrap items-center justify-between gap-2 rounded-card bg-well px-4 py-2.5"
      >
        <div className="min-w-0 flex-1">
          <span className="text-small font-medium">{view.title}</span>
          <span className="ml-2 text-mini text-secondary">
            {view.outcomeMessage ?? (view.status === "approved" ? "Applied." : "Declined.")}
          </span>
        </div>
        {hasPostActions ? (
          <div className="flex flex-wrap items-center gap-1.5">
            {view.status === "approved" && view.oauthServerId && !oauthDone ? (
              <Button size="small" disabled={oauthBusy} onClick={() => void handleOAuthSignIn()}>
                {oauthBusy ? "Signing in…" : "Sign in"}
              </Button>
            ) : oauthDone ? (
              <span className="text-mini text-secondary">Signed in</span>
            ) : null}
            {safeExternalLink ? (
              <Button
                size="small"
                variant="muted"
                disabled={postActionBusy}
                onClick={() => void handleOpenExternalLink()}
              >
                <ExternalLink className="size-3.5" aria-hidden="true" />
                {safeExternalLink.label}
              </Button>
            ) : null}
            {showWorkspaceHandoff && view.workspaceHandoff ? (
              <Button
                size="small"
                variant="muted"
                disabled={postActionBusy}
                onClick={() => void handleWorkspaceHandoff()}
              >
                <FolderGit2 className="size-3.5" aria-hidden="true" />
                {view.workspaceHandoff.label}
              </Button>
            ) : null}
          </div>
        ) : null}
        {error ? (
          <p role="alert" className="w-full text-mini text-status-red">
            {error}
          </p>
        ) : null}
      </section>
    );
  }

  const scopeFieldLabel = view.kind === PROBLEM_REPORT_PROPOSAL_KIND ? "Action" : "Scope";

  return (
    <section
      ref={rootRef}
      aria-label={view.title}
      className="my-2 min-w-0 space-y-3 rounded-card bg-well px-4 py-3.5"
    >
      <div className="space-y-0.5">
        <h3 className="text-small font-semibold">{view.title}</h3>
        <p className="text-mini text-secondary">{view.summary}</p>
      </div>

      {view.warnings?.length ? (
        <div className="space-y-1 rounded-menu bg-status-warning-surface px-3 py-2 text-mini text-status-warning">
          {view.warnings.map((warning, idx) => (
            <p key={idx}>{warning}</p>
          ))}
        </div>
      ) : null}

      {view.details.length ? (
        <dl className="space-y-1.5 text-mini">
          {view.details.map((row, idx) =>
            row.collapsible ? (
              <CollapsibleDetailRow key={idx} row={row} />
            ) : row.multiline ? (
              <div key={idx} className="space-y-1">
                <dt className="text-secondary">{row.label}</dt>
                <dd>
                  {row.monospace ? (
                    <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-menu bg-input px-2.5 py-2 font-mono text-mini text-primary">
                      {row.value}
                    </pre>
                  ) : (
                    <div className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-menu bg-input px-2.5 py-2 text-mini text-primary">
                      {row.value}
                    </div>
                  )}
                </dd>
              </div>
            ) : (
              <div key={idx} className="flex items-baseline justify-between gap-3">
                <dt className="shrink-0 text-secondary">{row.label}</dt>
                <dd
                  className={`min-w-0 whitespace-pre-wrap text-right [overflow-wrap:anywhere] ${row.monospace ? "font-mono" : ""}`}
                >
                  {row.value}
                </dd>
              </div>
            ),
          )}
        </dl>
      ) : null}

      {view.scopeOptions && view.scopeOptions.length > 1 ? (
        <div className="space-y-1 pt-1">
          <div className="flex items-center justify-between gap-3">
            <span className="text-mini text-secondary">{scopeFieldLabel}</span>
            <Select value={activeScope?.id ?? ""} onValueChange={(v) => setScopeId(v)}>
              <SelectTrigger aria-label={scopeFieldLabel} className="max-w-60">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {view.scopeOptions.map((opt) => (
                  <SelectItem key={opt.id} value={opt.id}>
                    {opt.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {activeScope?.description ? (
            <p className="text-mini text-secondary">{activeScope.description}</p>
          ) : null}
        </div>
      ) : null}

      {view.secretFields?.length ? (
        <div className="space-y-2 pt-1">
          {view.secretFields.map((field) => {
            const inputId = `proposal-${view.id}-${field.key}`;
            return (
              <div key={field.key} className="space-y-1">
                <label htmlFor={inputId} className="block text-mini font-medium">
                  {field.label}
                  {field.required ? "" : " (optional)"}
                </label>
                <Input
                  id={inputId}
                  ref={(el) => {
                    if (el) passwordRefs.current.set(field.key, el);
                    else passwordRefs.current.delete(field.key);
                  }}
                  type="password"
                  autoComplete="new-password"
                  placeholder={field.placeholder ?? "Paste secret value"}
                  disabled={busy}
                />
                {field.description ? (
                  <p className="text-mini text-tertiary">{field.description}</p>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}

      {error ? (
        <p role="alert" className="text-mini text-status-red">
          {error}
        </p>
      ) : null}

      <div className="flex items-center justify-end gap-2 pt-1">
        <Button
          size="small"
          variant="transparent"
          disabled={busy}
          onClick={() => void submit("decline")}
        >
          Decline
        </Button>
        <Button size="small" disabled={busy} onClick={() => void submit("approve")}>
          {busy ? "Applying…" : (view.approveLabel ?? "Approve")}
        </Button>
      </div>
    </section>
  );
}

function CollapsibleDetailRow({ row }: { row: AppProposalDetailRow }) {
  const [expanded, setExpanded] = React.useState(false);
  const panelId = React.useId();

  return (
    <div className="space-y-1.5 pt-0.5">
      <dt>
        <button
          type="button"
          aria-expanded={expanded}
          aria-controls={panelId}
          onClick={() => setExpanded((prev) => !prev)}
          className="inline-flex items-center gap-1 rounded-sm py-0.5 text-mini text-secondary transition-colors duration-(--motion-duration) ease-standard hover:text-primary"
        >
          {expanded ? (
            <ChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
          ) : (
            <ChevronRight className="size-3.5 shrink-0" aria-hidden="true" />
          )}
          <span>{row.label}</span>
        </button>
      </dt>
      {expanded ? (
        <dd id={panelId}>
          {row.monospace ? (
            <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-menu bg-input px-2.5 py-2 font-mono text-mini text-primary">
              {row.value}
            </pre>
          ) : (
            <div className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-menu bg-input px-2.5 py-2 text-mini text-primary">
              {row.value}
            </div>
          )}
        </dd>
      ) : null}
    </div>
  );
}
