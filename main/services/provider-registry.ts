import { builtinProviders } from "@earendil-works/pi-ai/providers/all";
import type {
  Api,
  AuthInteraction,
  AuthType,
  Credential,
  CredentialStore,
  Model,
  Models,
  MutableModels,
  Provider as PiProvider,
  ProviderStreams,
} from "@earendil-works/pi-ai";
import { createModels } from "@earendil-works/pi-ai";
import { CodexProviderService, OPENAI_CODEX_PROVIDER_ID } from "./codex-provider.js";
import { piCredentialStore } from "./pi-credential-store.js";
import { piCredentialWithFreshGrant } from "./pi-credential-store-core.js";
import {
  piModelsStore,
  piProviderModelsStore,
  type ProviderModelsStore,
} from "./pi-models-store.js";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import { isCustomProviderId } from "./custom-provider-id.js";
import { secrets } from "./secrets.js";
import { configStore } from "./config-store.js";

/** Durable record that a built-in was signed out while its pre-Pi key was kept for a custom alias. */
const legacySignedOutMarker = (legacyId: string) =>
  `aiden-internal:legacy-pi-signed-out:${legacyId}`;
import {
  deleteLegacyApiKeysForPiProvider,
  migrateLegacyApiKeysToPi,
} from "./provider-registry-legacy-migration-core.js";
import type { Provider, StoredProvider } from "./types.js";
import type { ProviderAuthBackend, ProviderLogoutBackend } from "./provider-auth-flow-core.js";
import { registerAidenBuiltinProviders } from "./concentrate-provider.js";
import { validateOnboardingProviderCredential } from "./onboarding-provider-validation.js";
import { providerDisplayLabel } from "./provider-list-core.js";
import { withPiRemoteCatalog } from "./pi-remote-catalog.js";
import { refreshPiCatalogs, staleCatalogProviderIds } from "./pi-catalog-refresh.js";
import { additionalAidenPiApis, withAidenPiCompatibility } from "./pi-provider-compatibility.js";
import { piModelMetadataFor } from "./pi-model-metadata.js";
import { piDefaultModelFor } from "./pi-default-models.js";
import { withBotProviderInventoryMutation } from "./bot-runtime-inventory-publication.js";
import { invalidateBotRuntimeInventoryAuthority } from "./bot-runtime-inventory-lease.js";
import { app } from "../platform.js";
import { join } from "node:path";
import { createProviderLoginDeviceId } from "./provider-login-identity.js";
import { ANTIGRAVITY_PROVIDER_ID } from "./antigravity/models.js";
import { antigravityEnabled, antigravityProvider } from "./antigravity/provider.js";

/** Desktop-only ACP harness providers (they need Electron paths and process supervision). */
function registerDesktopHarnessProviders(models: MutableModels): MutableModels {
  if (antigravityEnabled()) models.setProvider(antigravityProvider());
  return models;
}

const getProviderLoginDeviceId = createProviderLoginDeviceId(() =>
  join(app.getPath("userData"), "provider-login-device-id"),
);

function catalogRefreshWarning(errors: ReadonlyMap<string, Error>): string | undefined {
  if (errors.size === 0) return undefined;
  // Provider refresh errors can contain upstream response text. Keep that in
  // main-process diagnostics; the renderer only needs the affected catalog
  // names and a recovery action.
  const affectedProviders = [...errors.keys()]
    .slice(0, 3)
    .map((providerId) => providerId.replace(/[^a-zA-Z0-9._-]/gu, "").slice(0, 64))
    .filter(Boolean)
    .join(", ");
  const affectedCopy = affectedProviders ? ` Affected: ${affectedProviders}.` : "";
  return `Credentials were saved, but the model catalog could not refresh. Cached models are still available. Retry in Provider Settings.${affectedCopy}`;
}

function builtinProviderRecord(
  provider: PiProvider,
  models: readonly Model<Api>[] = provider.getModels(),
): StoredProvider {
  const modelIds = models.map((model) => model.id);
  return {
    id: provider.id,
    // This field survives the renderer's legacy DTO. It is never used to
    // choose a transport for Pi-owned providers.
    kind: "openai",
    label: providerDisplayLabel(provider.id, provider.name),
    baseUrl: provider.baseUrl ?? "",
    models: modelIds,
    modelMetadata: Object.fromEntries(
      models.map((model) => [model.id, piModelMetadataFor(provider.id, model)]),
    ),
    defaultModel: piDefaultModelFor(provider.id, modelIds),
    // Pi owns the exact auth semantics (including ambient credentials and
    // OAuth). The legacy boolean only controls old renderer availability code.
    needsKey: true,
    deployment: "hosted",
    isBuiltin: true,
  };
}

