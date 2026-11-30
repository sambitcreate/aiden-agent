import { useNavigate } from "@tanstack/react-router";
import { LayoutTemplate, Upload } from "lucide-react";
import * as React from "react";
import { AlertDialog, Button, Callout, Dialog, EmptyState, Input, Text, toast } from "../components/ui";
import { Tabs, tabIds } from "../components/ui-primitives";
import { StudioSurface } from "../canvas";
import { createImagesIpc } from "../lib/create-images-ipc";
import type { ImagesHomeView } from "../main/images-home-search";
import type { ImportWorkflowResponse, MutateWorkflowRequest, MutateWorkflowResponse } from "../shared/images/ipc-types";
import type { ImageModelOption } from "../shared/images/port";
import type { WorkflowSummary } from "../shared/images/schema";
import type { ImageWorkflowTemplate } from "../shared/images/templates";
import { ImageLibrary } from "./image-library";
import { summarizeWorkflowImages } from "./library-core";
import { deleteWorkflowDescription, ownValue } from "./run-view-core";
import { TemplatesDialog } from "./templates-dialog";
import { useGallery } from "./use-gallery";
import { useImageActions } from "./viewer/use-image-actions";
import { WorkflowGrid, type WorkflowCardActions } from "./workflow-grid";

const message = (error: unknown) => (error instanceof Error ? error.message : "Something went wrong.");

const REFUSED: Record<NonNullable<MutateWorkflowResponse["reason"]>, string> = {
  busy: "Stop the run first, then delete this workflow.",
  "not-found": "This workflow no longer exists.",
};

const VIEWS = [
  { value: "workflows", label: "Workflows" },
  { value: "images", label: "All Images" },
] as const;

export function formatImportToast(response: Extract<ImportWorkflowResponse, { ok: true }>): {
  title: string;
  description?: string;
} {
  if (response.warnings.length === 0) {
    return { title: `Imported “${response.workflow.title}”` };
  }
  const count = response.warnings.length;
  const first = response.warnings[0]!;
  const extra = count > 1 ? ` (+${count - 1} more)` : "";
  return {
    title: `Imported “${response.workflow.title}” with ${count} warning${count === 1 ? "" : "s"}`,
    description: `${first}${extra}`,
  };
}

