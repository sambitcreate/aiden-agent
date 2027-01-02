// Skills settings — Agent Skills (name + description + instructions) the model
// can invoke as tools. Create, edit, enable/disable, remove.

import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  AlertDialog,
  Badge,
  Button,
  Dialog,
  Field,
  FieldSet,
  Input,
  Separator,
  Switch,
  Text,
  Textarea,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { SettingsSaveBanner } from "./settings-save-banner";
import { LIST_SEARCH_THRESHOLD, ListSearchField } from "../list-search-field";
import { FolderGit2, Plus, Trash2 } from "lucide-react";
import { skillsApi } from "../../lib/ipc-settings";
import { errorMessage } from "../../lib/ipc-error";
import { queryKeys, useDiscoveredSkills, useWorkspaces, useSettings } from "../../lib/queries";
import { useSkills } from "../../lib/queries-settings";
import { useSettingsSave } from "../../lib/use-settings-save";
import type { Skill } from "../../lib/types";
import { resolveSkillCatalogWorkspaceId } from "../../lib/skill-catalog-workspace";
import { filterSkillsByQuery } from "../../lib/workspace-settings-view";

/** Active workspace id from localStorage (settings sits outside WorkspaceProvider). */
function useActiveWorkspaceId(): string | undefined {
  const workspaces = useWorkspaces();
  const activeId =
    typeof localStorage !== "undefined" ? localStorage.getItem("aiden-agent.workspaceId") : null;
  return resolveSkillCatalogWorkspaceId(workspaces.data, activeId);
}

function newSkill(): Skill {
  return {
    id: `skill-${Date.now().toString(36)}`,
    name: "",
    description: "",
    instructions: "",
    enabled: true,
  };
}

