import { Type, type TProperties, type TSchema } from "typebox";

export type OpenApiSchemaOptions = Record<string, unknown>;

/** Reference a named component schema under `#/components/schemas/<name>`. */
export function SchemaRef(name: string, options?: OpenApiSchemaOptions): TSchema {
  return options
    ? ({ $ref: `#/components/schemas/${name}`, ...options } as unknown as TSchema)
    : Type.Ref(`#/components/schemas/${name}`);
}

/** Closed JSON object (`additionalProperties: false`) matching Aiden's exact-key wire invariant. */
export function ExactObject<T extends TProperties>(properties: T, options?: OpenApiSchemaOptions) {
  return Type.Object(properties, {
    additionalProperties: false,
    ...options,
  });
}

/** Bounded UTF-16 / Unicode codepoint string with optional `x-aiden-*` OpenAPI extensions. */
export function BoundedString(
  maxLength: number,
  options?: OpenApiSchemaOptions & { minLength?: number; pattern?: string; format?: string },
) {
  return Type.String({
    minLength: 1,
    maxLength,
    ...options,
  });
}

/** Strict RFC 3339 date-time wire string. */
export function Rfc3339DateTime(options?: OpenApiSchemaOptions) {
  return Type.String({
    format: "date-time",
    ...options,
  });
}

/** String enum emitting OpenAPI 3.1 `type: "string"` with `enum: [...]`. */
export function StringEnum<const T extends readonly [string, ...string[]]>(
  values: T,
  options?: OpenApiSchemaOptions,
) {
  return Type.Unsafe<T[number]>({
    type: "string",
    enum: [...values],
    ...options,
  });
}

/** Nullable OpenAPI 3.1 type (`type: [T, "null"]` or `anyOf: [schema, { type: "null" }]`). */
export function Nullable<T extends TSchema>(schema: T, options?: OpenApiSchemaOptions) {
  return Type.Union([schema, Type.Null()], options);
}

/** Nullable string (`{ type: ["string", "null"], ... }`). */
export function NullableString(options?: OpenApiSchemaOptions) {
  return Type.Unsafe<string | null>({
    type: ["string", "null"],
    ...options,
  });
}

/** Bounded integer range. */
export function IntegerRange(minimum: number, maximum?: number, options?: OpenApiSchemaOptions) {
  return Type.Integer({
    minimum,
    ...(maximum !== undefined ? { maximum } : {}),
    ...options,
  });
}

/** Non-negative safe JSON integer (`0 .. Number.MAX_SAFE_INTEGER`). */
export function SafeNonNegativeInt(options?: OpenApiSchemaOptions) {
  return Type.Integer({
    minimum: 0,
    maximum: Number.MAX_SAFE_INTEGER,
    ...options,
  });
}

/** Strict JSON Schema wrapper preserving arbitrary OpenAPI 3.1 / JSON Schema 2020-12 keywords. */
export function RawSchema<T = unknown>(schema: Record<string, unknown>) {
  return Type.Unsafe<T>(schema);
}
