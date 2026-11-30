import type { NodeProps } from "@xyflow/react";
import { ClipboardList, Plus, X } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { Badge, Button, Input, Text, Textarea } from "../../components/ui";
import { PROMPT_LIST_MAX_ITEMS, parsePromptListFromText } from "../../shared/images/prompt-list";
import { extractPromptVariables } from "../../shared/images/prompt-variables";
import { areFlowNodePropsEqual, useWorkflowEditorActions, useWorkflowEditorUi } from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

export function collectPromptListVariables(items: readonly string[]): string[] {
  const seen = new Set<string>();
  const vars: string[] = [];
  for (const item of items) {
    for (const name of extractPromptVariables(item)) {
      if (!seen.has(name)) {
        seen.add(name);
        vars.push(name);
      }
    }
  }
  return vars;
}

/**
 * Splits a multi-line paste inside a prompt row into separate rows capped at `PROMPT_LIST_MAX_ITEMS`.
 * Returns `null` for single-line pastes so standard inline text paste stays untouched.
 */
export function mergePastedPromptList(
  items: readonly string[],
  targetIndex: number,
  pastedText: string,
  options: { replaceTarget?: boolean } = {},
): string[] | null {
  if (!/\r?\n/u.test(pastedText)) return null;
  const parsed = parsePromptListFromText(pastedText);
  if (parsed.length < 2) return null;
  const safe = items.length > 0 ? items : [""];
  const index = Math.max(0, Math.min(safe.length - 1, targetIndex));
  const replaceTarget = options.replaceTarget ?? safe[index]?.trim().length === 0;
  const before = safe.slice(0, replaceTarget ? index : index + 1);
  const after = safe.slice(index + 1);
  return [...before, ...parsed, ...after].slice(0, PROMPT_LIST_MAX_ITEMS);
}

/** Applies a bulk-pasted list of prompts by replacing or appending, capped at `PROMPT_LIST_MAX_ITEMS`. */
export function applyBulkPromptList(
  currentItems: readonly string[],
  pastedText: string,
  mode: "replace" | "append",
): string[] | null {
  const parsed = parsePromptListFromText(pastedText);
  if (parsed.length === 0) return null;
  if (mode === "replace") return parsed.slice(0, PROMPT_LIST_MAX_ITEMS);
  const existing = currentItems.filter((item) => item.trim().length > 0);
  return [...existing, ...parsed].slice(0, PROMPT_LIST_MAX_ITEMS);
}

export interface PromptListNodeBodyProps {
  items: readonly string[];
  onChange(items: string[], coalesce?: boolean): void;
}

