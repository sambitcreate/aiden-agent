import type { NodeTypes } from "@xyflow/react";
import { AppNode } from "./app-node";
import { ArtboardNode } from "./artboard-node";
import { ArtifactNode } from "./artifact-node";
import { ComponentNode } from "./component-node";
import { ConnectorNode } from "./connector-node";
import { FileNode } from "./file-node";
import { GroupNode } from "./group-node";
import { ImageNode } from "./image-node";
import { NoteNode } from "./note-node";
import { ShapeNode } from "./shape-node";
import { StrokeNode } from "./stroke-node";
import { StylesNode } from "./styles-node";
import { TextNode } from "./text-node";

/** One React Flow node type per design frame kind. Defined once, so React Flow never remounts nodes. */
export const designNodeTypes: NodeTypes = {
  file: FileNode,
  artifact: ArtifactNode,
  image: ImageNode,
  note: NoteNode,
  group: GroupNode,
  text: TextNode,
  shape: ShapeNode,
  connector: ConnectorNode,
  stroke: StrokeNode,
  frame: ArtboardNode,
  app: AppNode,
  // 5b (S235): drawn only with live design on; the canvas leaves styles frames out otherwise.
  styles: StylesNode,
  // 6a (S396): isolated React component cards from *.canvas.{tsx,jsx}.
  component: ComponentNode,
};
