import * as React from "react";
import { Copy, X } from "lucide-react";
import {
  AIDEN_UI_LIMITS,
  AIDEN_UI_RENDER_BUDGET,
  type AidenUiActionV1,
  type AidenUiNodeV1,
  type ChatUiVisualV1,
} from "../../shared/aiden-ui/types";
import { evaluate, truthy, type AidenUiScope } from "../../shared/aiden-ui/evaluate";
import { ownEntry, ownField } from "../../shared/aiden-ui/own";
import { parseAidenUiData } from "../../shared/aiden-ui/props";
import { MAX_GUEST_PROMPT_CHARS } from "../../shared/generative-ui-bridge";
import { cn } from "../../lib/ui-utils";
import { Button, ErrorBoundary } from "../ui-core";
import { CATALOG_COMPONENTS } from "./components";
import { AidenUiContext, asString, type AidenUiRenderContext } from "./render-context";
import { useLinkOpener } from "../../lib/link-opener-context";
import { VisualCaptionActions, type VisualMenuAction } from "../visual-actions-menu";

/**
 * Draws a native Aiden UI visual: the model's component tree rendered with
 * Aiden's own components. Local interactions (bound inputs, setState) run
 * here without a model call. Follow-ups, copies, and links leave through
 * `onAction`, and a link always asks first.
 */

export type AidenUiAction =
  | { kind: "send"; text: string }
  | { kind: "copy"; text: string }
  | { kind: "open"; url: string }
  /** Workspace artifacts only: put text in the chat's composer without sending it. */
  | { kind: "compose"; text: string }
  /** Workspace artifacts only: run one of the page's declared buttons with these values. */
  | { kind: "run"; name: string; args: unknown[] };

function initialState(visual: ChatUiVisualV1): Record<string, unknown> {
  return { ...(visual.state ?? {}) };
}

function renderNodes(
  nodes: readonly AidenUiNodeV1[] | undefined,
  ctx: AidenUiRenderContext,
): React.ReactNode {
  if (!nodes?.length) return null;
  return nodes.map((node) => renderNode(node, ctx, node.k));
}

function renderNode(node: AidenUiNodeV1, ctx: AidenUiRenderContext, key: string): React.ReactNode {
  if (ctx.budget.nodes <= 0) return null;
  ctx.budget.nodes -= 1;
  if (node.t === "#text") return <React.Fragment key={key}>{node.s}</React.Fragment>;
  if (node.t === "#expr")
    return (
      <React.Fragment key={key}>
        {node.e ? asString(evaluate(node.e, ctx.scope)) : null}
      </React.Fragment>
    );
  if (node.t === "If") {
    const test = node.p?.test;
    const show = test && "op" in test ? truthy(evaluate(test, ctx.scope)) : false;
    return show ? <React.Fragment key={key}>{ctx.renderChildren(node.c)}</React.Fragment> : null;
  }
  if (node.t === "Each") {
    const source = node.p?.in;
    const list = source && "op" in source ? evaluate(source, ctx.scope) : undefined;
    if (!Array.isArray(list)) return null;
    const asProp = node.p?.as;
    const name = (asProp && "op" in asProp ? asString(evaluate(asProp, ctx.scope)) : "") || "item";
    const items: React.ReactNode[] = [];
    for (const [index, item] of list.slice(0, AIDEN_UI_LIMITS.eachIterations).entries()) {
      if (ctx.budget.iterations <= 0 || ctx.budget.nodes <= 0) break;
      ctx.budget.iterations -= 1;
      items.push(
        <React.Fragment key={index}>
          {ctx.renderChildren(node.c, {
            ...ctx.scope,
            vars: { ...ctx.scope.vars, [name]: item, [`${name}Index`]: index },
          })}
        </React.Fragment>,
      );
    }
    return <React.Fragment key={key}>{items}</React.Fragment>;
  }
  // Only catalog names draw; an inherited name such as `constructor` is not a component.
  const Component = ownEntry(CATALOG_COMPONENTS, node.t);
  if (!Component) return null;
  return <Component key={key} node={node} ctx={ctx} />;
}

