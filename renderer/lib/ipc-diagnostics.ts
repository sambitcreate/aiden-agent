import { invoke } from "./ipc-bridge";
import type {
  DiagnosticSupportStatusView,
  RendererDiagnosticPolicy,
  RendererDiagnosticReport,
} from "../shared/diagnostics";

// ── Local diagnostics (main-owned policy and support actions) ─────────
export const diagnosticsApi = {
  policy: () => invoke<RendererDiagnosticPolicy>("diagnostics:policy"),
  reportRendererEvent: (report: RendererDiagnosticReport) =>
    invoke<{ accepted: boolean; referenceId: string }>("diagnostics:renderer-event", report),
  status: () => invoke<DiagnosticSupportStatusView>("diagnostics:status"),
  reveal: () => invoke<boolean>("diagnostics:reveal"),
  export: (includeCrashDumps: boolean) =>
    invoke<{ exported: boolean; manifest?: unknown }>("diagnostics:export", includeCrashDumps),
  delete: () => invoke<boolean>("diagnostics:delete"),
  enableMode: () =>
    invoke<{ enabled: boolean; expiresAt: null; disablesOnRestart: true }>(
      "diagnostics:mode-enable",
    ),
};
