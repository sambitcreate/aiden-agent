/**
 * Loads the lazy handler groups whose registrars plug hosts into Remote Access
 * (the devices group registers the Simulator share host). Both the startup
 * restore and a runtime `remote:setEnabled(true)` call this before Remote
 * listens, so paired devices see `/simulators` either way.
 */
export async function loadRemoteCompanionHandlerGroups(
  groups: Iterable<{ readonly name: string; readonly load: () => Promise<unknown> }>,
  options: { devicesEnabled: boolean },
): Promise<void> {
  if (!options.devicesEnabled) return;
  for (const group of groups) {
    if (group.name === "devices") await group.load();
  }
}