export interface AidenUiBlockProps {
  visual: ChatUiVisualV1;
  /** A visual still being written: shown, but inert. */
  draft?: boolean;
  onAction?: (action: AidenUiAction) => void;
  /** Called with the full local state after every change (callers debounce). */
  onStateChange?: (state: Record<string, unknown>) => void;
  /** The message's image attachments, for `<Image attachment="…">`. */
  attachments?: readonly { id: string; mimeType: string; data?: string; url?: string }[];
  /** Offscreen snapshots draw the visual alone, without its caption row. */
  hideCaption?: boolean;
  /** A reply is running: confirming a follow-up adds it to the draft instead. */
  followUpBusy?: boolean;
  /**
   * Hosts that confirm follow-ups in their own UI (the phone viewer) get the
   * requested text here instead of the inline Send chip.
   */
  onFollowUp?: (text: string) => void;
  /**
   * More things the person can do with this visual (Keep in Artifacts). With
   * any, the caption's Copy button becomes an Actions menu that lists Copy first.
   */
  actions?: readonly VisualMenuAction[];
}

/**
 * A visual sits outside the prose error boundary, so one that fails to draw
 * is contained here: it shows its plain-text rendering and the transcript keeps going.
 */
export function AidenUiBlock(props: AidenUiBlockProps) {
  return (
    <ErrorBoundary fallback={<AidenUiFallback visual={props.visual} />} resetKey={props.visual}>
      <AidenUiVisualBody {...props} />
    </ErrorBoundary>
  );
}

function AidenUiFallback({ visual }: { visual: ChatUiVisualV1 }) {
  return (
    <section
      role="figure"
      aria-label={visual.title}
      data-aiden-ui-failed=""
      className="aiden-inline-visual min-w-0 p-0 text-primary"
    >
      <p className="m-0 whitespace-pre-wrap break-words text-small text-secondary">
        {visual.fallbackText || visual.title}
      </p>
    </section>
  );
}

