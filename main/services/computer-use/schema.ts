import { Type, type Static } from "typebox";

const Action = Type.Union([
  Type.Literal("capture"),
  Type.Literal("click"),
  Type.Literal("double_click"),
  Type.Literal("right_click"),
  Type.Literal("middle_click"),
  Type.Literal("drag"),
  Type.Literal("scroll"),
  Type.Literal("type"),
  Type.Literal("key"),
  Type.Literal("set_value"),
  Type.Literal("wait"),
  Type.Literal("list_apps"),
  Type.Literal("list_windows"),
  Type.Literal("focus_app"),
  Type.Literal("verify"),
  Type.Literal("menu"),
  Type.Literal("set_window_frame"),
]);
// Some OpenAI-compatible providers reject draft-07 tuple schemas because their
// `items` value is an array. Keep tuple typing for Aiden while publishing the
// equivalent homogeneous, fixed-length schema those providers accept.
const Coordinate = Type.Unsafe<[number, number]>(
  Type.Array(Type.Number({ minimum: 0 }), { minItems: 2, maxItems: 2 }),
);
const Modifier = Type.Union([
  Type.Literal("cmd"),
  Type.Literal("command"),
  Type.Literal("shift"),
  Type.Literal("option"),
  Type.Literal("alt"),
  Type.Literal("ctrl"),
  Type.Literal("control"),
  Type.Literal("fn"),
  Type.Literal("win"),
  Type.Literal("windows"),
  Type.Literal("super"),
  Type.Literal("meta"),
]);

/** One verify_state predicate: exactly one of element or window (cua-driver 0.84.1). */
const VerifyPredicate = Type.Object(
  {
    element: Type.Optional(
      Type.Object(
        {
          role: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
          label_contains: Type.Optional(Type.String({ minLength: 1, maxLength: 256 })),
          value_equals: Type.Optional(Type.String({ maxLength: 1_000 })),
          enabled: Type.Optional(Type.Boolean()),
          selected: Type.Optional(Type.Boolean()),
        },
        {
          additionalProperties: false,
          description:
            "A trusted accessibility element matching role and/or label_contains exists, optionally with this value/enabled/selected state. Absence cannot be proven.",
        },
      ),
    ),
    window: Type.Optional(
      Type.Object(
        {
          exists: Type.Optional(Type.Boolean()),
          bounds: Type.Optional(
            Type.Object(
              {
                x: Type.Number(),
                y: Type.Number(),
                width: Type.Number({ exclusiveMinimum: 0 }),
                height: Type.Number({ exclusiveMinimum: 0 }),
                tolerance_px: Type.Optional(Type.Number({ minimum: 0, maximum: 100 })),
              },
              { additionalProperties: false },
            ),
          ),
        },
        { additionalProperties: false },
      ),
    ),
  },
  { additionalProperties: false },
);

/**
 * Hermes-compatible public surface over Aiden's pinned cua-driver contract.
 * Action-specific combinations are checked again in safety.ts before approval.
 */
