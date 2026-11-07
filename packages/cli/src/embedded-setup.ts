import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { createOnboardingStateService } from "../../../main/services/onboarding-state-service.js";
import { createProfileService, normalizeProfileName, MAX_PROFILE_NAME_LENGTH } from "../../../main/services/profile-core.js";
import type { AppSettings, Provider } from "../../../main/services/types.js";
import type { OnboardingSnapshot } from "../../../renderer/shared/onboarding.js";
import { listCliProviders } from "./providers.ts";
import { JsonStore } from "./state.ts";
import { EMBEDDED_MAX_FRAME_BYTES } from "./embedded-host-protocol.ts";

export interface EmbeddedSetupSnapshot {
  /** Opaque, launch-owned operation revision. It is not the persisted state version. */
  revision: string;
  profile: { name: string } | null;
  onboarding: OnboardingSnapshot;
  availableProviders: { id: string; modelCount: number }[];
}
export interface EmbeddedSetupSaveProfile { revision: string; name: string }
export interface EmbeddedSetupSetStep { revision: string; step: "provider"; selectedProviderId: string }
export interface EmbeddedSetupFinish { revision: string; outcome: "completed" | "deferred"; selectedProviderId?: string }

function fields(value: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Expected setup parameters.");
  const input = value as Record<string, unknown>;
  if (Object.keys(input).some(key => !allowed.includes(key))) throw new Error("Unexpected setup parameter.");
  return input;
}
function text(value: unknown): string {
  if (typeof value !== "string" || !value || value.length > 128) throw new Error("Invalid setup identity.");
  return value;
}
function assertResponseFits(result: unknown): void {
  // Include the largest permitted request ID and the real channel envelope.
  const frame = JSON.stringify({ type: "response", id: "x".repeat(80), result }) + "\n";
  if (Buffer.byteLength(frame) > EMBEDDED_MAX_FRAME_BYTES) throw new Error("Setup inventory exceeds the private response limit.");
}

/** Managed private channel only. Provider inventory reads never authorize network work. */
export function createEmbeddedSetup(options: {
  agentDir: string;
  isCurrent(): boolean;
  store?: Pick<JsonStore<AppSettings>, "load" | "update">;
  listProviders?: () => Promise<Provider[]>;
}) {
  const store = options.store ?? new JsonStore<AppSettings>(join(options.agentDir, "aiden.json"), {});
  const launch = randomUUID();
  let counter = 0, tail: Promise<unknown> = Promise.resolve();
  const revision = () => `${launch}:${counter}`;
  const current = () => { if (!options.isCurrent()) throw new Error("The setup owner is no longer active."); };

  function operate(expected: string | undefined, action?: (services: {
    profile: ReturnType<typeof createProfileService>;
    onboarding: ReturnType<typeof createOnboardingStateService>;
  }) => Promise<unknown>): Promise<EmbeddedSetupSnapshot> {
    const operation = tail.catch(() => undefined).then(async () => {
      current();
      if (expected !== undefined && expected !== revision()) throw new Error("Setup changed. Read its current state before continuing.");
      let attemptedCommit = false;
      const admitted = revision();
      const isCurrent = () => options.isCurrent() && admitted === revision();
      const settings = {
        getSettings: () => store.load(),
        async setSettings(patch: Partial<AppSettings>, authorized: () => boolean = () => true) {
          // Replacement may succeed before a later durability acknowledgement fails.
          attemptedCommit = true;
          const saved = await store.update(draft => {
            Object.assign(draft, patch);
            return structuredClone(draft);
          }, () => isCurrent() && authorized());
          return saved;
        },
      };
      try {
        const providers = await (options.listProviders ?? (() => listCliProviders(options.agentDir)))();
        current();
        const availableProviders = providers.filter(provider => provider.models.length > 0 && (!provider.needsKey || provider.hasKey === true))
          .map(provider => ({ id: provider.id, modelCount: provider.models.length }));
        // Reserve every valid profile/state field before a mutation or migration.
        // Lone surrogates use six JSON bytes, more than any valid scalar or quote.
        assertResponseFits({ revision: "x".repeat(128),
          profile: { name: "\ud800".repeat(MAX_PROFILE_NAME_LENGTH) },
          onboarding: { version: 2, outcome: "incomplete", lastSatisfiedStep: "provider",
            selectedProviderId: "\ud800".repeat(128), profileReady: false, providerReady: false },
          availableProviders,
        });
        const onboarding = createOnboardingStateService({ settings, listProviders: async () => providers });
        const profile = createProfileService({ ...settings,
          // Snapshot reads never seed a system name. This host only calls setName.
          systemDisplayName: async () => { throw new Error("Choose a profile name."); },
        });
        await action?.({ profile, onboarding });
        const state = await onboarding.getOnboardingSnapshot(false, isCurrent);
        const saved = await store.load();
        const name = typeof saved.profileName === "string" ? normalizeProfileName(saved.profileName) : "";
        current();
        const result = { revision: `${launch}:${counter + 1}`, profile: name ? { name } : null, onboarding: state, availableProviders };
        assertResponseFits(result);
        counter++;
        return result;
      } catch (error) {
        // A failed write may already have replaced the file. Never infer absence
        // from a rejected acknowledgement; refresh before another mutation.
        if (attemptedCommit) counter++;
        throw error;
      }
    });
    tail = operation;
    return operation;
  }

  return {
    get(value: unknown = {}) { fields(value, []); return operate(undefined); },
    saveProfile(value: unknown) {
      const input = fields(value, ["revision", "name"]), expected = text(input.revision);
      if (typeof input.name !== "string") throw new Error("Profile name must be text.");
      const name = input.name;
      return operate(expected, async services => {
        await services.profile.setName(name, options.isCurrent);
        await services.onboarding.setOnboardingProgress("profile", undefined, options.isCurrent);
      });
    },
    setStep(value: unknown) {
      const input = fields(value, ["revision", "step", "selectedProviderId"]), expected = text(input.revision);
      if (input.step !== "provider") throw new Error("This setup step is unavailable.");
      const selectedProviderId = text(input.selectedProviderId);
      return operate(expected, services => services.onboarding.setOnboardingProgress("provider", selectedProviderId, options.isCurrent));
    },
    finish(value: unknown) {
      const input = fields(value, ["revision", "outcome", "selectedProviderId"]), expected = text(input.revision);
      if (input.outcome !== "completed" && input.outcome !== "deferred") throw new Error("Invalid setup outcome.");
      const outcome = input.outcome;
      const selectedProviderId = input.selectedProviderId === undefined ? undefined : text(input.selectedProviderId);
      return operate(expected, services => services.onboarding.setOnboardingOutcome(outcome, selectedProviderId, options.isCurrent));
    },
  };
}
