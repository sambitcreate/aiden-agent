import type {
  Api,
  AssistantMessageEventStream,
  Model,
  Provider,
  SimpleStreamOptions,
  TranscriptContext,
} from "@earendil-works/pi-ai";

import { PiEventWriter } from "../acp/pi-events.js";
import { createAcpHarnessProvider } from "../acp/provider.js";
import { createAntigravityDefinition } from "./definition.js";

export const ANTIGRAVITY_DISABLE_FLAG = "AIDEN_DISABLE_ANTIGRAVITY";

/**
 * Antigravity is listed on macOS and Linux unless explicitly disabled. Being
 * listed costs nothing: no download, process or network request happens until
 * the user installs and signs in from Settings.
 */
export function antigravityEnabled(
  environment: Readonly<Record<string, string | undefined>> = process.env,
  platform: NodeJS.Platform = process.platform,
): boolean {
  if (platform !== "darwin" && platform !== "linux") return false;
  const value = environment[ANTIGRAVITY_DISABLE_FLAG]?.trim().toLowerCase();
  return value !== "1" && value !== "true";
}

function forwardLazyAntigravityStream(
  model: Model<Api>,
  context: TranscriptContext,
  options?: SimpleStreamOptions,
): AssistantMessageEventStream {
  const writer = new PiEventWriter(model);
  let receivedAnyEvent = false;
  void import("./index.js")
    .then(async ({ antigravityService }) => {
      const inner = antigravityService().runtime.stream(model, context, options);
      for await (const event of inner) {
        receivedAnyEvent = true;
        writer.stream.push(event);
      }
      writer.stream.end();
    })
    .catch((error: unknown) => {
      if (!receivedAnyEvent) {
        writer.fail(error, options?.signal?.aborted === true);
      } else {
        writer.stream.end();
      }
    });
  return writer.stream;
}

/**
 * Lightweight Provider metadata descriptor registered at provider hydration time;
 * defers importing `./index.js` (and the ACP/MCP/yauzl runtime) until first stream,
 * sign-in, or catalog discovery.
 */
export function antigravityProvider(): Provider<Api> {
  // Static parts (id, label, fallback catalog) need no paths.
  const definition = createAntigravityDefinition({ hasSignIn: async () => false });
  return createAcpHarnessProvider({
    definition,
    stream: (model, context, options) => forwardLazyAntigravityStream(model, context, options),
    signIn: {
      name: "Google account",
      loginLabel: "Sign in with Google",
      signIn: async (interaction) => {
        const { antigravityService } = await import("./index.js");
        return antigravityService().signIn(interaction);
      },
    },
    discoverModels: async (signal) => {
      const { antigravityService } = await import("./index.js");
      return antigravityService().discoverModels(signal);
    },
  });
}
