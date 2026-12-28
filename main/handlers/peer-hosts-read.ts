import { app, createTrustedIpc } from "../platform.js";
import { hasPersistedDataStoreFile } from "../services/data-store.js";
import { PEER_HOSTS_READ_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

const PAIRED_HOSTS_FILE = "paired-hosts.json";

/**
 * Read-only `remote:peersList` handler gated on `paired-hosts.json` so initial
 * paint never wakes `peer-discovery-main.ts` (`bonjour-service`) or keystore access
 * when no peer hosts are paired.
 */
export function registerPeerHostsReadHandlers(): void {
  bindTrustedIpcGroup(PEER_HOSTS_READ_IPC_GROUP, createTrustedIpc(), {
    "remote:peersList": {
      handle: async () => {
        if (!(await hasPersistedDataStoreFile(app.getPath("userData"), PAIRED_HOSTS_FILE))) {
          return [];
        }
        const { getPeerHostRegistry } = await import("../services/peer-host-service-main.js");
        return getPeerHostRegistry().list();
      },
    },
  });
}