export function PromptListNodeBody({ items, onChange }: PromptListNodeBodyProps) {
  const [pasteOpen, setPasteOpen] = React.useState(false);
  const [pasteDraft, setPasteDraft] = React.useState("");
  const pasteAreaRef = React.useRef<HTMLTextAreaElement>(null);
  const pastePanelId = React.useId();

  React.useEffect(() => {
    if (pasteOpen) pasteAreaRef.current?.focus();
  }, [pasteOpen]);

  const safeItems = items.length > 0 ? items : [""];
  const nonEmptyCount = safeItems.filter((item) => item.trim().length > 0).length;
  const variables = React.useMemo(() => collectPromptListVariables(safeItems), [safeItems]);
  const parsedDraft = React.useMemo(() => parsePromptListFromText(pasteDraft), [pasteDraft]);
  const canAdd = safeItems.length < PROMPT_LIST_MAX_ITEMS;
  const canRemove = safeItems.length > 1;
  const countLabel = safeItems.length === 1 ? "1 prompt" : `${safeItems.length} prompts`;

  const applyPaste = (mode: "replace" | "append") => {
    const next = applyBulkPromptList(safeItems, pasteDraft, mode);
    if (!next) return;
    onChange(next, false);
    setPasteDraft("");
    setPasteOpen(false);
  };

  return (
    <div className="image-node-body flex flex-col gap-2">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-1.5">
        <Badge color="gray">{countLabel}</Badge>
        {variables.length > 0 ? (
          <Badge
            color="blue"
            title={`Variables: ${variables.map((name) => `\${${name}}`).join(", ")}`}
          >
            {variables.length === 1 ? `\${${variables[0]}}` : `\${var} · ${variables.length}`}
          </Badge>
        ) : null}
      </div>

      <div className="image-prompt-list-scroll nodrag nowheel flex max-h-64 flex-col gap-1.5 overflow-y-auto" role="list" aria-label="Prompt list items">
        {safeItems.map((item, index) => (
          <div key={index} role="listitem" className="flex items-center gap-1">
            <Input
              aria-label={`Prompt ${index + 1}`}
              placeholder={`Prompt variation ${index + 1}`}
              className="nodrag nowheel h-7 min-w-0 flex-1 px-2 text-small"
              value={item}
              onChange={(event) => {
                const next = [...safeItems];
                next[index] = event.target.value;
                onChange(next, true);
              }}
              onPaste={(event) => {
                const pasted = event.clipboardData?.getData("text/plain") ?? "";
                const replaceTarget =
                  item.trim().length === 0 ||
                  (event.currentTarget.selectionStart === 0 && event.currentTarget.selectionEnd === item.length);
                const merged = mergePastedPromptList(safeItems, index, pasted, { replaceTarget });
                if (!merged) return;
                event.preventDefault();
                onChange(merged, false);
              }}
            />
            {canRemove ? (
              <Button
                size="small"
                variant="transparent"
                iconOnly
                className="nodrag shrink-0"
                aria-label={`Remove prompt ${index + 1}`}
                title="Remove prompt"
                onClick={() => {
                  const next = safeItems.filter((_, candidate) => candidate !== index);
                  onChange(next.length > 0 ? next : [""], false);
                }}
              >
                <X aria-hidden="true" className="size-3.5" />
              </Button>
            ) : null}
          </div>
        ))}
      </div>

      {pasteOpen ? (
        <div
          id={pastePanelId}
          className="nodrag nowheel flex flex-col gap-1.5 rounded-control bg-well p-2"
        >
          <Textarea
            ref={pasteAreaRef}
            aria-label="Paste prompt list"
            placeholder="Paste one prompt per line…"
            className="nodrag nowheel px-2 py-1.5 text-small"
            density="compact"
            rows={4}
            value={pasteDraft}
            onChange={(event) => setPasteDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setPasteOpen(false);
              } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                event.preventDefault();
                event.stopPropagation();
                applyPaste(nonEmptyCount > 0 ? "append" : "replace");
              }
            }}
          />
          <div className="flex flex-wrap items-center justify-between gap-1.5">
            <Text variant="small" color="secondary" className="text-mini tabular-nums">
              {parsedDraft.length > 0
                ? `${parsedDraft.length} ${parsedDraft.length === 1 ? "prompt" : "prompts"} ready`
                : `Up to ${PROMPT_LIST_MAX_ITEMS} lines`}
            </Text>
            <div className="flex items-center gap-1">
              {nonEmptyCount > 0 && nonEmptyCount < PROMPT_LIST_MAX_ITEMS ? (
                <Button
                  size="small"
                  variant="muted"
                  className="nodrag"
                  disabled={parsedDraft.length === 0}
                  onClick={() => applyPaste("append")}
                >
                  Append
                </Button>
              ) : null}
              <Button
                size="small"
                variant="muted"
                className="nodrag"
                disabled={parsedDraft.length === 0}
                onClick={() => applyPaste("replace")}
              >
                {nonEmptyCount > 0 ? "Replace" : "Apply"}
              </Button>
              <Button
                size="small"
                variant="transparent"
                className="nodrag"
                onClick={() => setPasteOpen(false)}
              >
                Cancel
              </Button>
            </div>
          </div>
        </div>
      ) : null}

      <div className="flex shrink-0 items-center justify-between gap-1.5">
        <Button
          size="small"
          variant="muted"
          className="nodrag flex-1"
          disabled={!canAdd}
          onClick={() => onChange([...safeItems, ""], false)}
        >
          <Plus aria-hidden="true" className="size-3.5" />
          Add prompt
        </Button>
        <Button
          size="small"
          variant={pasteOpen ? "muted" : "transparent"}
          className="nodrag shrink-0"
          aria-expanded={pasteOpen}
          aria-controls={pastePanelId}
          onClick={() => setPasteOpen((open) => !open)}
        >
          <ClipboardList aria-hidden="true" className="size-3.5" />
          Paste list
        </Button>
        {!canAdd ? (
          <Text variant="small" color="secondary" className="text-mini">Max {PROMPT_LIST_MAX_ITEMS}</Text>
        ) : null}
      </div>
    </div>
  );
}

function PromptListNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  if (node.type !== "prompt-list") return null;
  const title = node.title ?? node.data.label ?? "Prompt List";

  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      defaultWidth={300}
      nodeType="prompt-list"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle={node.data.label ?? "Prompt List"}
            editing={ui.renamingNodeId === id}
            onEditingChange={(editing) => actions.requestRenameNode(editing ? id : null)}
            onCommit={(nextTitle) => actions.apply({ type: "rename-node", nodeId: id, title: nextTitle })}
          />
        }
        selected={selected}
        toolbar={
          selected ? (
            <NodeDeleteButton
              title={title}
              onDelete={() => actions.apply({ type: "remove", nodeIds: [id], edgeIds: [] })}
            />
          ) : undefined
        }
      >
        <PromptListNodeBody
          items={node.data.items}
          onChange={(items, coalesce) => actions.apply({ type: "set-prompt-list", nodeId: id, items, coalesce })}
        />
      </CanvasNodeChrome>
      <NodePorts type="prompt-list" />
    </ImageNodeFrame>
  );
}

export const PromptListNode = React.memo(PromptListNodeComponent, areFlowNodePropsEqual);
