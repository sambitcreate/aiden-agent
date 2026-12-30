import * as React from "react";
import { ArrowUp, CircleStop, Sparkles, Trash2, X } from "lucide-react";
import { BTW_LIMITS } from "../shared/btw";
import type { BtwEventV1 } from "../shared/btw";
import { useOptionalEffectiveBindings } from "../lib/command-system";
import {
  applyTextareaNewline,
  matchComposerKeyAction,
  resolveComposerShortcutBindings,
} from "../lib/composer-shortcuts";
import { isEscapeKey } from "../lib/dismiss-key";
import { Badge, Button, Textarea, toast } from "./ui";

export type BtwCardStatus = "starting" | "running" | "completed" | "failed" | "cancelled";

export interface BtwCardView {
  requestId: string;
  question: string;
  answer: string;
  status: BtwCardStatus;
  message?: string;
  hasHistory: boolean;
  contextTrimmed: boolean;
}

export type BtwLiveView = BtwCardView & { sequence: number };

export function reduceBtwView(current: BtwLiveView | null, event: BtwEventV1): BtwLiveView | null {
  if (event.type === "started") {
    return {
      requestId: event.requestId,
      question: event.question,
      answer: "",
      status: "running",
      hasHistory: event.hasHistory,
      contextTrimmed: event.contextTrimmed,
      sequence: event.sequence,
    };
  }
  if (!current || current.requestId !== event.requestId || event.sequence <= current.sequence) {
    return current;
  }
  if (event.type === "delta") {
    return { ...current, answer: current.answer + event.delta, sequence: event.sequence };
  }
  if (event.type === "reset") {
    return { ...current, answer: "", sequence: event.sequence };
  }
  if (event.type === "terminal") {
    return {
      ...current,
      answer: event.answer ?? current.answer,
      message: event.message,
      status: event.status,
      contextTrimmed: event.contextTrimmed,
      hasHistory: event.status === "completed" || current.hasHistory,
      sequence: event.sequence,
    };
  }
  return null;
}

export function BtwCard({
  view,
  onAsk,
  onCancel,
  onClear,
  onClose,
}: {
  view: BtwCardView;
  onAsk(question: string): void | Promise<void>;
  onCancel(): void | Promise<void>;
  onClear(): void | Promise<void>;
  onClose(): void | Promise<void>;
}) {
  const [draft, setDraft] = React.useState("");
  const composerBindings = resolveComposerShortcutBindings(useOptionalEffectiveBindings());
  const running = view.status === "starting" || view.status === "running";
  const response =
    view.answer ||
    view.message ||
    (running ? "Thinking alongside this chat…" : "No answer was returned.");

  const submit = React.useCallback(() => {
    const question = draft.trim();
    if (!question || running) return;
    setDraft("");
    Promise.resolve(onAsk(question)).catch((error: unknown) => {
      // The pane refused the side question: give the text back and say why.
      setDraft((current) => current || question);
      toast.error(error instanceof Error ? error.message : "Couldn't ask the side question.");
    });
  }, [draft, onAsk, running]);

  return (
    <section
      className="overflow-hidden rounded-popover bg-popover shadow-popover"
      aria-labelledby="btw-card-title"
      aria-busy={running}
    >
      <header className="flex items-center gap-2 border-b border-separator px-4 py-3">
        <span className="grid size-7 place-items-center rounded-control bg-control text-secondary">
          <Sparkles className="size-3.5" aria-hidden="true" />
        </span>
        <h2 id="btw-card-title" className="text-strong font-medium text-primary">
          Side question
        </h2>
        <Badge color="gray" size="compact">
          Ephemeral
        </Badge>
        <div className="ml-auto flex items-center gap-1">
          {running ? (
            <Button
              variant="transparent"
              size="small"
              iconOnly
              aria-label="Cancel side question"
              disabled={view.status === "starting"}
              onClick={() => void onCancel()}
            >
              <CircleStop className="size-4" aria-hidden="true" />
            </Button>
          ) : view.hasHistory ? (
            <Button
              variant="transparent"
              size="small"
              iconOnly
              aria-label="Clear side-question history"
              onClick={() => void onClear()}
            >
              <Trash2 className="size-4" aria-hidden="true" />
            </Button>
          ) : null}
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-label="Close side question"
            disabled={view.status === "starting"}
            onClick={() => void onClose()}
          >
            <X className="size-4" aria-hidden="true" />
          </Button>
        </div>
      </header>

      <div className="max-h-72 overflow-y-auto px-4 py-3">
        <p className="rounded-card bg-well px-3 py-2 text-regular text-secondary">
          {view.question}
        </p>
        <div
          className="mt-3 whitespace-pre-wrap text-regular leading-relaxed text-primary"
          aria-live="polite"
        >
          {response}
        </div>
        {view.contextTrimmed ? (
          <p className="mt-2 text-small text-secondary">
            Older chat context was trimmed to fit this model.
          </p>
        ) : null}
      </div>

      <footer className="border-t border-separator px-3 py-2.5">
        <div className="text-entry-shell flex items-end gap-2 rounded-card bg-input px-3 py-2 transition-colors duration-(--motion-duration) ease-standard focus-within:bg-control">
          <Textarea
            value={draft}
            rows={1}
            maxLength={BTW_LIMITS.questionCodePoints}
            disabled={running}
            aria-label="Ask a follow-up side question"
            placeholder={running ? "Wait for this answer…" : "Ask a follow-up"}
            className="max-h-24 min-h-7 min-w-0 flex-1 resize-none border-0 bg-transparent p-0 py-1 shadow-none focus:bg-transparent"
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (isEscapeKey(event)) {
                event.preventDefault();
                void onClose();
                return;
              }
              const action = matchComposerKeyAction(event, composerBindings);
              if (action === "submit" || action === "submitAlternate") {
                event.preventDefault();
                submit();
              } else if (action === "newline") {
                event.preventDefault();
                applyTextareaNewline(event.currentTarget, draft, setDraft);
              }
            }}
          />
          <Button
            variant="accent"
            size="small"
            iconOnly
            className="shrink-0"
            aria-label="Ask follow-up side question"
            disabled={running || !draft.trim()}
            onClick={submit}
          >
            <ArrowUp className="size-4" aria-hidden="true" />
          </Button>
        </div>
        <p className="mt-2 px-1 text-small text-secondary">
          Uses this chat as read-only context. Questions and answers are not added to the
          transcript.
        </p>
      </footer>
    </section>
  );
}
