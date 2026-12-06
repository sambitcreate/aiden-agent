import {
  CircleGauge,
  Files,
  GitCompareArrows,
  Globe,
  LayoutDashboard,
  Smartphone,
  TerminalSquare,
  Users,
} from "lucide-react";
import type { EnvironmentPanelTab } from "./environment-panel-state";

export const WORKSPACE_TOOLS = [
  { id: "review", label: "Changes", icon: GitCompareArrows, folder: true },
  { id: "files", label: "Files", icon: Files, folder: true },
  { id: "terminal", label: "Terminal", icon: TerminalSquare, folder: true },
  { id: "context", label: "Context", icon: CircleGauge, folder: false },
  { id: "browser", label: "Browser", icon: Globe, folder: false },
  { id: "subagents", label: "Subagents", icon: Users, folder: false },
  { id: "devices", label: "Device", icon: Smartphone, folder: false },
  { id: "artifacts", label: "Artifacts", icon: LayoutDashboard, folder: false },
] as const;

export function workspaceToolLabel(tab: EnvironmentPanelTab): string {
  return WORKSPACE_TOOLS.find((tool) => tool.id === tab)?.label ?? "New tab";
}