export function SkillsSettings() {
  const qc = useQueryClient();
  const skills = useSkills();
  const settings = useSettings();
  const globalSave = useSettingsSave();
  const globallyEnabled = settings.data?.skillsEnabled !== false;
  const [editing, setEditing] = React.useState<Skill | null>(null);
  const [removing, setRemoving] = React.useState<Skill | null>(null);
  const [removeBusy, setRemoveBusy] = React.useState(false);
  const [removeError, setRemoveError] = React.useState<string | null>(null);
  const [discoveredQuery, setDiscoveredQuery] = React.useState("");

  const workspaceId = useActiveWorkspaceId();
  const discovered = useDiscoveredSkills(workspaceId);

  const invalidate = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: queryKeys.skills }),
      qc.invalidateQueries({ queryKey: ["skillCatalog"] }),
    ]);

  const setGlobalEnabled = (enabled: boolean) =>
    globalSave.save({ skillsEnabled: enabled }, "Couldn’t update skills settings.", {
      afterSave: invalidate,
    });

  const toggle = async (skill: Skill, enabled: boolean) => {
    try {
      await skillsApi.save({ ...skill, enabled });
    } catch (error) {
      const name = skill.name || "this skill";
      toast.error(
        error instanceof Error
          ? error.message
          : `Couldn’t ${enabled ? "turn on" : "turn off"} ${name}.`,
      );
    } finally {
      await invalidate();
    }
  };

  const list = skills.data ?? [];
  const discoveredList = (discovered.data ?? []).filter((skill) => skill.source !== "configured");
  const showDiscoveredSearch = discoveredList.length > LIST_SEARCH_THRESHOLD;
  // A query left over from a longer list must not hide rows once the field is gone.
  const visibleDiscovered = showDiscoveredSearch
    ? filterSkillsByQuery(discoveredList, discoveredQuery)
    : discoveredList;

  return (
    <div>
      <div className="mb-5 flex items-center justify-between gap-4 px-1">
        <Text as="h2" variant="heading2">
          Skills
        </Text>
        <Button
          className="shrink-0"
          variant="filled"
          size="small"
          onClick={() => setEditing(newSkill())}
        >
          <Plus className="size-4" />
          New skill
        </Button>
      </div>

      <SettingsSaveBanner save={globalSave} className="mb-4" />

      <FieldSet>
        <Field
          label="Use skills globally"
          hint={
            <InfoHint topic="using skills globally">
              Saved skills and individual choices are kept when turned off.
            </InfoHint>
          }
          description="Allow skills in chats, Bots, and scheduled tasks. Turning this off stops active replies."
          orientation="horizontal"
        >
          <Switch
            aria-label="Use skills globally"
            checked={globallyEnabled}
            disabled={!settings.data}
            aria-busy={globalSave.saving}
            onCheckedChange={setGlobalEnabled}
          />
        </Field>
      </FieldSet>
      {!globallyEnabled ? (
        <Text as="p" variant="small" color="secondary" className="mb-7 px-1">
          Skills are off. Aiden won’t discover, attach, or load skills until you turn them on.
        </Text>
      ) : null}

      {list.length === 0 ? (
        <Text as="p" variant="small" color="tertiary" className="mb-7 px-1">
          No skills yet. Create one — e.g. “Code Reviewer” with your review checklist as its
          instructions.
        </Text>
      ) : (
        <FieldSet>
          {list.map((s, i) => (
            <React.Fragment key={s.id}>
              {i > 0 ? <Separator className="mx-4 w-auto" /> : null}
              <div className="flex items-center gap-3 px-4 py-3">
                <div className="min-w-0 flex-1">
                  <Text
                    variant="strong"
                    truncate
                    title={s.name || "Untitled skill"}
                    className="block"
                  >
                    {s.name || "Untitled skill"}
                  </Text>
                  <Text variant="small" color="tertiary" truncate className="mt-0.5 block">
                    {s.description || "No description"}
                  </Text>
                </div>
                <Button
                  variant="filled"
                  size="small"
                  aria-label={`Edit ${s.name || "untitled skill"}`}
                  onClick={() => setEditing(s)}
                >
                  Edit
                </Button>
                <Switch
                  aria-label={`Enable ${s.name || "skill"}`}
                  checked={s.enabled}
                  disabled={!globallyEnabled}
                  onCheckedChange={(v) => toggle(s, v)}
                />
                <Button
                  variant="transparent"
                  size="small"
                  iconOnly
                  aria-label={`Delete ${s.name || "untitled skill"}`}
                  onClick={() => setRemoving(s)}
                >
                  <Trash2 className="size-4" />
                </Button>
              </div>
            </React.Fragment>
          ))}
        </FieldSet>
      )}

      {globallyEnabled && discoveredList.length > 0 ? (
        <FieldSet
          title="Built-in and discovered skills"
          hint={
            <InfoHint topic="discovered skills">
              Aiden includes the aiden-app skill. Others come from SKILL.md files in .agents,
              .claude/skills and .aiden/skill or .aiden/skills folders, plus enabled Claude Code
              plugins named plugin:name.
            </InfoHint>
          }
          action={
            showDiscoveredSearch ? (
              <ListSearchField
                noun="discovered skills"
                value={discoveredQuery}
                onChange={setDiscoveredQuery}
              />
            ) : undefined
          }
        >
          {visibleDiscovered.length === 0 ? (
            <Text role="status" variant="small" color="tertiary" className="block p-4">
              No skills match “{discoveredQuery.trim()}”.
            </Text>
          ) : (
            visibleDiscovered.map((s, i) => (
              <React.Fragment key={s.invocationId}>
                {i > 0 ? <Separator className="mx-4 w-auto" /> : null}
                <div className="flex items-center gap-3 px-4 py-3">
                  <FolderGit2 className="size-4 shrink-0 text-tertiary" />
                  <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 items-center gap-2">
                      <Text variant="strong" truncate title={s.name} className="min-w-0">
                        {s.name}
                      </Text>
                      <Badge color={s.source === "workspace" ? "blue" : "gray"}>
                        {s.source === "builtin" ? "Built-in" : s.source}
                      </Badge>
                      {!s.available ? <Badge color="red">Unavailable</Badge> : null}
                    </div>
                    <Text variant="small" color="tertiary" truncate className="mt-0.5 block">
                      {!s.available
                        ? s.unavailableReason || "Unavailable"
                        : s.description || "No description"}
                    </Text>
                  </div>
                </div>
              </React.Fragment>
            ))
          )}
        </FieldSet>
      ) : null}

      {editing ? (
        <SkillEditor
          skill={editing}
          open={editing !== null}
          onOpenChange={(open) => !open && setEditing(null)}
          onSaved={invalidate}
        />
      ) : null}

      <AlertDialog
        open={removing !== null}
        onOpenChange={(open) => {
          if (!open) {
            setRemoving(null);
            setRemoveError(null);
          }
        }}
        title="Delete this skill?"
        description={
          removing ? (
            <>
              “{removing.name || "Untitled skill"}” will be removed.
              {removeError ? (
                <Text as="p" variant="small" color="status-red" role="alert" className="mt-2">
                  Couldn’t delete this skill: {removeError}
                </Text>
              ) : null}
            </>
          ) : null
        }
        confirmLabel={removeBusy ? "Deleting…" : removeError ? "Try again" : "Delete"}
        confirmVariant="destructive"
        busy={removeBusy}
        keepOpenOnConfirm
        onConfirm={async () => {
          if (!removing) return;
          setRemoveBusy(true);
          setRemoveError(null);
          try {
            await skillsApi.remove(removing.id);
            await invalidate();
            setRemoving(null);
          } catch (error) {
            setRemoveError(errorMessage(error, "Please try again."));
          } finally {
            setRemoveBusy(false);
          }
        }}
      />
    </div>
  );
}