export function ImagesHome({ view = "workflows" }: { view?: ImagesHomeView }) {
  const navigate = useNavigate();
  const [workflows, setWorkflows] = React.useState<WorkflowSummary[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [creating, setCreating] = React.useState(false);
  const [importing, setImporting] = React.useState(false);
  const [templatesOpen, setTemplatesOpen] = React.useState(false);
  const [mutating, setMutating] = React.useState(false);
  const [renaming, setRenaming] = React.useState<{ workflow: WorkflowSummary; title: string } | null>(null);
  const [deleting, setDeleting] = React.useState<WorkflowSummary | null>(null);
  const [imageCounts, setImageCounts] = React.useState<Record<string, number>>({});
  const [models, setModels] = React.useState<readonly ImageModelOption[]>([]);
  const [modelsLoaded, setModelsLoaded] = React.useState(false);
  const gallery = useGallery();
  const tabsId = React.useId();
  const viewIds = tabIds(tabsId, view);
  const mounted = React.useRef(true);
  const creatingRef = React.useRef(false);
  const importingRef = React.useRef(false);
  const mutatingRef = React.useRef(false);
  const dialogOpener = React.useRef<HTMLElement | null>(null);

  React.useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const refresh = React.useCallback(async () => {
    try {
      const listed = await createImagesIpc.list();
      if (!mounted.current) return;
      setWorkflows(listed.workflows);
      setImageCounts(listed.imageCounts);
      setError(null);
    } catch (failure) {
      if (mounted.current) setError(message(failure));
    }
  }, []);
  const { refresh: refreshGallery } = gallery;
  const handleImageDeleted = React.useCallback(() => {
    refreshGallery();
    void refresh();
  }, [refreshGallery, refresh]);
  const imageActions = useImageActions({ onSaved: refreshGallery, onDeleted: handleImageDeleted });
  React.useEffect(() => {
    void refresh();
    let cancelled = false;
    // Display names only: without them, models show by id.
    createImagesIpc.listModels().then(
      (listed) => {
        if (!cancelled) {
          setModels(listed.models);
          setModelsLoaded(true);
        }
      },
      () => {
        if (!cancelled) setModelsLoaded(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [refresh]);

  const summaries = React.useMemo(() => summarizeWorkflowImages(gallery.items), [gallery.items]);
  const liveWorkflowIds = React.useMemo(() => (workflows ? new Set(workflows.map((workflow) => workflow.id)) : null), [workflows]);

  const open = React.useCallback(
    (workflowId: string) => void navigate({ to: "/images/$workflowId", params: { workflowId } }),
    [navigate],
  );
  // Replace, so Back leaves Images instead of stepping through views; Back from a workflow returns to this view.
  const changeView = (next: ImagesHomeView) =>
    void navigate({ to: "/images", search: next === "images" ? { view: "images" } : {}, replace: true });
  const create = async (template: ImageWorkflowTemplate) => {
    if (creatingRef.current) return;
    creatingRef.current = true;
    setCreating(true);
    try {
      const created = await createImagesIpc.create({ template });
      if (mounted.current) {
        setTemplatesOpen(false);
        open(created.workflow.id);
      }
    } catch (failure) {
      if (mounted.current) setError(message(failure));
    } finally {
      creatingRef.current = false;
      if (mounted.current) setCreating(false);
    }
  };
  const importWorkflow = async () => {
    if (importingRef.current) return;
    importingRef.current = true;
    setImporting(true);
    try {
      const result = await createImagesIpc.importWorkflow();
      if (!mounted.current) return;
      if (!result.ok) {
        if (result.reason !== "cancelled") {
          const text = result.message ?? "Aiden couldn't import that workflow.";
          setError(text);
          toast.error(text);
        }
        return;
      }
      setError(null);
      const notice = formatImportToast(result);
      toast(notice.title, notice.description ? { description: notice.description } : undefined);
      open(result.workflow.id);
    } catch (failure) {
      if (mounted.current) {
        const text = message(failure);
        setError(text);
        toast.error(text);
      }
    } finally {
      importingRef.current = false;
      if (mounted.current) setImporting(false);
    }
  };
  const mutate = async (request: MutateWorkflowRequest, failure: string): Promise<MutateWorkflowResponse> => {
    if (mutatingRef.current) return { ok: false };
    mutatingRef.current = true;
    setMutating(true);
    try {
      const result = await createImagesIpc.mutate(request).catch((): MutateWorkflowResponse => ({ ok: false }));
      // Refresh first: a successful reload clears the error, so the refusal must land after it.
      await refresh();
      if (mounted.current && !result.ok) setError(result.reason ? REFUSED[result.reason] : failure);
      return result;
    } finally {
      mutatingRef.current = false;
      if (mounted.current) setMutating(false);
    }
  };
  const captureOpener = () => {
    const active = document.activeElement;
    dialogOpener.current = active instanceof HTMLElement ? active : null;
  };
  const cardActions: WorkflowCardActions = {
    open: (workflow) => open(workflow.id),
    rename: (workflow) => {
      captureOpener();
      setRenaming({ workflow, title: workflow.title });
    },
    duplicate: (workflow) => void mutate({ op: "duplicate", workflowId: workflow.id }, "That workflow could not be duplicated."),
    remove: (workflow) => {
      captureOpener();
      setDeleting(workflow);
    },
  };

  return (
    <StudioSurface
      title="Images"
      actions={
        <>
          <Button
            variant="muted"
            disabled={creating || importing}
            onClick={() => void importWorkflow()}
          >
            <Upload aria-hidden="true" className="size-3.5" />
            Import…
          </Button>
          <Button
            variant="muted"
            disabled={creating || importing}
            onClick={() => {
              captureOpener();
              setTemplatesOpen(true);
            }}
          >
            <LayoutTemplate aria-hidden="true" className="size-3.5" />
            Templates…
          </Button>
          <Button variant="muted" disabled={creating || importing} onClick={() => void create("blank")}>New Blank Workflow</Button>
          <Button variant="accent" disabled={creating || importing} onClick={() => void create("starter")}>New from Starter</Button>
        </>
      }
    >
      <div className="flex h-full min-h-0 flex-col">
        <Tabs<ImagesHomeView> value={view} onValueChange={changeView} items={VIEWS} idBase={tabsId} aria-label="Images views" className="shrink-0 px-6 pb-3 pt-1" />
        {error && workflows !== null ? (
          <Text as="p" role="alert" color="status-red" className="shrink-0 px-6 pb-3">{error}</Text>
        ) : null}
        {modelsLoaded && models.length === 0 && view === "workflows" ? (
          <div className="shrink-0 px-6 pb-3">
            <Callout>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <Text variant="small" color="secondary">
                  Add an image generation API key in Settings → Image Generation to generate images.
                </Text>
                <Button
                  size="small"
                  variant="muted"
                  onClick={() => void navigate({ to: "/settings", search: { section: "imageGeneration" } })}
                >
                  Open Image Generation
                </Button>
              </div>
            </Callout>
          </div>
        ) : null}
        <div role="tabpanel" id={viewIds.panel} aria-labelledby={viewIds.tab} className="flex min-h-0 flex-1 flex-col">
          {view === "images" ? (
            <ImageLibrary gallery={gallery} models={models} actions={imageActions} liveWorkflowIds={liveWorkflowIds} onOpenWorkflow={open} />
          ) : workflows === null ? (
            error ? (
              <EmptyState
                role="alert"
                title="Workflows couldn't be loaded"
                description={error}
                action={<Button size="small" variant="muted" onClick={() => void refresh()}>Try Again</Button>}
              />
            ) : (
              <Text variant="small" color="secondary" className="px-6 py-4">Loading workflows…</Text>
            )
          ) : workflows.length === 0 ? (
            <EmptyState
              title="No image workflows yet"
              description="Start from the Starter template to turn a prompt into an image."
              action={<Button variant="accent" disabled={creating} onClick={() => void create("starter")}>New from Starter</Button>}
            />
          ) : (
            <div className="min-h-0 flex-1 overflow-y-auto px-6 pb-4">
              <WorkflowGrid workflows={workflows} summaries={summaries} galleryReady={gallery.status === "ready"} actions={cardActions} />
            </div>
          )}
        </div>
      </div>
      <TemplatesDialog
        open={templatesOpen}
        onOpenChange={setTemplatesOpen}
        busy={creating}
        returnFocus={() => dialogOpener.current}
        onSelect={(template) => void create(template)}
      />
      <Dialog
        open={renaming !== null}
        onOpenChange={(next) => {
          if (!next && !mutating) setRenaming(null);
        }}
        title="Rename workflow"
        confirmLabel="Rename"
        confirmDisabled={!renaming?.title.trim()}
        busy={mutating}
        submitOnEnter
        returnFocus={() => dialogOpener.current}
        onConfirm={async () => {
          if (!renaming || mutatingRef.current) return;
          const result = await mutate({ op: "rename", workflowId: renaming.workflow.id, title: renaming.title.trim() }, "That workflow could not be renamed.");
          // Library items carry workflow titles.
          if (result.ok) gallery.refresh();
          if (mounted.current) setRenaming(null);
        }}
      >
        <Input
          aria-label="Workflow name"
          maxLength={120}
          value={renaming?.title ?? ""}
          onChange={(event) => setRenaming((current) => (current ? { ...current, title: event.target.value } : current))}
        />
      </Dialog>
      <AlertDialog
        open={deleting !== null}
        onOpenChange={(next) => {
          if (!next && !mutating) setDeleting(null);
        }}
        title={`Delete “${deleting?.title ?? ""}”?`}
        description={deleteWorkflowDescription(deleting ? (ownValue(imageCounts, deleting.id) ?? 0) : 0)}
        confirmLabel="Delete"
        confirmVariant="destructive"
        busy={mutating}
        returnFocus={() => dialogOpener.current}
        onConfirm={async () => {
          if (!deleting || mutatingRef.current) return;
          const result = await mutate({ op: "delete", workflowId: deleting.id }, "That workflow could not be deleted.");
          if (result.ok) gallery.refresh();
          if (mounted.current) setDeleting(null);
        }}
      />
    </StudioSurface>
  );
}
