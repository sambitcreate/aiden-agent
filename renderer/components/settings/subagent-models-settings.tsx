// Settings → Subagents → Models & Scope (Slice C3).
//
// Lets the user configure default/role/custom-agent subagent models & efforts,
// constrain allowed models (`modelScope` with `*` globs, `"inherit"`, `"slider"`,
// and `strict` mode), and manage strict response-model ID verification & exact
// aliases. Wrapped in <LiveGuard guard="you"> by SettingsView.
// Zero models.dev calls, zero brain icons, borderless radio cards, resting
// border unchanged on text-input focus.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Callout,
  Field,
  FieldSet,
  Input,
  RadioChoiceCard,
  RadioGroup,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { SettingsSaveBanner } from "./settings-save-banner";
import { settingsApi } from "../../lib/ipc";
import { subagentAgentsApi } from "../../lib/ipc-subagents";
import { isUsable } from "../../lib/model-picker-data";
import { queryKeys, useProviders, useSettings } from "../../lib/queries";
import { useSettingsSaveQueue } from "../../lib/use-settings-save";
import type { AppSettings } from "../../lib/types";
import type {
  SubagentModelRoleSetting,
  SubagentModelScopeSetting,
  SubagentModelSettings,
} from "../../shared/ipc-settings-usage-contracts";
import type { GenerationThinkingLevel } from "../../shared/generation-thinking";
import type { SubagentAgentsListResponse } from "../../shared/subagent-agents";
import { SUBAGENT_AGENTS_QUERY_KEY } from "./subagent-agents-settings";

const BUILTIN_ROLES = [
  {
    id: "scout",
    label: "Scout",
    description: "Fast read-only exploration and search.",
  },
  {
    id: "planner",
    label: "Planner",
    description: "Architecture analysis and step-by-step plans.",
  },
  {
    id: "reviewer",
    label: "Reviewer",
    description: "Code review and independent verification.",
  },
  {
    id: "implementer",
    label: "Implementer",
    description: "Scoped code edits and shell verification.",
  },
] as const;

type BuiltinRoleKey = (typeof BUILTIN_ROLES)[number]["id"];

const EFFORT_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "__inherit__", label: "Inherit" },
  { value: "off", label: "Off" },
  { value: "low", label: "Low" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "xhigh", label: "Extra high" },
  { value: "max", label: "Max" },
];

const MODEL_USE_DEFAULT = "__default__";
const MODEL_INHERIT = "__inherit__";

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function cleanOverride(
  override: SubagentModelRoleSetting | undefined,
): SubagentModelRoleSetting | undefined {
  if (!override) return undefined;
  const next: SubagentModelRoleSetting = {
    ...(override.model ? { model: override.model } : {}),
    ...(override.effort ? { effort: override.effort } : {}),
    ...(override.locked ? { locked: true } : {}),
  };
  return Object.keys(next).length > 0 ? next : undefined;
}

function normalizeForSave(draft: SubagentModelSettings | undefined): SubagentModelSettings | null {
  if (!draft) return null;
  const next: SubagentModelSettings = {};
  if (draft.defaultModel) next.defaultModel = draft.defaultModel;
  if (draft.defaultEffort) next.defaultEffort = draft.defaultEffort;
  if (draft.maxEffort) next.maxEffort = draft.maxEffort;
  if (draft.allowCostlierModels === true) next.allowCostlierModels = true;
  if (draft.allowedModels && draft.allowedModels.length > 0) {
    next.allowedModels = draft.allowedModels;
  }
  if (draft.roles) {
    const roles: NonNullable<SubagentModelSettings["roles"]> = {};
    for (const role of BUILTIN_ROLES) {
      const cleaned = cleanOverride(draft.roles[role.id]);
      if (cleaned) roles[role.id] = cleaned;
    }
    if (Object.keys(roles).length > 0) next.roles = roles;
  }
  if (draft.customAgents) {
    const customAgents: Record<string, SubagentModelRoleSetting> = {};
    for (const [name, entry] of Object.entries(draft.customAgents)) {
      const cleaned = cleanOverride(entry);
      if (cleaned) customAgents[name] = cleaned;
    }
    if (Object.keys(customAgents).length > 0) next.customAgents = customAgents;
  }
  if (draft.modelScope) {
    const patterns = (draft.modelScope.patterns ?? []).map((item) => item.trim()).filter(Boolean);
    const scope: SubagentModelScopeSetting = {
      mode: draft.modelScope.mode,
      ...(patterns.length > 0 ? { patterns } : {}),
      ...(draft.modelScope.strict === true ? { strict: true } : {}),
    };
    if (scope.mode === "selected" || scope.strict === true) {
      next.modelScope = scope;
    }
  }
  if (draft.verifyResponseModel === false) {
    next.verifyResponseModel = false;
  }
  if (draft.autoResumeOnReopen === false) {
    next.autoResumeOnReopen = false;
  }
  if (draft.modelResponseAliases && Object.keys(draft.modelResponseAliases).length > 0) {
    next.modelResponseAliases = draft.modelResponseAliases;
  }
  return Object.keys(next).length > 0 ? next : null;
}