function SkillEditor({
  skill,
  open,
  onOpenChange,
  onSaved,
}: {
  skill: Skill;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSaved: () => void;
}) {
  const [name, setName] = React.useState(skill.name);
  const [description, setDescription] = React.useState(skill.description);
  const [instructions, setInstructions] = React.useState(skill.instructions);
  const [saving, setSaving] = React.useState(false);
  const [saveError, setSaveError] = React.useState<string | null>(null);

  React.useEffect(() => {
    if (open) {
      setName(skill.name);
      setDescription(skill.description);
      setInstructions(skill.instructions);
      setSaveError(null);
    }
  }, [open, skill]);

  const dirty =
    name !== skill.name || description !== skill.description || instructions !== skill.instructions;
  const confirmDisabledReason = !name.trim()
    ? "Enter a skill name to save."
    : !instructions.trim()
      ? "Enter instructions to save."
      : undefined;

  return (
    <Dialog
      submitOnEnter
      open={open}
      onOpenChange={onOpenChange}
      dirty={dirty}
      discardDescription={
        skill.name
          ? `Your edits to ${skill.name} have not been saved yet.`
          : "Your new skill has not been saved yet."
      }
      title={skill.name ? `Edit ${skill.name}` : "New skill"}
      description="Define when the model should use this skill and the instructions it should follow."
      size="large"
      confirmLabel={saving ? "Saving…" : "Save"}
      confirmDisabled={!name.trim() || !instructions.trim()}
      confirmDisabledReason={confirmDisabledReason}
      busy={saving}
      onConfirm={async () => {
        setSaving(true);
        setSaveError(null);
        try {
          await skillsApi.save({
            ...skill,
            name: name.trim(),
            description: description.trim(),
            instructions,
          });
          onSaved();
          onOpenChange(false);
        } catch (error) {
          setSaveError(errorMessage(error, "Couldn’t save this skill."));
        } finally {
          setSaving(false);
        }
      }}
    >
      <FieldSet>
        <Field label="Name" description="Required.">
          <Input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="Code Reviewer"
            autoFocus
          />
        </Field>
        <Field
          label="Description"
          description="Shown to the model so it knows when to use this skill."
        >
          <Input
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="Reviews code for bugs, style, and security issues"
          />
        </Field>
        <Field
          label="Instructions"
          description="Required. Loaded when the model invokes the skill."
          orientation="vertical"
        >
          <Textarea
            value={instructions}
            onChange={(e) => setInstructions(e.target.value)}
            placeholder="When reviewing code: 1) check for…"
            className="max-h-80 min-h-40"
          />
        </Field>
      </FieldSet>
      {saveError ? (
        <Text as="p" variant="small" color="status-red" role="alert" className="mt-3">
          {saveError}
        </Text>
      ) : null}
    </Dialog>
  );
}
