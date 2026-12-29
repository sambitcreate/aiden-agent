import Ajv2020, { type ValidateFunction } from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import type { TSchema } from "typebox";
import { AIDEN_REMOTE_OPENAPI_SCHEMAS } from "./schemas/index.js";

export const AIDEN_REMOTE_SCHEMA_URN = "urn:aiden:remote:v1" as const;

export interface RemoteAjvOptions {
  readonly schemaId?: string;
  readonly schemas?: Record<string, unknown>;
}

/**
 * Shared Ajv 2020-12 factory used by both host parsers and peer response
 * validators. Registers `ajv-formats` and optionally mounts a schema registry
 * under `#/components/schemas/*` so `$ref` links resolve identically everywhere.
 */
export function createRemoteAjv(options: RemoteAjvOptions = {}): Ajv2020 {
  const ajv = new Ajv2020({
    strict: false,
    allErrors: false,
    validateFormats: true,
  });
  addFormats(ajv);
  if (options.schemas) {
    ajv.addSchema({
      $id: options.schemaId ?? AIDEN_REMOTE_SCHEMA_URN,
      components: {
        schemas: options.schemas,
      },
    });
  }
  return ajv;
}

const standaloneAjvCache: { instance: Ajv2020 | null } = { instance: null };

export function getStandaloneRemoteAjv(): Ajv2020 {
  standaloneAjvCache.instance ??= createRemoteAjv();
  return standaloneAjvCache.instance;
}

let hostAjvInstance: Ajv2020 | null = null;
const hostComponentValidators = new Map<string, ValidateFunction>();

/**
 * Lazily compile and cache an Ajv 2020-12 validator for a named TypeBox
 * component schema from `AIDEN_REMOTE_OPENAPI_SCHEMAS`.
 */
export function getHostComponentValidator(schemaName: string): ValidateFunction {
  const cached = hostComponentValidators.get(schemaName);
  if (cached) return cached;
  hostAjvInstance ??= createRemoteAjv({
    schemaId: AIDEN_REMOTE_SCHEMA_URN,
    schemas: AIDEN_REMOTE_OPENAPI_SCHEMAS,
  });
  const compiled = hostAjvInstance.compile({
    $ref: `${AIDEN_REMOTE_SCHEMA_URN}#/components/schemas/${schemaName}`,
  });
  hostComponentValidators.set(schemaName, compiled);
  return compiled;
}

/** Validate a wire value against a named TypeBox component schema via Ajv 2020-12. */
export function assertHostComponentSchema<T = unknown>(
  schemaName: string,
  value: unknown,
  label: string,
): T {
  const validate = getHostComponentValidator(schemaName);
  if (!validate(value)) {
    const first = validate.errors?.[0];
    const field =
      first?.instancePath?.replace(/^\//u, "").replace(/\//gu, ".") ||
      (first?.params && "missingProperty" in first.params
        ? String(first.params.missingProperty)
        : first?.params && "additionalProperty" in first.params
          ? String(first.params.additionalProperty)
          : "");
    const detail = [field, first?.message].filter(Boolean).join(" ");
    throw new Error(
      detail ? `${label} ${detail}.` : `${label} does not match ${schemaName} contract.`,
    );
  }
  return value as T;
}

/**
 * Lazily compiles a standalone TypeBox schema with the shared Ajv 2020-12
 * factory. Defers Ajv instantiation and compilation until the first call so
 * module import never compiles schemas eagerly.
 */
export function createLazySchemaValidator<T = unknown>(
  getSchema: () => TSchema,
): (value: unknown) => value is T {
  let compiled: ValidateFunction<T> | null = null;
  return (value: unknown): value is T => {
    compiled ??= getStandaloneRemoteAjv().compile<T>(getSchema());
    return Boolean(compiled(value));
  };
}

export function assertValidSchemaValue<T>(
  validate: (value: unknown) => value is T,
  value: unknown,
  label: string,
): T {
  if (!validate(value)) {
    throw new Error(`${label} failed schema validation.`);
  }
  return value;
}