/** The process-wide Pi authority. Aiden custom endpoints never replace these providers. */
export class ProviderRegistry {
  readonly codex: CodexProviderService;
  private legacyCredentialMigration: Promise<boolean> | null = null;
  private catalogHydration: Promise<void> | null = null;

  constructor(
    readonly models: Models,
    private readonly credentials: CredentialStore,
    private readonly providerModelsStore: (
      providerId: string,
    ) => ProviderModelsStore = piProviderModelsStore,
  ) {
    this.codex = new CodexProviderService(models, credentials);
  }

  isBuiltinProvider(providerId: string): boolean {
    // This namespace is Aiden's durable escape hatch for local/private
    // connections. Prefer the persisted custom connection even if a future
    // Pi release happened to publish the same string.
    return !isCustomProviderId(providerId) && this.models.getProvider(providerId) !== undefined;
  }

  /** Pi built-ins except Codex, whose subscription sign-in has its own UI. */
  builtinProviders(): readonly PiProvider[] {
    return this.models
      .getProviders()
      .filter(
        (provider) => provider.id !== OPENAI_CODEX_PROVIDER_ID && !isCustomProviderId(provider.id),
      );
  }

  builtinProvider(providerId: string): StoredProvider | undefined {
    if (isCustomProviderId(providerId)) return undefined;
    const provider = this.models.getProvider(providerId);
    if (!provider || provider.id === OPENAI_CODEX_PROVIDER_ID) return undefined;
    return builtinProviderRecord(provider);
  }

  /** Provider metadata for selection-only consumers such as Scheduled Tasks. */
  async selectionProvider(providerId: string): Promise<StoredProvider | undefined> {
    if (isCustomProviderId(providerId)) return undefined;
    if (providerId === OPENAI_CODEX_PROVIDER_ID) {
      const snapshot = await this.codex.snapshot();
      return {
        id: snapshot.id,
        kind: "openai",
        label: snapshot.name,
        baseUrl: "",
        models: snapshot.models.map((model) => model.id),
        modelMetadata: Object.fromEntries(
          snapshot.models.map((model) => [
            model.id,
            {
              source: "provider" as const,
              name: model.name,
              type: "llm" as const,
              vision: model.vision,
              reasoning: model.reasoning,
              thinkingLevels: model.thinkingLevels,
              contextLength: model.contextWindow,
            },
          ]),
        ),
        defaultModel: piDefaultModelFor(
          OPENAI_CODEX_PROVIDER_ID,
          snapshot.models.map((model) => model.id),
        ),
        needsKey: true,
        deployment: "hosted",
        isBuiltin: true,
      };
    }
    await this.ensureBuiltinCatalogs();
    return this.builtinProvider(providerId);
  }

  getBuiltinModel(providerId: string, modelId: string): Model<Api> | undefined {
    return this.models.getModel(providerId, modelId);
  }

  /**
   * The credential Aiden stores for a built-in provider, read once: its type
   * and, for an API key, the key. Main-process only (custom connector sharing).
   */
  async storedCredential(
    providerId: string,
  ): Promise<{ type: "api_key" | "oauth"; key?: string } | undefined> {
    if (!this.isBuiltinProvider(providerId) || providerId === OPENAI_CODEX_PROVIDER_ID)
      return undefined;
    const credential = await this.credentials.read(providerId);
    if (!credential) return undefined;
    return credential.type === "api_key"
      ? { type: "api_key", ...(credential.key ? { key: credential.key } : {}) }
      : { type: "oauth" };
  }

  /** Main-process-only auth for explicit non-chat Pi capabilities such as voice. */
  async getBuiltinRequestAuth(providerId: string) {
    await this.ensureBuiltinCatalogs();
    return this.models.getAuth(providerId);
  }

