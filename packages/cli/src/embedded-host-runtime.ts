import { X509Certificate } from "node:crypto";
import { isAbsolute, join } from "node:path";
import { SettingsManager } from "@earendil-works/pi-coding-agent";
import type { AuthType } from "@earendil-works/pi-ai";
import type { ProviderAuthOwner } from "../../../main/services/provider-auth-flow-core.js";
import { AIDEN_REMOTE_BASE_PATH, AIDEN_REMOTE_LEGACY_CAPABILITIES, AIDEN_REMOTE_PROGRESS_CAPABILITIES, AIDEN_REMOTE_HOST_CAPABILITIES } from "../../../main/services/aiden-remote-protocol.js";
import { loadOrCreateAidenRemoteTlsIdentity } from "../../../main/services/aiden-remote-tls-identity.js";
import { ensurePrivateDirectory } from "../../../main/services/private-storage.js";
import { createCliAuthCoordinator } from "./auth.ts";
import { createCliModelRuntime } from "./providers.ts";
import { serve, type CliRemote } from "./serve.ts";
import { workspaceCommand } from "./workspaces.ts";
import { createEmbeddedChannel, EMBEDDED_PROTOCOL_VERSION, type EmbeddedRequest } from "./embedded-host-protocol.ts";
import { createEmbeddedSetup } from "./embedded-setup.ts";

/** Embedded Rune host lifecycle; no CLI dispatcher or public pairing surface. */
export async function runEmbeddedHost() {
  const agentDir = process.env.AIDEN_CODING_AGENT_DIR;
  if (!agentDir || !isAbsolute(agentDir)) throw new Error("Private profile required.");
  ensurePrivateDirectory(agentDir, "reject");
  // Project-local config/resources must not be inherited from the launch directory.
  process.chdir(agentDir);
  const controller = new AbortController();
  let invalidated = false, remote: CliRemote | undefined, deviceId: string | undefined;
  const invalidationListeners = new Set<() => void>();
  const stop = () => { if (invalidated) return; invalidated = true; for (const listener of invalidationListeners) listener(); controller.abort(); };
  const runtime = await createCliModelRuntime(agentDir);
  const settings = SettingsManager.create(agentDir, agentDir);
  const auth = createCliAuthCoordinator(runtime, async (url) => { channel.send({ type: "open_url", url }); }, () => settings.getOrCreateDeviceId());
  const owner: ProviderAuthOwner = { id: 1, documentId: "rune-private-parent", isDestroyed: () => invalidated,
    onInvalidated(listener) { invalidationListeners.add(listener); return () => { invalidationListeners.delete(listener); }; },
    send(channelName, value) { channel.send({ type: "auth", channel: channelName, value }); },
  };
  const setup = createEmbeddedSetup({ agentDir, isCurrent: () => !invalidated });
  const text = (value: unknown, max = 8_192): string => { if (typeof value !== "string" || !value || value.length > max) throw new Error(); return value; };
  const authRequest = (params: Record<string, unknown>) => {
    const authType = text(params.authType);
    if (authType !== "api_key" && authType !== "oauth") throw new Error();
    return { flowId: text(params.flowId, 80), providerId: text(params.providerId, 256), authType: authType as AuthType };
  };
  const dispatch = async ({ method, params }: EmbeddedRequest) => {
    if (invalidated || !remote) throw new Error();
    switch (method) {
      case "onboarding.get": return setup.get(params);
      case "onboarding.saveProfile": return setup.saveProfile(params);
      case "onboarding.setStep": return setup.setStep(params);
      case "onboarding.finish": return setup.finish(params);
      case "status": {
        const credentials = await runtime.listCredentials();
        return { providers: runtime.getProviders().map((provider) => ({ id: provider.id, name: provider.name,
          authTypes: [...(provider.auth.apiKey ? ["api_key"] : []), ...(provider.auth.oauth ? ["oauth"] : [])],
          configured: credentials.some((credential) => credential.providerId === provider.id),
        })), workspaces: await workspaceCommand(agentDir, ["list"], remote.workspaces.application) };
      }
      case "workspace.add": return workspaceCommand(agentDir, ["add", text(params.path, 32_768)], remote.workspaces.application);
      case "workspace.scratch": return workspaceCommand(agentDir, ["scratch"], remote.workspaces.application);
      case "auth.start": return auth.start(owner, authRequest(params));
      case "auth.respond": return auth.respond(owner, { ...authRequest(params), promptId: text(params.promptId, 256), value: text(params.value) });
      case "auth.cancel": return auth.cancel(owner, authRequest(params));
      case "shutdown": { setImmediate(stop); return { stopping: true }; }
      default: throw new Error();
    }
  };
  const channel = createEmbeddedChannel(process.stdin, process.stdout, dispatch, stop);
  const onSignal = () => stop();
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, onSignal);
  try {
    await serve(agentDir, controller.signal, { remote: true, loopbackOnly: true, privateChannel: true, recoverPrivatePortCollision: true,
      async onReady(value) {
        remote = value;
        if (!remote || invalidated) throw new Error();
        const issued = await remote.state.issueDevice({ name: "Rune private session", type: "mac", clientVersion: "0.2.0",
          capabilities: [...AIDEN_REMOTE_LEGACY_CAPABILITIES, ...AIDEN_REMOTE_PROGRESS_CAPABILITIES, ...AIDEN_REMOTE_HOST_CAPABILITIES], acceptsProgressCapabilities: true,
          authorizeCommit: () => !invalidated });
        deviceId = issued.device.id;
        const snapshot = await remote.state.snapshot();
        const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory: join(agentDir, "remote-tls"), hostnames: ["localhost"], opensslPath: process.platform === "darwin" ? "/usr/bin/openssl" : "openssl" });
        if (invalidated) throw new Error();
        channel.send({ type: "ready", protocolVersion: EMBEDDED_PROTOCOL_VERSION, credential: issued.credential,
          connection: { endpoint: `https://127.0.0.1:${snapshot.lanPort}${AIDEN_REMOTE_BASE_PATH}`, instanceId: snapshot.instanceId, deviceId, displayName: snapshot.displayName,
            serverSpkiSha256: identity.serverSpkiSha256, trust: { mode: "private-ca", caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64") }, capabilities: issued.device.capabilities } });
      },
    });
  } finally {
    stop();
    await auth.shutdown();
    if (remote && deviceId) await remote.state.revokeDevice(deviceId);
    await settings.flush();
    for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.off(signal, onSignal);
    channel.dispose();
    process.stdin.pause();
  }
}
