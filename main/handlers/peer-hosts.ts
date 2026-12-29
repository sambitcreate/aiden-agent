import { registerPeerProjectCloneHandlers } from "./peer-project-clone.js";
import { createPeerProjectSource } from "../services/peer-project-source.js";
import { configStore } from "../services/config-store.js";
import { hostIdentifier } from "../../renderer/shared/peer-host.js";
import { registerPeerIntentHandlers } from "./peer-intents.js";
import { getPeerIntentStore } from "../services/peer-intent-store-main.js";
import { createTrustedIpc } from "../platform.js";
import { bindTrustedIpcGroup, collectHandlersForGroup } from "./define-ipc-group.js";
import { PEER_HOST_IPC_GROUP } from "./feature-lazy-groups.js";
import { getPeerDiscovery } from "../services/peer-discovery-main.js";
import { getPeerHostManager } from "../services/peer-host-manager-main.js";
import { getPeerHostRegistry } from "../services/peer-host-service-main.js";
import { parsePeerPairing, peerText } from "../services/peer-pairing.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { registerPeerHostLiveHandlers } from "./peer-host-live.js";
import { registerPeerPairingHandlers } from "./peer-pairing.js";

export function registerPeerHostHandlers(): void {
  bindTrustedIpcGroup(
    PEER_HOST_IPC_GROUP,
    createTrustedIpc(),
    collectHandlersForGroup<
      typeof PEER_HOST_IPC_GROUP extends { readonly _endpoints?: infer E } ? NonNullable<E> : never,
      Electron.IpcMainInvokeEvent
    >(PEER_HOST_IPC_GROUP, (handle) => {
      registerPeerProjectCloneHandlers<Electron.IpcMainInvokeEvent>({
        handle,
        owner: (event) => {
          const owner = rendererDocumentOwner(
            event,
            () => new Error("Project transfer requires an active application document."),
          );
          return {
            key: `${owner.id}:${owner.documentId}`,
            isDestroyed: owner.isDestroyed,
            onInvalidated: owner.onInvalidated,
          };
        },
        source: createPeerProjectSource({ getWorkspace: (id) => configStore.getWorkspace(id) }),
        hosts: () => getPeerHostRegistry().list(),
        manager: getPeerHostManager,
      });
      registerPeerIntentHandlers<Electron.IpcMainInvokeEvent>({
        handle,
        active: (event) => {
          const owner = rendererDocumentOwner(
            event,
            () => new Error("Saved requests require an active application document."),
          );
          if (owner.isDestroyed()) throw new Error("The application document changed.");
        },
        store: getPeerIntentStore,
      });
      const requireActive = (event: Electron.IpcMainInvokeEvent) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Connection actions require an active application document."),
        );
        if (owner.isDestroyed()) throw new Error("The application document changed.");
      };
      handle("remote:peerRouteRemove", (event, hostId: unknown, routeId: unknown) => {
        requireActive(event);
        return getPeerHostRegistry().removeRoute(hostIdentifier(hostId), hostIdentifier(routeId));
      });
      handle("remote:peerRoutesRestore", (event, hostId: unknown) => {
        requireActive(event);
        return getPeerHostRegistry().restoreRoutes(hostIdentifier(hostId));
      });
      handle("remote:peersPair", async (event, payload: unknown) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Pairing requires an active application document."),
        );
        const pairing = parsePeerPairing(peerText(payload, 8192));
        if (owner.isDestroyed()) throw new Error("The application document changed.");
        const controller = new AbortController();
        const detach = owner.onInvalidated(() => controller.abort());
        try {
          return await getPeerHostRegistry().pair(pairing, controller.signal);
        } finally {
          detach();
        }
      });
      registerPeerHostLiveHandlers<Electron.IpcMainInvokeEvent>({
        handle,
        owner: (event) => {
          const owner = rendererDocumentOwner(
            event,
            () => new Error("Device actions require an active application document."),
          );
          return {
            key: `${owner.id}:${owner.documentId}`,
            isDestroyed: owner.isDestroyed,
            onInvalidated: owner.onInvalidated,
          };
        },
        manager: getPeerHostManager,
        intents: getPeerIntentStore,
      });
      registerPeerPairingHandlers<Electron.IpcMainInvokeEvent>({
        handle,
        owner: (event) => {
          const owner = rendererDocumentOwner(
            event,
            () => new Error("Pairing requires an active application document."),
          );
          return {
            key: `${owner.id}:${owner.documentId}`,
            isDestroyed: owner.isDestroyed,
            onInvalidated: owner.onInvalidated,
            send: owner.send,
          };
        },
        discovery: getPeerDiscovery,
        registry: getPeerHostRegistry,
        reconnectRepaired: (hostId) => getPeerHostManager().reconnect(hostId, { repaired: true }),
      });
    }),
  );
}