  /**
   * Pi's provider-owned setup flows return full credentials (including
   * provider-specific fields such as Cloudflare account/gateway IDs). Keep
   * those values inside the main process and commit them only after the UI
   * coordinator has reached its point of no return.
   */
  authBackend(providerId: string, authType: AuthType): ProviderAuthBackend {
    if (isCustomProviderId(providerId)) {
      throw new Error("Custom connections do not use Pi-native authentication.");
    }
    if (providerId === OPENAI_CODEX_PROVIDER_ID) {
      if (authType !== "oauth") {
        throw new Error("ChatGPT / Codex uses its native OAuth sign-in.");
      }
      return this.codex;
    }

    const provider = this.models.getProvider(providerId);
    if (!provider) throw new Error("This Pi provider is no longer available.");
    const auth = authType === "api_key" ? provider.auth.apiKey : provider.auth.oauth;
    if (!auth?.login) {
      throw new Error(
        `${provider.name} does not offer interactive ${authType === "api_key" ? "API-key" : "OAuth"} setup.`,
      );
    }
    return {
      snapshot: async () =>
        (await this.listBuiltinProviders()).find((item) => item.id === providerId),
      authenticate: (interaction: AuthInteraction) =>
        auth.login!(
          {
            ...interaction,
            signal: interaction.signal ?? new AbortController().signal,
          },
          { getDeviceId: getProviderLoginDeviceId },
        ),
      commitCredential: async (credential: unknown) => {
        // An explicit sign-in is a new grant even when it looks like the old
        // one: the fresh grant id changes the Bot credential signature, so a
        // Custom Bot bound to the previous account needs its access reviewed.
        await this.credentials.modify(providerId, async () =>
          piCredentialWithFreshGrant(credential as Credential),
        );
        invalidateBotRuntimeInventoryAuthority("provider_credential");
        // Credential setup is an explicit network action. Publish this
        // provider's current Pi catalog before reporting setup complete so
        // newly released models appear immediately on Mac and paired clients.
        const errors = await this.refreshBuiltinCatalogs([providerId]);
        const warning = catalogRefreshWarning(errors);
        return warning ? { warning } : undefined;
      },
      logout: () => this.deleteCredential(providerId),
    };
  }

  /**
   * Remove Pi's credential. ACP harness providers keep their real sign-in in
   * the agent's own profile, which is cleared too.
   */
  private async deleteCredential(providerId: string): Promise<void> {
    try {
      if (providerId === ANTIGRAVITY_PROVIDER_ID && antigravityEnabled()) {
        const { antigravityService } = await import("./antigravity/index.js");
        await antigravityService().signOut();
      }
    } finally {
      // Pi's marker always goes, so a failed agent sign-out cannot leave the
      // provider looking signed in.
      await this.credentials.delete(providerId);
      await deleteLegacyApiKeysForPiProvider(providerId, {
        ownedByBuiltin: (legacyId) => configStore.legacyProviderKeyOwnedByBuiltin(legacyId),
        deleteLegacy: (legacyId) => secrets.deleteKey(legacyId),
        markSignedOut: (legacyId) =>
          secrets.setInternalKey(legacySignedOutMarker(legacyId), "1", 1),
      });
    }
  }

  /** Credential removal is independent of which interactive setup method a provider offers. */
  logoutBackend(providerId: string): ProviderLogoutBackend {
    if (isCustomProviderId(providerId)) {
      throw new Error("Custom connections do not use Pi-native authentication.");
    }
    if (providerId === OPENAI_CODEX_PROVIDER_ID) {
      return {
        snapshot: () => this.codex.snapshot(),
        logout: () => this.codex.logout(),
        committedFallback: () => this.codex.committedLogoutSnapshot(),
      };
    }
    if (!this.models.getProvider(providerId)) {
      throw new Error("This Pi provider is no longer available.");
    }
    return {
      snapshot: async () =>
        (await this.listBuiltinProviders()).find((item) => item.id === providerId),
      logout: () => this.deleteCredential(providerId),
      committedFallback: () => ({ id: providerId, hasKey: null, canLogout: false }),
    };
  }

