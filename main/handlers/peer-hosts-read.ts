import { app, ipcMain } from "../platform.js";
import { hasPersistedDataStoreFile } from "../services/data-store.js";

const PAIRED_HOSTS_FILE = "paired-hosts.json";

/**
 * Read-only `remote:peersList` handler gated on `paired-hosts.json` so initial
 * paint never wakes `peer-discovery-main.ts` (`bonjour-service`) or keystore access
 * when no peer hosts are paired.
 */
export function registerPeerHostsReadHandlers(): void {
  ipcMain.handle("remote:peersList", async () => {
    if (!(await hasPersistedDataStoreFile(app.getPath("userData"), PAIRED_HOSTS_FILE))) {
      return [];
    }
    const { getPeerHostRegistry } = await import("../services/peer-host-service-main.js");
    return getPeerHostRegistry().list();
  });
}
