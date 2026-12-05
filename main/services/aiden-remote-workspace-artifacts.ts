// Workspace artifacts on phones (contract revision 71): the pages a workspace
// keeps, listed by name and opened as read-only snapshots in the same
// sandboxed viewer document as chat visuals. Nothing here runs a source, an
// action or a refresh, and nothing names a path.

import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX,
  AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS,
  isAidenRemoteWorkspaceArtifactId,
  type AidenRemoteWorkspaceArtifactList,
  type AidenRemoteWorkspaceArtifactSummary,
} from "./aiden-remote-protocol.js";
import {
  workspaceArtifactDataJson,
  type WorkspaceArtifactView,
} from "../../renderer/shared/workspace-artifacts.js";
import type { VisualViewerAppearance, VisualViewerSource } from "./visual-viewer-document.js";

export interface AidenRemoteWorkspaceArtifactServiceOptions {
  /** The workspace's saved artifacts with their last good data (the desktop's artifact store). */
  list(workspaceId: string): Promise<readonly WorkspaceArtifactView[]>;
  /** Builds the self-contained viewer document; absent where this build ships no viewer. */
  render?(source: VisualViewerSource, appearance: VisualViewerAppearance): Promise<string>;
}

function summaryOf(view: WorkspaceArtifactView): AidenRemoteWorkspaceArtifactSummary | null {
  const { artifact } = view;
  const title = artifact.visual.title;
  if (
    !isAidenRemoteWorkspaceArtifactId(artifact.id) ||
    typeof title !== "string" ||
    title.length === 0
  )
    return null;
  if (
    [...title].length > AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS ||
    !Number.isFinite(artifact.updatedAt)
  )
    return null;
  const updatedAt = new Date(artifact.updatedAt);
  if (Number.isNaN(updatedAt.getTime())) return null;
  return { id: artifact.id, title, kind: "page", updatedAt: updatedAt.toISOString() };
}

export class AidenRemoteWorkspaceArtifactService {
  constructor(private readonly options: AidenRemoteWorkspaceArtifactServiceOptions) {}

  /** Whether `GET .../artifacts/{artifactId}/document` can render on this host. */
  get supportsDocuments(): boolean {
    return typeof this.options.render === "function";
  }

  /** Newest first, capped; a page the contract can't carry is left out. */
  async list(workspaceId: string): Promise<AidenRemoteWorkspaceArtifactList> {
    const summaries = (await this.options.list(workspaceId))
      .map(summaryOf)
      .filter((summary): summary is AidenRemoteWorkspaceArtifactSummary => summary !== null)
      .sort((a, b) =>
        a.updatedAt < b.updatedAt ? 1 : a.updatedAt > b.updatedAt ? -1 : a.id < b.id ? -1 : 1,
      );
    const artifacts = summaries.slice(0, AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX);
    return {
      artifacts,
      ...(summaries.length > artifacts.length ? { truncated: true as const } : {}),
    };
  }

  /**
   * One page as a read-only snapshot: the saved visual with each source's last
   * good data bound in, exactly as the Artifacts tab draws it before a refresh.
   */
  async document(
    workspaceId: string,
    artifactId: string,
    appearance: VisualViewerAppearance,
  ): Promise<string> {
    const render = this.options.render;
    if (!render)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    if (!isAidenRemoteWorkspaceArtifactId(artifactId)) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The artifact identifier is invalid.",
        400,
      );
    }
    const unavailable = () =>
      new AidenRemoteServiceError("not_found", "This artifact is unavailable.", 404);
    const view = (await this.options.list(workspaceId)).find(
      (candidate) => candidate.artifact.id === artifactId,
    );
    if (!view || !summaryOf(view)) throw unavailable();
    const dataJson = workspaceArtifactDataJson(view.artifact, view.snapshot);
    const { dataJson: _static, ...visual } = view.artifact.visual;
    const page = dataJson ? { ...visual, dataJson } : visual;
    const source: VisualViewerSource = {
      kind: "ui",
      title: page.title,
      visual: page,
      attachments: [],
      ...(page.layout === "wide" ? { layout: "wide" as const } : {}),
    };
    try {
      return await render(source, appearance);
    } catch (error) {
      if (error instanceof AidenRemoteServiceError) throw error;
      throw unavailable();
    }
  }
}
