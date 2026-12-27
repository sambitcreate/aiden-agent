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
import { settingsApi } from "../../lib/ipc";
import { subagentAgentsApi } from "../../lib/ipc-subagents";
import { isUsable } from "../../lib/model-picker-data";
import { queryKeys, useProviders, useSettings } from "../../lib/queries";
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
  { id: "scout", label: "Scout", description: "Fast read-only exploration and search." },
  { id: "planner", label: "Planner", description: "Architecture analysis and step-by-step plans." },
  { id: "reviewer", label: "Reviewer", description: "Code review and independent verification." },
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

  const [saving, setSaving] = React.useState(false);
  const [patternInput, setPatternInput] = React.useState("");
  const [patternError, setPatternError] = React.useState<string | null>(null);
  const [aliasKeyInput, setAliasKeyInput] = React.useState("");
  const [aliasValueInput, setAliasValueInput] = React.useState("");
  const [aliasError, setAliasError] = React.useState<string | null>(null);

  const current: SubagentModelSettings = React.useMemo(
    () => settings.data?.subagentModels ?? {},
    [settings.data?.subagentModels],
  );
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
    async (nextDraft: SubagentModelSettings | undefined, description: string, allowUndo = true) => {
      const previousSettings = queryClient.getQueryData<AppSettings>(queryKeys.settings);
      const previousSubagentModels = previousSettings?.subagentModels;
      const payload = normalizeForSave(nextDraft);
      queryClient.setQueryData<AppSettings>(queryKeys.settings, (existing) => {
        const copy = { ...(existing ?? {}) } as AppSettings;
        if (payload === null) {
          delete copy.subagentModels;
        } else {
          copy.subagentModels = payload;
        }
        return copy;
      });
      setSaving(true);
      try {
        const saved = await settingsApi.setSubagentModels(payload);
        queryClient.setQueryData<AppSettings>(queryKeys.settings, saved);
        if (allowUndo) {
          toast.success(description, {
            action: {
              label: "Undo",
              onClick: () => {
                void commit(previousSubagentModels, "Reverted subagent model settings.", false);
              },
            },
          });
        } else {
          toast.success(description);
        }
      } catch (error) {
        queryClient.setQueryData(queryKeys.settings, previousSettings);
        toast.error(errorMessage(error, "Could not save subagent model settings."));
      } finally {
        setSaving(false);
      }
    },
    [queryClient],
  );

  const updateDefaultModel = (value: string) => {
    const next: SubagentModelSettings = { ...current };
    if (value === MODEL_INHERIT) {
      delete next.defaultModel;
    } else {
      next.defaultModel = value;
    }
    void commit(next, "Updated default subagent model.");
  };

  const updateDefaultEffort = (value: string) => {
    const next: SubagentModelSettings = { ...current };
    if (value === "__inherit__") {
      delete next.defaultEffort;
    } else {
      next.defaultEffort = value as GenerationThinkingLevel;
    }
    void commit(next, "Updated default subagent effort.");
  };

  const updateAllowCostlier = (checked: boolean) => {
    const next: SubagentModelSettings = { ...current };
    if (checked) next.allowCostlierModels = true;
    else delete next.allowCostlierModels;
    void commit(
      next,
      checked
        ? "Allowed costlier models for subagents."
        : "Restricted subagents from costlier models.",
    );
  };

  const updateRoleOverride = (
    role: BuiltinRoleKey,
    patch: Omit<Partial<SubagentModelRoleSetting>, "model" | "effort"> & {
      model?: string | null;
      effort?: GenerationThinkingLevel | null;
    },
  ) => {
    const existing = current.roles?.[role] ?? {};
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
    const next: SubagentModelSettings = {
      ...current,
      roles: {
        ...(current.roles ?? {}),
        [role]: merged,
      },
    };
    void commit(next, `Updated ${role} model settings.`);
  };

  const updateCustomAgentOverride = (
    agentName: string,
    patch: Omit<Partial<SubagentModelRoleSetting>, "model" | "effort"> & {
      model?: string | null;
      effort?: GenerationThinkingLevel | null;
    },
  ) => {
    const existing = current.customAgents?.[agentName] ?? {};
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
    const next: SubagentModelSettings = {
      ...current,
      customAgents: {
        ...(current.customAgents ?? {}),
        [agentName]: merged,
      },
    };
    void commit(next, `Updated ${agentName} model settings.`);
  };

  const updateScopeMode = (mode: "all" | "selected") => {
    const next: SubagentModelSettings = {
      ...current,
      modelScope: {
        mode,
        ...(mode === "selected" ? { patterns: scopePatterns } : {}),
        ...(scope.strict === true ? { strict: true } : {}),
      },
    };
    if (mode === "all") {
      delete next.allowedModels;
    }
    void commit(
      next,
      mode === "all"
        ? "Allowed all connected models for subagents."
        : "Limited subagents to matching model patterns.",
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
    const next: SubagentModelSettings = {
      ...current,
      modelScope: {
        mode: "selected",
        patterns: [...scopePatterns, trimmed],
        ...(scope.strict === true ? { strict: true } : {}),
      },
    };
    delete next.allowedModels;
    void commit(next, `Added "${trimmed}" to allowed subagent models.`);
  };

  const removeScopePattern = (pattern: string) => {
    const remaining = scopePatterns.filter((item) => item !== pattern);
    const next: SubagentModelSettings = {
      ...current,
      modelScope: {
        mode: "selected",
        patterns: remaining,
        ...(scope.strict === true ? { strict: true } : {}),
      },
    };
    delete next.allowedModels;
    void commit(next, `Removed "${pattern}" from allowed subagent models.`);
  };

  const updateStrictMode = (strict: boolean) => {
    const next: SubagentModelSettings = {
      ...current,
      modelScope: {
        mode: scope.mode,
        ...(scope.mode === "selected" ? { patterns: scopePatterns } : {}),
        ...(strict ? { strict: true } : {}),
      },
    };
    void commit(
      next,
      strict
        ? "Enabled strict model scope enforcement."
        : "Disabled strict model scope enforcement.",
    );
  };

  const updateVerifyResponseModel = (enabled: boolean) => {
    const next: SubagentModelSettings = { ...current };
    if (enabled) delete next.verifyResponseModel;
    else next.verifyResponseModel = false;
    void commit(
      next,
      enabled
        ? "Enabled response model ID verification."
        : "Disabled response model ID verification.",
    );
  };

  const updateAutoResumeOnReopen = (enabled: boolean) => {
    const next: SubagentModelSettings = { ...current };
    if (enabled) delete next.autoResumeOnReopen;
    else next.autoResumeOnReopen = false;
    void commit(
      next,
      enabled
        ? "Enabled automatic workflow resume on reopen."
        : "Disabled automatic workflow resume on reopen.",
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
    const next: SubagentModelSettings = {
      ...current,
      modelResponseAliases: {
        ...(current.modelResponseAliases ?? {}),
        [key]: [...existing, expected],
      },
    };
    void commit(next, `Added response alias for ${key}.`);
  };

  const removeAlias = (key: string, expected: string) => {
    const existing = current.modelResponseAliases?.[key] ?? [];
    const remaining = existing.filter((value) => value !== expected);
    const nextAliases = { ...(current.modelResponseAliases ?? {}) };
    if (remaining.length === 0) delete nextAliases[key];
    else nextAliases[key] = remaining;
    const next: SubagentModelSettings = { ...current };
    if (Object.keys(nextAliases).length === 0) delete next.modelResponseAliases;
    else next.modelResponseAliases = nextAliases;
    void commit(next, `Removed response alias for ${key}.`);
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
    <div aria-busy={saving}>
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
          <Select
            value={current.defaultModel ?? MODEL_INHERIT}
            onValueChange={updateDefaultModel}
            disabled={saving}
          >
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
            disabled={saving}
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
            disabled={saving}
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
                  disabled={saving}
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
                  disabled={saving}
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
                    disabled={saving}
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
                  disabled={saving}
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
                  disabled={saving}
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
                    disabled={saving}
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
          disabled={saving}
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
                      disabled={saving}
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
                disabled={saving}
                className="min-w-56 flex-1"
              />
              <Button
                size="small"
                variant="filled"
                onClick={() => addScopePattern(patternInput)}
                disabled={saving}
              >
                Add pattern
              </Button>
              {!scopePatterns.includes("inherit") ? (
                <Button
                  size="small"
                  variant="muted"
                  onClick={() => addScopePattern("inherit")}
                  disabled={saving}
                >
                  + inherit
                </Button>
              ) : null}
              {!scopePatterns.includes("slider") ? (
                <Button
                  size="small"
                  variant="muted"
                  onClick={() => addScopePattern("slider")}
                  disabled={saving}
                >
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
            disabled={saving}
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
          description="Automatically resume interrupted workflows within 24 hours when reopening Aiden. Steps requiring fresh Ask approval pause visibly for confirmation."
        >
          <Switch
            aria-label="Auto-resume interrupted workflows on reopen"
            checked={autoResumeEnabled}
            onCheckedChange={updateAutoResumeOnReopen}
            disabled={saving}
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
            disabled={saving}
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
                      disabled={saving}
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
              disabled={saving}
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
              disabled={saving}
              className="min-w-48 flex-1"
            />
            <Button size="small" variant="filled" onClick={addAlias} disabled={saving}>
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
