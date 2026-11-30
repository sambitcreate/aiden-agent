import { Badge, Dialog, Text } from "../components/ui";
import {
  WORKFLOW_TEMPLATES,
  type ImageWorkflowTemplate,
  type WorkflowTemplateCatalogEntry,
  type WorkflowTemplateCategory,
} from "../shared/images/templates";

const CATEGORY_LABELS: Readonly<Record<WorkflowTemplateCategory, string>> = Object.freeze({
  starter: "Starter",
  editing: "Editing",
  prompting: "Prompting",
  compare: "Compare",
  batch: "Batch",
});

const CATEGORY_BADGE_COLORS: Readonly<Record<WorkflowTemplateCategory, "gray" | "blue" | "green" | "warning">> = Object.freeze({
  starter: "gray",
  editing: "green",
  prompting: "blue",
  compare: "warning",
  batch: "blue",
});

export function templateNodeCountLabel(count: number): string {
  if (count === 0) return "Empty canvas";
  return count === 1 ? "1 node" : `${count} nodes`;
}

export function TemplatesExplorerGrid({
  templates = WORKFLOW_TEMPLATES,
  disabled = false,
  onSelect,
}: {
  templates?: readonly WorkflowTemplateCatalogEntry[];
  disabled?: boolean;
  onSelect(template: ImageWorkflowTemplate): void;
}) {
  return (
    <div className="image-templates-grid" role="list" aria-label="Workflow templates">
      {templates.map((entry) => (
        <div key={entry.id} role="listitem" className="contents">
          <button
            type="button"
            className="image-template-card"
            disabled={disabled}
            onClick={() => onSelect(entry.id)}
          >
            <div className="flex w-full items-center justify-between gap-2">
              <Badge color={CATEGORY_BADGE_COLORS[entry.category]}>{CATEGORY_LABELS[entry.category]}</Badge>
              <Text variant="small" color="secondary" className="text-mini tabular-nums">
                {templateNodeCountLabel(entry.nodeCount)}
              </Text>
            </div>
            <div className="flex flex-col gap-1">
              <Text variant="strong">{entry.name}</Text>
              <Text variant="small" color="secondary">{entry.description}</Text>
            </div>
            {entry.previewNodes.length > 0 ? (
              <div className="mt-auto flex flex-wrap gap-1 pt-1">
                {entry.previewNodes.map((preview, index) => (
                  <span
                    key={`${entry.id}:${preview.type}:${index}`}
                    className="rounded-pill bg-control px-2 py-0.5 text-mini text-secondary"
                  >
                    {preview.label}
                  </span>
                ))}
              </div>
            ) : null}
          </button>
        </div>
      ))}
    </div>
  );
}

export function TemplatesDialog({
  open,
  onOpenChange,
  busy = false,
  returnFocus,
  onSelect,
}: {
  open: boolean;
  onOpenChange(open: boolean): void;
  busy?: boolean;
  returnFocus?: () => HTMLElement | null;
  onSelect(template: ImageWorkflowTemplate): void;
}) {
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!busy) onOpenChange(next);
      }}
      title="Workflow templates"
      description="Pick a ready-made workflow to open in the editor."
      confirmHidden
      cancelLabel="Close"
      size="large"
      returnFocus={returnFocus}
    >
      <div className="max-h-[65vh] overflow-y-auto pr-2.5">
        <TemplatesExplorerGrid disabled={busy} onSelect={onSelect} />
      </div>
    </Dialog>
  );
}