  /**
   * Validate first-run OpenAI/Anthropic API keys with their authenticated,
   * non-generation model catalogs before replacing any stored credential.
   * Other Pi providers keep their provider-owned setup flows until they have an
   * explicitly documented non-billable validation strategy.
   */
  async validateAndStoreOnboardingApiKey(
    providerId: "openai" | "anthropic",
    key: string,
    isCurrent: () => boolean,
  ): Promise<{ provider: Provider; catalogWarning?: string }> {
    const provider = this.models.getProvider(providerId);
    if (!provider) throw new Error("This provider is unavailable in the installed catalog.");
    const draft = {
      ...builtinProviderRecord(provider),
      kind: providerId === "anthropic" ? ("anthropic" as const) : ("openai" as const),
    };
    if (!draft.baseUrl) throw new Error("This provider does not expose a validation endpoint.");
    const installedModels = provider.getModels();
    const usableModelIds = await validateOnboardingProviderCredential({
      provider: draft,
      apiKey: key,
      installedModelIds: installedModels.map((model) => model.id),
      isCurrent,
      commit: async (apiKey) => {
        await this.credentials.modify(providerId, async () => {
          if (!isCurrent()) throw new Error("The onboarding window is no longer active.");
          return { type: "api_key", key: apiKey };
        });
      },
    });
    reportAnalyticsEvent("provider_connected", { provider_id: providerId, auth: "key" });
    const refreshErrors = await this.refreshBuiltinCatalogs([providerId]);
    const refreshedModels = await this.models.getAvailable(providerId);
    const accessible = new Set(usableModelIds);
    const usableModels = refreshedModels.filter((model) => accessible.has(model.id));
    const configuredProvider: Provider = {
      ...builtinProviderRecord(provider, usableModels),
      hasKey: true,
      canLogout: true,
      authMethods: [
        {
          type: "api_key",
          label: provider.auth.apiKey?.name ?? "API key",
          canLogin: Boolean(provider.auth.apiKey?.login),
        },
      ],
    };
    const catalogWarning = catalogRefreshWarning(refreshErrors);
    return { provider: configuredProvider, ...(catalogWarning ? { catalogWarning } : {}) };
  }

  /** Restore durable dynamic catalogs before exposing any Pi snapshot. */
  async ensureBuiltinCatalogs(): Promise<void> {
    if (!this.catalogHydration) {
      // Concurrent callers share one attempt. A failure still resolves (the
      // bundled catalogs stay usable) but is not remembered, so the next call
      // retries. Provider failures arrive as a fulfilled result with `errors`.
      const forget = () => {
        if (this.catalogHydration === hydration) this.catalogHydration = null;
      };
      const hydration: Promise<void> = refreshPiCatalogs({
        models: this.models,
        credentials: this.credentials,
        providerModelsStore: this.providerModelsStore,
        allowNetwork: false,
      }).then((result) => {
        if (result.aborted || result.errors.size > 0) forget();
      }, forget);
      this.catalogHydration = hydration;
    }
    await this.catalogHydration;
  }

