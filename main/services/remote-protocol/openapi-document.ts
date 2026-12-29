import {
  AIDEN_REMOTE_OPENAPI_COMPONENTS_BASE,
  AIDEN_REMOTE_OPENAPI_META,
  AIDEN_REMOTE_OPENAPI_PATHS,
} from "./endpoints/index.js";
import { AIDEN_REMOTE_OPENAPI_SCHEMAS } from "./schemas/index.js";

/**
 * Assemble the complete, deterministic Aiden Remote v1 OpenAPI 3.1.0 document
 * from the domain-scoped TypeBox schemas and endpoint definitions.
 */
export function buildAidenRemoteOpenApiDocument(): Record<string, unknown> {
  const raw = {
    ...AIDEN_REMOTE_OPENAPI_META,
    paths: AIDEN_REMOTE_OPENAPI_PATHS,
    components: {
      ...AIDEN_REMOTE_OPENAPI_COMPONENTS_BASE,
      schemas: AIDEN_REMOTE_OPENAPI_SCHEMAS,
    },
  };
  return JSON.parse(
    JSON.stringify(raw, (key, value: unknown) => (key.startsWith("~") ? undefined : value)),
  ) as Record<string, unknown>;
}

/** Deterministic 2-space JSON serialization matching `protocol/aiden-remote/v1/openapi.json`. */
export function serializeAidenRemoteOpenApiDocument(): string {
  return `${JSON.stringify(buildAidenRemoteOpenApiDocument(), null, 2)}\n`;
}