function effectiveScope(settings: SubagentModelSettings | undefined): SubagentModelScopeSetting {
  if (settings?.modelScope) return settings.modelScope;
  if (settings?.allowedModels && settings.allowedModels.length > 0) {
    return { mode: "selected", patterns: settings.allowedModels };
  }
  return { mode: "all" };
}

export function SubagentModelsSettings(): React.ReactElement {
  const queryClient = useQueryClient();
  const settings = useSettings();
  const providers = useProviders();
  const agentsQuery = useQuery<SubagentAgentsListResponse>({
    queryKey: SUBAGENT_AGENTS_QUERY_KEY,
    queryFn: () => subagentAgentsApi.list(),
  });

  const saveQueue = useSettingsSaveQueue();
  const [patternInput, setPatternInput] = React.useState("");
  const [patternError, setPatternError] = React.useState<string | null>(null);
  const [aliasKeyInput, setAliasKeyInput] = React.useState("");
  const [aliasValueInput, setAliasValueInput] = React.useState("");
  const [aliasError, setAliasError] = React.useState<string | null>(null);

  const current: SubagentModelSettings = React.useMemo(
    () => settings.data?.subagentModels ?? {},
    [settings.data?.subagentModels],
  );
  const confirmedRef = React.useRef<SubagentModelSettings>(current);
  React.useEffect(() => {
    if (!saveQueue.saving) {
      confirmedRef.current = current;
    }
  }, [current, saveQueue.saving]);
  const scope = React.useMemo(() => effectiveScope(current), [current]);
  const scopePatterns = scope.patterns ?? [];
  const verifyEnabled = current.verifyResponseModel !== false;
  const autoResumeEnabled = current.autoResumeOnReopen !== false;
  const aliases = React.useMemo(
    () => Object.entries(current.modelResponseAliases ?? {}),
    [current.modelResponseAliases],
  );

  const modelChoices = React.useMemo(() => {
    const seen = new Set<string>();
    const items: Array<{ ref: string; label: string }> = [];
    for (const provider of (providers.data ?? []).filter(isUsable)) {
      const models = provider.models ?? [];
      for (const modelId of models) {
        if (!modelId) continue;
        const ref = `${provider.id}/${modelId}`;
        if (seen.has(ref)) continue;
        seen.add(ref);
        items.push({ ref, label: `${provider.label} · ${modelId}` });
      }
    }
    return items;
  }, [providers.data]);

  const approvedCustomAgents = React.useMemo(
    () =>
      (agentsQuery.data?.agents ?? []).filter(
        (agent) => agent.source !== "builtin" && agent.status === "approved",
      ),
    [agentsQuery.data],
  );

  const commit = React.useCallback(
    (
      field: keyof SubagentModelSettings,
      updater: (latest: SubagentModelSettings) => SubagentModelSettings,
      description: string,
      failure = "Could not save subagent model settings.",
      allowUndo = true,
    ) => {
      const beforeValue = (queryClient.getQueryData<AppSettings>(queryKeys.settings)
        ?.subagentModels ?? confirmedRef.current)[field];
      const applyToCache = (fn: (latest: SubagentModelSettings) => SubagentModelSettings) => {
        queryClient.setQueryData<AppSettings>(queryKeys.settings, (existing) => {
          const base = existing?.subagentModels ?? {};
          const payload = normalizeForSave(fn(base));
          const copy = { ...(existing ?? {}) } as AppSettings;
          if (payload === null) delete copy.subagentModels;
          else copy.subagentModels = payload;
          return copy;
        });
      };

      void saveQueue.enqueue({
        key: field,
        failure,
        optimistic: () => {
          applyToCache(updater);
        },
        write: async () => {
          const next = updater(confirmedRef.current);
          const payload = normalizeForSave(next);
          return settingsApi.setSubagentModels(payload);
        },
        onSuccess: (saved) => {
          confirmedRef.current = saved.subagentModels ?? {};
          applyToCache((latest) => {
            const next = { ...latest };
            const savedVal = saved.subagentModels?.[field];
            if (savedVal === undefined) delete next[field];
            else (next as Record<string, unknown>)[field] = savedVal;
            return next;
          });
          if (allowUndo) {
            toast.success(description, {
              action: {
                label: "Undo",
                onClick: () => {
                  commit(
                    field,
                    (latest) => {
                      const reverted = { ...latest };
                      if (beforeValue === undefined) delete reverted[field];
                      else (reverted as Record<string, unknown>)[field] = beforeValue;
                      return reverted;
                    },
                    "Reverted subagent model settings.",
                    "Could not undo subagent model settings.",
                    false,
                  );
                },
              },
            });
          } else {
            toast.success(description);
          }
        },
        onRollback: () => {
          applyToCache((latest) => {
            const restored = { ...latest };
            const confirmedVal = confirmedRef.current[field];
            if (confirmedVal === undefined) delete restored[field];
            else (restored as Record<string, unknown>)[field] = confirmedVal;
            return restored;
          });
        },
      });
    },
    [queryClient, saveQueue],
  );

  const updateDefaultModel = (value: string) => {
    commit(
      "defaultModel",
      (latest) => {
        const next: SubagentModelSettings = { ...latest };
        if (value === MODEL_INHERIT) delete next.defaultModel;
        else next.defaultModel = value;
        return next;
      },
      "Updated default subagent model.",
      "Could not save default subagent model.",
    );
  };

  const updateDefaultEffort = (value: string) => {
    commit(
      "defaultEffort",
      (latest) => {
        const next: SubagentModelSettings = { ...latest };
        if (value === "__inherit__") delete next.defaultEffort;
        else next.defaultEffort = value as GenerationThinkingLevel;
        return next;
      },
      "Updated default subagent effort.",
      "Could not save default subagent effort.",
    );
  };

  const updateAllowCostlier = (checked: boolean) => {
    commit(
      "allowCostlierModels",
      (latest) => {
        const next: SubagentModelSettings = { ...latest };
        if (checked) next.allowCostlierModels = true;
        else delete next.allowCostlierModels;
        return next;
      },
      checked
        ? "Allowed costlier models for subagents."
        : "Restricted subagents from costlier models.",
      "Could not save costlier models setting.",
    );
  };

  const updateRoleOverride = (
    role: BuiltinRoleKey,
    patch: Omit<Partial<SubagentModelRoleSetting>, "model" | "effort"> & {
      model?: string | null;
      effort?: GenerationThinkingLevel | null;
    },
  ) => {
    commit(
      "roles",
      (latest) => {
        const existing = latest.roles?.[role] ?? {};
        const merged: SubagentModelRoleSetting = {
          ...existing,
          ...(patch.model === null
            ? { model: undefined }
            : patch.model !== undefined
              ? { model: patch.model }
              : {}),
          ...(patch.effort === null
            ? { effort: undefined }
            : patch.effort !== undefined
              ? { effort: patch.effort }
              : {}),
          ...(patch.locked !== undefined ? { locked: patch.locked || undefined } : {}),
        };
        return {
          ...latest,
          roles: {
            ...(latest.roles ?? {}),
            [role]: merged,
          },
        };
      },
      `Updated ${role} model settings.`,
      `Could not save ${role} model settings.`,
    );
  };

  const updateCustomAgentOverride = (
    agentName: string,
    patch: Omit<Partial<SubagentModelRoleSetting>, "model" | "effort"> & {
      model?: string | null;
      effort?: GenerationThinkingLevel | null;
    },
  ) => {
    commit(
      "customAgents",
      (latest) => {
        const existing = latest.customAgents?.[agentName] ?? {};
        const merged: SubagentModelRoleSetting = {
          ...existing,
          ...(patch.model === null
            ? { model: undefined }
            : patch.model !== undefined
              ? { model: patch.model }
              : {}),
          ...(patch.effort === null
            ? { effort: undefined }
            : patch.effort !== undefined
              ? { effort: patch.effort }
              : {}),
          ...(patch.locked !== undefined ? { locked: patch.locked || undefined } : {}),
        };
        return {
          ...latest,
          customAgents: {
            ...(latest.customAgents ?? {}),
            [agentName]: merged,
          },
        };
      },
      `Updated ${agentName} model settings.`,
      `Could not save ${agentName} model settings.`,
    );
  };

  const updateScopeMode = (mode: "all" | "selected") => {
    commit(
      "modelScope",
      (latest) => {
        const latestScope = effectiveScope(latest);
        const latestPatterns = latestScope.patterns ?? [];
        const next: SubagentModelSettings = {
          ...latest,
          modelScope: {
            mode,
            ...(mode === "selected" ? { patterns: latestPatterns } : {}),
            ...(latestScope.strict === true ? { strict: true } : {}),
          },
        };
        if (mode === "all") delete next.allowedModels;
        return next;
      },
      mode === "all"
        ? "Allowed all connected models for subagents."
        : "Limited subagents to matching model patterns.",
      "Could not save allowed subagent models.",
    );
  };

  const addScopePattern = (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed) {
      setPatternError("Enter a pattern such as anthropic/claude-*, inherit, or slider.");
      return;
    }
    if (trimmed.length > 160) {
      setPatternError("Patterns must be 160 characters or fewer.");
      return;
    }
    if (scopePatterns.includes(trimmed)) {
      setPatternError("That pattern is already in the list.");
      return;
    }
    setPatternError(null);
    setPatternInput("");
    commit(
      "modelScope",
      (latest) => {
        const latestScope = effectiveScope(latest);
        const latestPatterns = latestScope.patterns ?? [];
        const next: SubagentModelSettings = {
          ...latest,
          modelScope: {
            mode: "selected",
            patterns: latestPatterns.includes(trimmed)
              ? latestPatterns
              : [...latestPatterns, trimmed],
            ...(latestScope.strict === true ? { strict: true } : {}),
          },
        };
        delete next.allowedModels;
        return next;
      },
      `Added "${trimmed}" to allowed subagent models.`,
      "Could not save allowed subagent models.",
    );
  };

  const removeScopePattern = (pattern: string) => {
    commit(
      "modelScope",
      (latest) => {
        const latestScope = effectiveScope(latest);
        const remaining = (latestScope.patterns ?? []).filter((item) => item !== pattern);
        const next: SubagentModelSettings = {
          ...latest,
          modelScope: {
            mode: "selected",
            patterns: remaining,
            ...(latestScope.strict === true ? { strict: true } : {}),
          },
        };
        delete next.allowedModels;
        return next;
      },
      `Removed "${pattern}" from allowed subagent models.`,
      "Could not save allowed subagent models.",
    );
  };

  const updateStrictMode = (strict: boolean) => {
    commit(
      "modelScope",
      (latest) => {
        const latestScope = effectiveScope(latest);
        const latestPatterns = latestScope.patterns ?? [];
        return {
          ...latest,
          modelScope: {
            mode: latestScope.mode,
            ...(latestScope.mode === "selected" ? { patterns: latestPatterns } : {}),
            ...(strict ? { strict: true } : {}),
          },
        };
      },
      strict
        ? "Enabled strict model scope enforcement."
        : "Disabled strict model scope enforcement.",
      "Could not save strict mode.",
    );
  };

  const updateVerifyResponseModel = (enabled: boolean) => {
    commit(
      "verifyResponseModel",
      (latest) => {
        const next: SubagentModelSettings = { ...latest };
        if (enabled) delete next.verifyResponseModel;
        else next.verifyResponseModel = false;
        return next;
      },
      enabled
        ? "Enabled response model ID verification."
        : "Disabled response model ID verification.",
      "Could not save response model ID verification.",
    );
  };

  const updateAutoResumeOnReopen = (enabled: boolean) => {
    commit(
      "autoResumeOnReopen",
      (latest) => {
        const next: SubagentModelSettings = { ...latest };
        if (enabled) delete next.autoResumeOnReopen;
        else next.autoResumeOnReopen = false;
        return next;
      },
      enabled
        ? "Enabled automatic workflow resume on reopen."
        : "Disabled automatic workflow resume on reopen.",
      "Could not save auto-resume setting.",
    );
  };

  const addAlias = () => {
    const key = aliasKeyInput.trim();
    const expected = aliasValueInput.trim();
    const slash = key.indexOf("/");
    if (slash <= 0 || slash === key.length - 1) {
      setAliasError("Use provider/model for the requested model key (for example openai/gpt-5).");
      return;
    }
    if (!expected) {
      setAliasError("Enter the exact response model ID returned by the provider.");
      return;
    }
    if (expected.includes("*")) {
      setAliasError("Aliases must be exact response model IDs without wildcards.");
      return;
    }
    setAliasError(null);
    setAliasKeyInput("");
    setAliasValueInput("");
    const existing = current.modelResponseAliases?.[key] ?? [];
    if (existing.includes(expected)) return;
    commit(
      "modelResponseAliases",
      (latest) => {
        const latestExisting = latest.modelResponseAliases?.[key] ?? [];
        return {
          ...latest,
          modelResponseAliases: {
            ...(latest.modelResponseAliases ?? {}),
            [key]: latestExisting.includes(expected)
              ? latestExisting
              : [...latestExisting, expected],
          },
        };
      },
      `Added response alias for ${key}.`,
      "Could not save model response alias.",
    );
  };

  const removeAlias = (key: string, expected: string) => {
    commit(
      "modelResponseAliases",
      (latest) => {
        const existing = latest.modelResponseAliases?.[key] ?? [];
        const remaining = existing.filter((value) => value !== expected);
        const nextAliases = { ...(latest.modelResponseAliases ?? {}) };
        if (remaining.length === 0) delete nextAliases[key];
        else nextAliases[key] = remaining;
        const next: SubagentModelSettings = { ...latest };
        if (Object.keys(nextAliases).length === 0) delete next.modelResponseAliases;
        else next.modelResponseAliases = nextAliases;
        return next;
      },
      `Removed response alias for ${key}.`,
      "Could not remove model response alias.",
    );
  };

  const roleOverrideStats = React.useMemo(() => {
    let overrides = 0;
    let locked = 0;
    for (const role of BUILTIN_ROLES) {
      const cleaned = cleanOverride(current.roles?.[role.id]);
      if (cleaned) overrides += 1;
      if (cleaned?.locked) locked += 1;
    }
    for (const agent of approvedCustomAgents) {
      const cleaned = cleanOverride(current.customAgents?.[agent.name]);
      if (cleaned) overrides += 1;
      if (cleaned?.locked) locked += 1;
    }
    return { overrides, locked };
  }, [approvedCustomAgents, current.roles, current.customAgents]);

  const rolesSummary = React.useMemo(() => {
    if (roleOverrideStats.overrides === 0) return "Using defaults";
    const parts = [
      `${roleOverrideStats.overrides} ${roleOverrideStats.overrides === 1 ? "override" : "overrides"}`,
    ];
    if (roleOverrideStats.locked > 0) parts.push(`${roleOverrideStats.locked} locked`);
    return parts.join(" · ");
  }, [roleOverrideStats]);

  const allowedModelsSummary = React.useMemo(() => {
    const parts =
      scope.mode === "selected"
        ? [
            "Only matching patterns",
            `${scopePatterns.length} ${scopePatterns.length === 1 ? "pattern" : "patterns"}`,
          ]
        : ["All connected models"];
    if (scope.strict === true) parts.push("Strict mode");
    if (patternError) parts.unshift(patternError);
    return parts.join(" · ");
  }, [patternError, scope.mode, scope.strict, scopePatterns.length]);

  const advancedSummary = [
    aliasError,
    verifyEnabled ? "Verification on" : "Verification off",
    autoResumeEnabled ? "Auto-resume on" : "Auto-resume off",
    aliases.length > 0
      ? `${aliases.length} alias ${aliases.length === 1 ? "rule" : "rules"}`
      : null,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div aria-busy={saveQueue.saving}>
      <SettingsSaveBanner save={saveQueue} />

      {settings.isError ? (
        <Callout color="red" className="mb-7">
          {errorMessage(settings.error, "Could not load subagent model settings.")}
        </Callout>
      ) : null}

      <FieldSet title="Defaults">
        <Field
          label="Default model"
          description="Model used when a subagent role or custom agent does not pick its own."
        >
          <Select value={current.defaultModel ?? MODEL_INHERIT} onValueChange={updateDefaultModel}>
            <SelectTrigger
              size="small"
              aria-label="Default subagent model"
              className="w-60 max-w-full"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={MODEL_INHERIT}>Inherit from chat</SelectItem>
              {current.defaultModel &&
              !modelChoices.some((item) => item.ref === current.defaultModel) ? (
                <SelectItem value={current.defaultModel}>{current.defaultModel}</SelectItem>
              ) : null}
              {modelChoices.map((choice) => (
                <SelectItem key={choice.ref} value={choice.ref}>
                  {choice.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field
          label="Default effort"
          description="Reasoning effort used when a subagent role does not override it."
        >
          <Select
            value={current.defaultEffort ?? "__inherit__"}
            onValueChange={updateDefaultEffort}
          >
            <SelectTrigger
              size="small"
              aria-label="Default subagent effort"
              className="w-40 max-w-full"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {EFFORT_OPTIONS.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field
          label="Allow costlier models"
          description="Let the parent chat ask a subagent to use a more expensive model than the chat’s own model."
        >
          <Switch
            aria-label="Allow costlier models"
            checked={current.allowCostlierModels === true}
            onCheckedChange={updateAllowCostlier}
          />
        </Field>
      </FieldSet>

      <SettingsDisclosure
        title="Role and agent overrides"
        summary={rolesSummary}
        defaultOpen={roleOverrideStats.overrides > 0}
        description={
          <>
            <span>Override the model, effort, or lock for built-in roles and custom agents.</span>
            <InfoHint topic="model lock">
              Lock prevents the parent chat from overriding a role’s configured model. Subagents
              always run with the locked choice.
            </InfoHint>
          </>
        }
      >
        {BUILTIN_ROLES.map((role) => {
          const override = current.roles?.[role.id];
          const selectedModel = override?.model ?? MODEL_USE_DEFAULT;
          const selectedEffort = override?.effort ?? "__inherit__";
          return (
            <Field key={role.id} label={role.label} description={role.description}>
              <div className="flex flex-wrap items-center justify-end gap-2">
                <Select
                  value={selectedModel}
                  onValueChange={(value) =>
                    updateRoleOverride(role.id, {
                      model: value === MODEL_USE_DEFAULT ? null : value,
                    })
                  }
                >
                  <SelectTrigger
                    size="small"
                    aria-label={`${role.label} model`}
                    className="w-52 max-w-full"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={MODEL_USE_DEFAULT}>Use default</SelectItem>
                    {override?.model &&
                    !modelChoices.some((item) => item.ref === override.model) ? (
                      <SelectItem value={override.model}>{override.model}</SelectItem>
                    ) : null}
                    {modelChoices.map((choice) => (
                      <SelectItem key={choice.ref} value={choice.ref}>
                        {choice.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Select
                  value={selectedEffort}
                  onValueChange={(value) =>
                    updateRoleOverride(role.id, {
                      effort: value === "__inherit__" ? null : (value as GenerationThinkingLevel),
                    })
                  }
                >
                  <SelectTrigger
                    size="small"
                    aria-label={`${role.label} effort`}
                    className="w-32 max-w-full"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {EFFORT_OPTIONS.map((option) => (
                      <SelectItem key={option.value} value={option.value}>
                        {option.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <label className="inline-flex cursor-default items-center gap-1.5 text-small text-secondary">
                  <Switch
                    aria-label={`Lock ${role.label} model`}
                    checked={override?.locked === true}
                    onCheckedChange={(checked) => updateRoleOverride(role.id, { locked: checked })}
                  />
                  <span>Lock</span>
                </label>
              </div>
            </Field>
          );
        })}

        {approvedCustomAgents.map((agent) => {
          const override = current.customAgents?.[agent.name];
          const selectedModel = override?.model ?? MODEL_USE_DEFAULT;
          const selectedEffort = override?.effort ?? "__inherit__";
          return (
            <Field
              key={agent.id}
              label={
                <span className="inline-flex items-center gap-2">
                  <span>{agent.name}</span>
                  <Badge color="gray">Custom · {agent.baseRole}</Badge>
                </span>
              }
              description={agent.description ?? `Approved custom agent (${agent.source}).`}
            >
              <div className="flex flex-wrap items-center justify-end gap-2">
                <Select
                  value={selectedModel}
                  onValueChange={(value) =>
                    updateCustomAgentOverride(agent.name, {
                      model: value === MODEL_USE_DEFAULT ? null : value,
                    })
                  }
                >
                  <SelectTrigger
                    size="small"
                    aria-label={`${agent.name} model`}
                    className="w-52 max-w-full"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={MODEL_USE_DEFAULT}>Use default</SelectItem>
                    {override?.model &&
                    !modelChoices.some((item) => item.ref === override.model) ? (
                      <SelectItem value={override.model}>{override.model}</SelectItem>
                    ) : null}
                    {modelChoices.map((choice) => (
                      <SelectItem key={choice.ref} value={choice.ref}>
                        {choice.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Select
                  value={selectedEffort}
                  onValueChange={(value) =>
                    updateCustomAgentOverride(agent.name, {
                      effort: value === "__inherit__" ? null : (value as GenerationThinkingLevel),
                    })
                  }
                >
                  <SelectTrigger
                    size="small"
                    aria-label={`${agent.name} effort`}
                    className="w-32 max-w-full"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {EFFORT_OPTIONS.map((option) => (
                      <SelectItem key={option.value} value={option.value}>
                        {option.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <label className="inline-flex cursor-default items-center gap-1.5 text-small text-secondary">
                  <Switch
                    aria-label={`Lock ${agent.name} model`}
                    checked={override?.locked === true}
                    onCheckedChange={(checked) =>
                      updateCustomAgentOverride(agent.name, { locked: checked })
                    }
                  />
                  <span>Lock</span>
                </label>
              </div>
            </Field>
          );
        })}
      </SettingsDisclosure>

      <SettingsDisclosure
        title="Allowed models"
        summary={allowedModelsSummary}
        defaultOpen={scope.mode === "selected" || scope.strict === true}
        description={
          <>
            <span>Choose which connected models subagents are allowed to use.</span>
            <InfoHint topic="allowed model patterns">
              Use * wildcards like anthropic/claude-* to match provider/model IDs. Add inherit for
              the chat’s model or slider for the model slider.
            </InfoHint>
          </>
        }
      >
        <RadioGroup
          orientation="vertical"
          aria-label="Allowed subagent models"
          value={scope.mode}
          onValueChange={(value) => updateScopeMode(value as "all" | "selected")}
          className="gap-1 p-2"
        >
          <RadioChoiceCard
            value="all"
            title="All connected models"
            description="Subagents may use any configured chat model subject to cost and lock rules."
            radioProps={{ "aria-label": "All connected models" }}
          />
          <RadioChoiceCard
            value="selected"
            title="Only matching patterns"
            description="Limit subagents to explicit model globs, “inherit”, or “slider”."
            radioProps={{ "aria-label": "Only matching patterns" }}
          />
        </RadioGroup>

        {scope.mode === "selected" ? (
          <div className="flex flex-col gap-3 px-4 pb-4">
            <div className="flex flex-wrap items-center gap-2">
              {scopePatterns.length === 0 ? (
                <Text variant="small" color="secondary">
                  No patterns added yet. Add a pattern, “inherit”, or “slider”.
                </Text>
              ) : (
                scopePatterns.map((pattern) => (
                  <span
                    key={pattern}
                    className="inline-flex items-center gap-1.5 rounded-md bg-surface-secondary px-2 py-1 text-small text-primary"
                  >
                    <span>{pattern}</span>
                    <button
                      type="button"
                      aria-label={`Remove pattern ${pattern}`}
                      onClick={() => removeScopePattern(pattern)}
                      className="rounded px-1 text-tertiary hover:text-primary"
                    >
                      ×
                    </button>
                  </span>
                ))
              )}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Input
                aria-label="Allowed model pattern"
                placeholder="anthropic/claude-*, inherit, or slider"
                value={patternInput}
                onChange={(event) => {
                  setPatternInput(event.target.value);
                  if (patternError) setPatternError(null);
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    addScopePattern(patternInput);
                  }
                }}
                className="min-w-56 flex-1"
              />
              <Button size="small" variant="filled" onClick={() => addScopePattern(patternInput)}>
                Add pattern
              </Button>
              {!scopePatterns.includes("inherit") ? (
                <Button size="small" variant="muted" onClick={() => addScopePattern("inherit")}>
                  + inherit
                </Button>
              ) : null}
              {!scopePatterns.includes("slider") ? (
                <Button size="small" variant="muted" onClick={() => addScopePattern("slider")}>
                  + slider
                </Button>
              ) : null}
            </div>
            {patternError ? (
              <Text variant="small" color="red">
                {patternError}
              </Text>
            ) : null}
          </div>
        ) : null}

        <Field
          label="Strict mode"
          hint={
            <InfoHint topic="strict mode">
              Blocks any subagent whose resolved model falls outside the allowed list, including an
              inherited chat model. No silent fallback occurs.
            </InfoHint>
          }
          description="Fail closed when a subagent’s resolved model is outside the allowed list."
        >
          <Switch
            aria-label="Strict mode"
            checked={scope.strict === true}
            onCheckedChange={updateStrictMode}
          />
        </Field>
      </SettingsDisclosure>

      <SettingsDisclosure
        title="Advanced"
        summary={advancedSummary}
        defaultOpen={!verifyEnabled || !autoResumeEnabled || aliases.length > 0}
      >
        <Field
          label="Auto-resume interrupted workflows on reopen"
          description="Resume interrupted workflows within 24 hours on reopen. Steps needing fresh Ask approval pause for confirmation."
        >
          <Switch
            aria-label="Auto-resume interrupted workflows on reopen"
            checked={autoResumeEnabled}
            onCheckedChange={updateAutoResumeOnReopen}
          />
        </Field>

        <Field
          label="Verify response model IDs"
          description="Abort a subagent before any tool runs if the provider’s response reports a different model ID than requested."
        >
          <Switch
            aria-label="Verify response model IDs"
            checked={verifyEnabled}
            onCheckedChange={updateVerifyResponseModel}
          />
        </Field>

        <div className="flex flex-col gap-3 px-4 py-3">
          <div className="flex flex-col gap-1">
            <Text variant="strong">Model response aliases</Text>
            <Text variant="small" color="secondary">
              Exact, case-sensitive provider response IDs accepted for a requested provider/model
              (for dated snapshots or proxy mappings). Wildcards and regex are never used, and
              aliases stay local to this device.
            </Text>
          </div>

          {aliases.length > 0 ? (
            <div className="flex flex-col gap-2">
              {aliases.map(([key, targets]) =>
                targets.map((target) => (
                  <div
                    key={`${key}=>${target}`}
                    className="flex items-center justify-between gap-2 rounded-lg bg-surface-secondary px-3 py-2 text-small"
                  >
                    <span className="truncate font-mono text-primary">
                      {key} → {target}
                    </span>
                    <Button
                      size="small"
                      variant="transparent"
                      aria-label={`Remove alias ${key} to ${target}`}
                      onClick={() => removeAlias(key, target)}
                    >
                      Remove
                    </Button>
                  </div>
                )),
              )}
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-2">
            <Input
              aria-label="Requested provider/model"
              placeholder="anthropic/claude-sonnet-4"
              value={aliasKeyInput}
              onChange={(event) => {
                setAliasKeyInput(event.target.value);
                if (aliasError) setAliasError(null);
              }}
              className="min-w-48 flex-1"
            />
            <Input
              aria-label="Expected response model ID"
              placeholder="claude-sonnet-4-20250514"
              value={aliasValueInput}
              onChange={(event) => {
                setAliasValueInput(event.target.value);
                if (aliasError) setAliasError(null);
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  addAlias();
                }
              }}
              className="min-w-48 flex-1"
            />
            <Button size="small" variant="filled" onClick={addAlias}>
              Add alias
            </Button>
          </div>
          {aliasError ? (
            <Text variant="small" color="red">
              {aliasError}
            </Text>
          ) : null}
        </div>
      </SettingsDisclosure>
    </div>
  );
}
