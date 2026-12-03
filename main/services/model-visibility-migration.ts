import { ipcMain, logger } from "../platform.js";
import { configStore } from "./config-store.js";
import { listConfiguredProviders } from "./provider-list-main.js";

/** A provider's id and the models it lists now. */
type ListedProvider = { id: string; models: readonly string[] };

/**
 * An earlier "Hide all" hid a provider's future models too. Turn each such
 * rule into the list of models it hides today, so models a provider adds later
 * (a new Gemini release, say) show up in the pickers. Local only: it reads the
 * provider lists Aiden already has and never contacts a provider. Never
 * rejects; a failure is retried next launch.
 */
export async function revealFutureProviderModels(
  listed?: readonly ListedProvider[],
): Promise<void> {
  try {
    if (!(await configStore.hidesFutureModels())) return;
    const providers = listed ?? (await listConfiguredProviders());
    const saved = await configStore.revealFutureProviderModels(
      new Map(providers.map((provider) => [provider.id, [...provider.models]])),
    );
    // Other open windows re-read settings, so their pickers pick up the change.
    if (saved) ipcMain.broadcast("app:config-externally-changed", {});
  } catch (error) {
    logger.debug("model-visibility", "Could not update hidden-model rules; retrying next launch.", {
      errorType: error instanceof Error ? error.name : typeof error,
    });
  }
}

let reveal: Promise<void> | undefined;

/**
 * Runs the migration once a launch, the first time a window lists the
 * providers, from the list that read already made. The main window awaits that
 * read before it reads settings, so it sees the migrated rules without relying
 * on the change broadcast; Pi's SDK is loaded by then, so main's startup graph
 * stays free of it. Later calls return the same settled promise.
 */
export function revealFutureProviderModelsOnce(listed: readonly ListedProvider[]): Promise<void> {
  reveal ??= revealFutureProviderModels(listed);
  return reveal;
}