  /** Refresh Pi-owned dynamic catalogs after valid setup or an explicit user action. */
  async refreshBuiltinCatalogs(
    providerIds?: readonly string[],
    force = true,
  ): Promise<ReadonlyMap<string, Error>> {
    await this.ensureBuiltinCatalogs();
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 15_000);
    timeout.unref?.();
    return withBotProviderInventoryMutation(async () => {
      try {
        const result = await refreshPiCatalogs({
          models: this.models,
          credentials: this.credentials,
          providerModelsStore: this.providerModelsStore,
          // Launch revalidation is a stale-only pass over Aiden's cached Pi
          // overlays. Do not invoke Radius' separate gateway discovery on every
          // renderer launch. An explicit force refresh retains Pi's full behavior.
          providerIds:
            providerIds ??
            (force
              ? undefined
              : await staleCatalogProviderIds(
                  this.models.getProviders(),
                  this.providerModelsStore,
                )),
          force,
          signal: controller.signal,
        });
        if (!result.aborted) return result.errors;
        const errors = new Map(result.errors);
        errors.set(providerIds?.[0] ?? "provider catalogs", new Error("Model refresh timed out."));
        return errors;
      } finally {
        clearTimeout(timeout);
      }
    }, invalidateBotRuntimeInventoryAuthority);
  }

  /** Reject stale/hidden Pi selections before an agent run accepts user input. */
  async assertBuiltinModelAvailable(providerId: string, modelId: string): Promise<void> {
    if (providerId === OPENAI_CODEX_PROVIDER_ID) return;
    await this.ensureBuiltinCatalogs();
    const available = await this.models.getAvailable(providerId);
    if (!available.some((model) => model.id === modelId)) {
      throw new Error(
        `Model "${modelId}" is not currently available through Pi's ${this.models.getProvider(providerId)?.name ?? providerId} provider. Refresh its setup or choose another model.`,
      );
    }
  }

  /**
   * A renderer-safe snapshot. `checkAuth` deliberately retains Pi's ambient
   * credential support rather than treating every provider as API-key-only.
   */
  async listBuiltinProviders(): Promise<Provider[]> {
    await this.ensureBuiltinCatalogs();
    const storedCredentials = new Map(
      (await this.credentials.list()).map(
        (credential) => [credential.providerId, credential.type] as const,
      ),
    );
    return Promise.all(
      this.builtinProviders().map(async (provider) => {
        let availableModels: readonly Model<Api>[] | undefined;
        let configured = false;
        try {
          configured = Boolean(await this.models.checkAuth(provider.id));
          if (configured) availableModels = await this.models.getAvailable(provider.id);
        } catch {
          // A corrupted credential is an actionable setup state, not a reason
          // to hide the provider or make the whole settings list fail.
        }
        const record = builtinProviderRecord(provider, availableModels ?? provider.getModels());
        const authMethods = [
          provider.auth.apiKey
            ? {
                type: "api_key" as const,
                label: provider.auth.apiKey.name,
                canLogin: Boolean(provider.auth.apiKey.login),
              }
            : undefined,
          provider.auth.oauth
            ? {
                type: "oauth" as const,
                label: provider.auth.oauth.loginLabel ?? provider.auth.oauth.name,
                canLogin: Boolean(provider.auth.oauth.login),
              }
            : undefined,
        ].filter(
          (method): method is { type: "api_key" | "oauth"; label: string; canLogin: boolean } =>
            method !== undefined,
        );
        return {
          ...record,
          hasKey: configured,
          canLogout: storedCredentials.has(provider.id),
          ...(storedCredentials.has(provider.id)
            ? { credentialType: storedCredentials.get(provider.id) }
            : {}),
          authMethods,
        };
      }),
    );
  }

  /** Route through Models so Pi resolves auth and dispatches its native API. */
  streamSimple: ProviderStreams["streamSimple"] = (model, context, options) =>
    this.models.streamSimple(model, context, options);

  /**
   * Move one-release legacy key records into Pi's credential store; a current
   * Pi credential always wins. Repeated calls share one in-flight migration.
   */
  migrateLegacyApiKeys(options?: { force?: boolean }): Promise<boolean> {
    if (options?.force) {
      this.legacyCredentialMigration = null;
    }
    if (!this.legacyCredentialMigration) {
      this.legacyCredentialMigration = migrateLegacyApiKeysToPi({
        readLegacy: (legacyId) => secrets.getKey(legacyId),
        deleteLegacy: (legacyId) => secrets.deleteKey(legacyId),
        signedOut: async (legacyId) =>
          (await secrets.getKeyStrict(legacySignedOutMarker(legacyId))) !== null,
        hasLegacy: (legacyId) => secrets.hasKey(legacyId),
        credentials: this.credentials,
      })
        .then((outcome) => {
          if (!outcome.complete) {
            this.legacyCredentialMigration = null;
          }
          return outcome.complete;
        })
        .catch((error) => {
          // A transient keychain error must not permanently poison future
          // migration attempts in this process.
          this.legacyCredentialMigration = null;
          throw error;
        });
    }
    return this.legacyCredentialMigration;
  }
}

export const providerRegistry = new ProviderRegistry(
  registerDesktopHarnessProviders(
    registerAidenBuiltinProviders(
      (() => {
        const models = createModels({ credentials: piCredentialStore, modelsStore: piModelsStore });
        for (const provider of builtinProviders()) {
          const compatible = withAidenPiCompatibility(provider);
          models.setProvider(
            provider.id === "radius"
              ? provider
              : withPiRemoteCatalog(compatible, {
                  supportedApis: additionalAidenPiApis(provider.id),
                }),
          );
        }
        return models;
      })(),
    ),
  ),
  piCredentialStore,
);