export const ComputerUseParameters = Type.Object(
  {
    action: Action,
    mode: Type.Optional(
      Type.Union([Type.Literal("som"), Type.Literal("vision"), Type.Literal("ax")], {
        description:
          "Capture mode. som returns a screenshot plus zero-based indexed AX elements, vision returns pixels only, and ax returns the accessibility data without a screenshot.",
      }),
    ),
    app: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
        description:
          "App name or bundle id for capture, focus_app, or list_windows filtering, or screen/desktop for a desktop capture. Capture otherwise requires exact pid and window_id together.",
      }),
    ),
    pid: Type.Optional(
      Type.Integer({
        minimum: 1,
        maximum: 2_147_483_647,
        description:
          "Process id for capture (with window_id) or list_windows filtering. Other actions target the last captured window automatically.",
      }),
    ),
    window_id: Type.Optional(
      Type.Integer({
        minimum: 1,
        description:
          "Window id for capture (with pid). Other actions target the last captured window automatically.",
      }),
    ),
    max_elements: Type.Optional(Type.Integer({ minimum: 1, maximum: 1000, default: 100 })),
    query: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
        description:
          'Capture only (som or ax, never vision): case-insensitive substring filter ("a|b" for alternatives) to narrow a large accessibility tree.',
      }),
    ),
    max_depth: Type.Optional(
      Type.Integer({
        minimum: 1,
        maximum: 64,
        description:
          "Capture only (som or ax, never vision): cap on accessibility tree walk depth (1-64).",
      }),
    ),
    max_image_dimension: Type.Optional(
      Type.Integer({
        minimum: 256,
        maximum: 4096,
        description: "Capture only: cap the screenshot's long edge in pixels for a cheaper image.",
      }),
    ),
    changes_only: Type.Optional(
      Type.Boolean({
        description:
          "Capture only (som or ax, never vision): the cheap verification read. Re-reads the same window and returns just the accessibility rows added, changed or removed since its previous capture, or no_change, without a screenshot. It never carries or keeps element numbers, even after no_change: take a full capture before acting by number. Falls back to a full capture when there is no previous capture of that window.",
      }),
    ),
    element: Type.Optional(
      Type.Integer({
        minimum: 0,
        description: "Zero-based element_index from the latest capture of the active window.",
      }),
    ),
    coordinate: Type.Optional(
      Type.Unsafe<[number, number]>(
        Type.Array(Type.Number({ minimum: 0 }), {
          minItems: 2,
          maxItems: 2,
          description:
            "Zero-based [x, y] pixel coordinates inside the latest screenshot of the active window (0..width, 0..height), not global screen points.",
        }),
      ),
    ),
    button: Type.Optional(
      Type.Union([Type.Literal("left"), Type.Literal("right"), Type.Literal("middle")]),
    ),
    modifiers: Type.Optional(Type.Array(Modifier, { maxItems: 4, uniqueItems: true })),
    from_element: Type.Optional(Type.Integer({ minimum: 0 })),
    to_element: Type.Optional(Type.Integer({ minimum: 0 })),
    from_coordinate: Type.Optional(Coordinate),
    to_coordinate: Type.Optional(Coordinate),
    direction: Type.Optional(
      Type.Union([
        Type.Literal("up"),
        Type.Literal("down"),
        Type.Literal("left"),
        Type.Literal("right"),
      ]),
    ),
    amount: Type.Optional(Type.Integer({ minimum: 1, maximum: 50, default: 3 })),
    value: Type.Optional(Type.String({ maxLength: 4_000 })),
    text: Type.Optional(
      Type.String({
        maxLength: 4_000,
        description:
          "type only: text to insert. It can never contain line breaks or tabs; send Return or Tab with the key action as its own step.",
      }),
    ),
    keys: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
        description:
          'key only: one key with optional modifiers joined by "+", e.g. "return", "tab" or "cmd+s".',
      }),
    ),
    repeat: Type.Optional(
      Type.Integer({
        minimum: 1,
        maximum: 20,
        default: 1,
        description: "key only: number of times to press the key chord (1-20, default 1).",
      }),
    ),
    running_only: Type.Optional(
      Type.Boolean({
        description:
          "list_apps only: when true, return only currently running apps instead of all installed apps.",
      }),
    ),
    on_screen_only: Type.Optional(
      Type.Boolean({
        description:
          "list_windows only: when true, return only currently visible on-screen windows.",
      }),
    ),
    seconds: Type.Optional(Type.Number({ minimum: 0, maximum: 30, default: 1 })),
    raise_window: Type.Optional(
      Type.Boolean({
        description: "For focus_app only. Visibly bring the selected window to the front.",
      }),
    ),
    delivery_mode: Type.Optional(
      Type.Union([Type.Literal("background"), Type.Literal("foreground")], {
        description:
          "Background is non-intrusive and the default. Foreground may visibly change focus. Clicks with modifiers are foreground-only on macOS and default to it. drag runs in the background first; retry it with foreground only after a foreground_required error, or after drag_released once a fresh capture shows nothing changed, never after any other refusal.",
      }),
    ),
    bring_to_front: Type.Optional(
      Type.Boolean({
        description:
          "With foreground delivery, keep the target frontmost by explicitly activating it before the action.",
      }),
    ),
    capture_after: Type.Optional(
      Type.Boolean({
        description: "Capture the exact target again after a successful action.",
      }),
    ),
    expect: Type.Optional(
      Type.Array(VerifyPredicate, {
        minItems: 1,
        maxItems: 8,
        description:
          "verify only: one to eight predicates, all of which must hold on the active window.",
      }),
    ),
    stable_samples: Type.Optional(Type.Integer({ minimum: 1, maximum: 5 })),
    timeout_ms: Type.Optional(
      Type.Integer({
        minimum: 0,
        maximum: 10_000,
        description: "verify only: bounded wait.",
      }),
    ),
    include_screenshot: Type.Optional(
      Type.Boolean({
        description: "verify only: also return the final screenshot.",
      }),
    ),
    menu_path: Type.Optional(
      Type.Array(Type.String({ minLength: 1, maxLength: 200 }), {
        minItems: 1,
        maxItems: 16,
        description: 'menu only: menu-bar path for the active app, e.g. ["File", "Save As…"].',
      }),
    ),
    x: Type.Optional(Type.Integer({ minimum: -100_000, maximum: 100_000 })),
    y: Type.Optional(Type.Integer({ minimum: -100_000, maximum: 100_000 })),
    width: Type.Optional(Type.Integer({ minimum: 1, maximum: 100_000 })),
    height: Type.Optional(Type.Integer({ minimum: 1, maximum: 100_000 })),
  },
  { additionalProperties: false },
);

export type ComputerUseArgs = Static<typeof ComputerUseParameters>;
export type ComputerUseAction = ComputerUseArgs["action"];
export type ComputerUseMode = NonNullable<ComputerUseArgs["mode"]>;