function AidenUiVisualBody({
  visual,
  draft = false,
  onAction,
  onStateChange,
  attachments,
  hideCaption = false,
  followUpBusy = false,
  onFollowUp,
  actions,
}: AidenUiBlockProps) {
  const { openLink } = useLinkOpener();
  const [state, setLocalState] = React.useState<Record<string, unknown>>(() =>
    initialState(visual),
  );
  const stateRef = React.useRef(state);
  /** True once the user changed something here; saved state then merges instead of replacing. */
  const touchedRef = React.useRef(false);
  const [pendingFollowUp, setPendingFollowUp] = React.useState<string | null>(null);
  // A newer saved state (a revisit after the cache refreshed, or a revision
  // that declares new keys) re-seeds an untouched visual and fills in keys a
  // touched one does not have yet.
  const savedState = JSON.stringify(visual.state ?? {});
  const seededState = React.useRef(savedState);
  React.useEffect(() => {
    if (seededState.current === savedState) return;
    seededState.current = savedState;
    const incoming = JSON.parse(savedState) as Record<string, unknown>;
    const next = touchedRef.current ? { ...incoming, ...stateRef.current } : incoming;
    stateRef.current = next;
    setLocalState(next);
  }, [savedState]);
  const data = React.useMemo(() => parseAidenUiData(visual.dataJson), [visual.dataJson]);
  const onActionRef = React.useRef(onAction);
  const onStateChangeRef = React.useRef(onStateChange);
  const onFollowUpRef = React.useRef(onFollowUp);
  React.useLayoutEffect(() => {
    onActionRef.current = onAction;
    onStateChangeRef.current = onStateChange;
    onFollowUpRef.current = onFollowUp;
  }, [onAction, onStateChange, onFollowUp]);

  const setState = React.useCallback(
    (key: string, value: unknown) => {
      if (draft) return;
      const current = stateRef.current;
      if (Object.is(ownField(current, key), value)) return;
      const next = { ...current, [key]: value };
      stateRef.current = next;
      touchedRef.current = true;
      setLocalState(next);
      onStateChangeRef.current?.(next);
    },
    [draft],
  );

  const copyText = React.useCallback((text: string) => {
    void navigator.clipboard?.writeText(text).then(
      () =>
        void import("../ui-toast").then(({ toast }) => {
          toast.success("Copied");
        }),
      () =>
        void import("../ui-toast").then(({ toast }) => {
          toast.error("Could not copy");
        }),
    );
  }, []);

  const runAction = React.useCallback(
    (action: AidenUiActionV1, scope: AidenUiScope) => {
      if (draft) return;
      switch (action.act) {
        case "set":
          setState(action.key, evaluate(action.value, scope));
          return;
        case "send": {
          // Like HTML visuals, a follow-up never sends by itself: Aiden shows
          // the exact text and only the user's confirmation sends it.
          const text = asString(evaluate(action.text, scope)).trim();
          if (!text || text.length > MAX_GUEST_PROMPT_CHARS) return;
          if (onFollowUpRef.current) onFollowUpRef.current(text);
          else setPendingFollowUp(text);
          return;
        }
        case "copy": {
          const text = asString(evaluate(action.text, scope));
          if (!text) return;
          copyText(text);
          onActionRef.current?.({ kind: "copy", text });
          return;
        }
        case "compose": {
          const text = asString(evaluate(action.text, scope)).trim();
          if (text && text.length <= MAX_GUEST_PROMPT_CHARS)
            onActionRef.current?.({ kind: "compose", text });
          return;
        }
        case "run":
          // The host confirms and runs the saved command; the page supplies only values.
          onActionRef.current?.({
            kind: "run",
            name: action.name,
            args: action.a.map((arg) => evaluate(arg, scope)),
          });
          return;
        case "open": {
          const url = asString(evaluate(action.url, scope));
          try {
            if (new URL(url).protocol === "https:" && openLink(url, { forcePrompt: true })) {
              onActionRef.current?.({ kind: "open", url });
            }
          } catch {
            // Not a URL: nothing to open.
          }
          return;
        }
      }
    },
    [copyText, draft, openLink, setState],
  );

  const attachmentSource = React.useCallback(
    (id: string) => {
      const match = attachments?.find((attachment) => attachment.id === id);
      if (!match || !/^image\/(png|jpeg|gif|webp)$/u.test(match.mimeType)) return undefined;
      if (match.data) return `data:${match.mimeType};base64,${match.data}`;
      // An image stored beside the chat loads by its private link.
      return match.url?.startsWith("aiden-attachment:") ? match.url : undefined;
    },
    [attachments],
  );

  // A fresh budget per render: nested loops share it rather than multiply.
  const budget = {
    iterations: AIDEN_UI_RENDER_BUDGET.iterations,
    nodes: AIDEN_UI_RENDER_BUDGET.nodes,
  };
  const make = (scope: AidenUiScope): AidenUiRenderContext => {
    const context: AidenUiRenderContext = {
      scope,
      draft,
      budget,
      state,
      setState,
      runAction,
      attachmentSource,
      renderChildren: (nodes, childScope) =>
        renderNodes(nodes, childScope ? make(childScope) : context),
    };
    return context;
  };
  const ctx = make({ vars: { ...data, ...state }, locale: navigator.language || "en-US" });

  return (
    <section
      role="figure"
      aria-label={visual.title}
      aria-busy={draft || undefined}
      className="aiden-inline-visual relative min-w-0 p-0 text-primary"
      data-aiden-ui={visual.id}
      data-layout={visual.layout === "wide" ? "wide" : undefined}
    >
      <AidenUiContext.Provider value={ctx}>
        <div
          className={cn("flex min-w-0 flex-col gap-3", draft && "opacity-80")}
          inert={draft || undefined}
        >
          {ctx.renderChildren(visual.tree.c)}
        </div>
      </AidenUiContext.Provider>
      {pendingFollowUp !== null && !draft ? (
        // Aiden's own UI, outside the visual: the only way its text is sent.
        <div
          role="group"
          aria-label={`Follow-up suggested by ${visual.title}`}
          className="aiden-inline-visual-followup"
        >
          <span className="min-w-0 flex-1 text-small text-secondary" aria-live="polite">
            <span className="sr-only">Suggested follow-up: </span>
            <span className="line-clamp-3 break-words" title={pendingFollowUp}>
              “{pendingFollowUp}”
            </span>
          </span>
          <Button
            size="small"
            variant="accent"
            onClick={() => {
              const text = pendingFollowUp;
              setPendingFollowUp(null);
              onActionRef.current?.({ kind: "send", text });
            }}
          >
            {followUpBusy ? "Add to draft" : "Send"}
          </Button>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label="Dismiss follow-up"
            onClick={() => setPendingFollowUp(null)}
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      ) : null}
      {draft || hideCaption ? null : (
        <div className="aiden-inline-visual-caption">
          <span className="min-w-0 flex-1 truncate text-small text-tertiary">{visual.title}</span>
          <VisualCaptionActions
            title={visual.title}
            primary={{
              ariaLabel: `Copy ${visual.title} as text`,
              menuLabel: "Copy as text",
              icon: Copy,
              onSelect: () => copyText(visual.fallbackText),
            }}
            extras={actions}
          />
        </div>
      )}
    </section>
  );
}
