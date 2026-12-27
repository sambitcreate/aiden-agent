/**
 * The macOS tools/list surface of cua-driver-rs-v0.84.1 for the tools Aiden's
 * broker allowlists, plus representative upstream-only batch, script, guide,
 * browser, cursor, and virtual-display tools the broker filters out
 * (`UNFORWARDED_TOOLS`), the driver's argument boundary and result shapes.
 * Shared by the stdio fake driver and the in-memory test sessions so both
 * reject exactly what the pinned driver rejects. Hand-maintained from the
 * upstream sources below; there is no generator.
 *
 * Sources (all at tag cua-driver-rs-v0.84.1, libs/cua-driver/):
 * - input schemas: rust/crates/platform-macos/src/tools/*.rs `def()` (and
 *   cua-driver-core/src/window_state_view.rs::schema_properties for the
 *   get_window_state view options), with the advertised `session` (closed
 *   schemas), `post_action_wait` (macOS action tools), `ui_tree_revision`
 *   (action tools), and typed `target` added by
 *   cua-driver-core/src/tool.rs::advertised_runtime_input_schema; contract
 *   tools (verify_state, invoke_menu, set_window_frame, sessions) and the
 *   `target` field from contract/manifest.json; run_steps from
 *   cua-driver-core/src/batch_tools.rs, run_script from
 *   cua-driver-core/src/script_tool.rs, get_guide from
 *   cua-driver-core/src/guide.rs, browser_select and browser_motion_policy
 *   from cua-driver-core/src/browser/tools.rs, agent_display from
 *   platform-macos/src/tools/agent_display.rs, and set_agent_cursor_badge from
 *   contract/manifest.json. Descriptions are omitted.
 * - capabilities: the manifest's per-tool capabilities, else
 *   cua-driver-core/src/tool.rs::default_capabilities_for, plus the
 *   schema-derived `input.delivery_mode` and `input.scroll.coordinates`.
 * - unknown arguments: tool.rs::unknown_argument -> protected_refusal
 *   `{status:"refused", refusal:{code:"invalid_arguments"}}`.
 * - action results: cua-driver-contract/src/outputs.rs::ActionResult (with
 *   optional `committed`, `fast_path`, `hint`, and `next_call`).
 * - stale tokens / missing screenshot: cua-driver-core/src/snapshot_store.rs.
 */

const string = { type: "string" };
const integer = { type: "integer" };
const number = { type: "number" };
const boolean = { type: "boolean" };
const stringArray = { type: "array", items: string };
const deliveryMode = { type: "string", enum: ["background", "foreground"] };
const postActionWait = { type: "string", enum: ["default", "none"] };
const uiTreeRevision = { type: "integer", minimum: 0 };
const scope = { type: "string", enum: ["window", "desktop"] };
const scopeDefaultWindow = { ...scope, default: "window" };
const button = { type: "string", enum: ["left", "right", "middle"] };
const elementTokenSchema = { type: "string", pattern: "^s[0-9a-f]{8}:[0-9]+$" };
// 0.35 flattened the tagged union into one open object; the driver still
// enforces the window/desktop shapes at dispatch (`action_target.rs`).
const actionTarget = {
  type: "object",
  additionalProperties: true,
  properties: {
    kind: { type: "string", enum: ["window", "desktop"] },
    pid: { type: "integer", minimum: 0 },
    window_id: { type: "integer", minimum: 0 },
    display_id: { type: "string" },
  },
  required: ["kind"],
};

/** One verify_state predicate (`contract/manifest.json`, `expectation.rs`). */
const verifyPredicate = {
  type: "object",
  additionalProperties: false,
  properties: {
    element: {
      type: "object",
      additionalProperties: false,
      properties: {
        enabled: boolean,
        exists: boolean,
        selected: boolean,
        selector: {
          type: "object",
          additionalProperties: false,
          properties: {
            label_contains: { type: "string", minLength: 1 },
            role: { type: "string", minLength: 1 },
          },
          required: [],
        },
        value_equals: string,
      },
      required: ["selector"],
    },
    window: {
      type: "object",
      additionalProperties: false,
      properties: {
        bounds: {
          type: "object",
          additionalProperties: false,
          properties: {
            height: number,
            tolerance_px: { type: "number", minimum: 0, maximum: 100 },
            width: number,
            x: number,
            y: number,
          },
          required: ["x", "y", "width", "height"],
        },
        exists: boolean,
      },
      required: [],
    },
  },
  required: [],
};

function closed(properties, required = []) {
  return {
    type: "object",
    properties: { session: string, ...properties },
    required,
    additionalProperties: false,
  };
}

function open(properties, required = []) {
  return { type: "object", properties, required, additionalProperties: true };
}

const READ_ONLY = new Set([
  "health_report",
  "list_apps",
  "list_windows",
  "get_window_state",
  "verify_state",
]);

export const ACTION_RESULT_TOOLS = new Set([
  "click",
  "double_click",
  "right_click",
  "drag",
  "scroll",
  "type_text",
  "press_key",
  "hotkey",
  "set_value",
  "invoke_menu",
  "set_window_frame",
]);

export const TOOL_DEFINITIONS = {
  start_session: {
    inputSchema: closed({
      cursor_badge: {
        type: "object",
        additionalProperties: false,
        properties: { show_session_label: boolean },
        required: [],
      },
      cursor_motion: {
        type: "object",
        additionalProperties: false,
        properties: {
          arc_flow: number,
          arc_size: number,
          dwell_after_click_ms: number,
          effects: {
            type: "object",
            additionalProperties: false,
            properties: Object.fromEntries(
              ["glow", "magnet", "ripple", "squish", "trail"].map((effect) => [
                effect,
                { type: "string", enum: ["on", "off", "default"] },
              ]),
            ),
            required: [],
          },
          end_handle: number,
          glide_duration_ms: number,
          idle_hide_ms: number,
          spring: number,
          start_handle: number,
          style: {
            type: "string",
            enum: [
              "signature_arc",
              "spring_settle",
              "magnetic",
              "comet_swoop",
              "adaptive",
              "classic",
            ],
          },
          timing: {
            type: "string",
            enum: ["native", "fitts", "fixed", "relaxed", "steady", "calm", "deliberate"],
          },
          turn_radius: number,
        },
        required: [],
      },
      cursor_theme: {
        type: "object",
        additionalProperties: true,
        properties: {
          reduced_motion: { type: "string", enum: ["auto", "on", "off"], default: "auto" },
          theme_id: string,
        },
        required: ["theme_id"],
      },
    }),
    capabilities: ["session.lifecycle.start"],
  },
  end_session: {
    inputSchema: open({ session: string }),
    capabilities: ["session.lifecycle.end"],
  },
  health_report: {
    inputSchema: closed({ include: stringArray, skip: stringArray }),
    capabilities: [],
  },
  check_permissions: {
    inputSchema: closed({
      prompt: { type: "boolean", default: false },
      probe_direct_capture: boolean,
    }),
    capabilities: [
      "system.permissions.tcc",
      "system.permissions.tcc.accessibility",
      "system.permissions.tcc.screen_recording",
    ],
  },
  list_apps: { inputSchema: closed({}), capabilities: ["app.list"] },
  list_windows: {
    inputSchema: closed({ pid: integer, app: string, on_screen_only: boolean }),
    capabilities: ["window.list"],
  },
  get_window_state: {
    inputSchema: closed(
      {
        pid: integer,
        window_id: integer,
        query: string,
        include_accessibility_tree: boolean,
        include_screenshot: boolean,
        screenshot_out_file: string,
        screenshot_format: { type: "string", enum: ["png", "jpeg"] },
        screenshot_quality: { type: "integer", minimum: 1, maximum: 95 },
        max_elements: { type: "integer", minimum: 1 },
        max_depth: { type: "integer", minimum: 1 },
        timeout_ms: { type: "integer", minimum: 100, maximum: 120_000, default: 1_000 },
        max_image_dimension: { type: "integer", minimum: 0 },
        // window_state_view.rs: the lean-read view options.
        tree_format: { type: "string", enum: ["markdown", "elements", "both"] },
        since: string,
        verbose: boolean,
        full_output: boolean,
        display_only: boolean,
      },
      ["pid", "window_id"],
    ),
    capabilities: [
      "accessibility.window_state",
      "accessibility.tree",
      "accessibility.tree.structured",
      "accessibility.tree.bounded",
      "accessibility.element_tokens",
      "screen.capture",
      "screen.capture.window",
    ],
  },
  verify_state: {
    inputSchema: closed(
      {
        pid: { type: "integer", minimum: 1 },
        window_id: integer,
        expect: { type: "array", minItems: 1, maxItems: 8, items: verifyPredicate },
        include_screenshot: boolean,
        stable_samples: { type: "integer", minimum: 1, maximum: 5, default: 2 },
        timeout_ms: { type: "integer", minimum: 0, maximum: 10_000, default: 5_000 },
      },
      ["pid", "window_id", "expect"],
    ),
    capabilities: [
      "state.verify",
      "state.verify.window",
      "state.verify.element",
      "state.observe.visual_evidence",
    ],
  },
  bring_to_front: {
    inputSchema: closed({ pid: integer, window_id: integer }, ["pid"]),
    capabilities: ["window.activate"],
  },
  click: {
    inputSchema: closed({
      pid: integer,
      window_id: integer,
      element_token: elementTokenSchema,
      capture_id: string,
      x: number,
      y: number,
      action: string,
      button,
      count: integer,
      modifier: stringArray,
      from_zoom: boolean,
      debug_image_out: string,
      delivery_mode: deliveryMode,
      scope,
      post_action_wait: postActionWait,
      ui_tree_revision: uiTreeRevision,
      target: actionTarget,
    }),
    capabilities: [
      "input.pointer.click",
      "input.pointer.click.left",
      "accessibility.element_tokens",
      "input.delivery_mode",
    ],
  },
  double_click: {
    inputSchema: closed(
      {
        pid: integer,
        x: number,
        y: number,
        window_id: integer,
        element_token: elementTokenSchema,
        delivery_mode: deliveryMode,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
      },
      [],
    ),
    capabilities: [
      "input.pointer.click",
      "input.pointer.click.left",
      "input.pointer.click.double",
      "accessibility.element_tokens",
      "input.delivery_mode",
    ],
  },
  right_click: {
    inputSchema: closed(
      {
        pid: integer,
        element_token: elementTokenSchema,
        window_id: integer,
        x: number,
        y: number,
        modifier: stringArray,
        delivery_mode: deliveryMode,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
      },
      [],
    ),
    capabilities: [
      "input.pointer.click",
      "input.pointer.click.right",
      "accessibility.element_tokens",
      "input.delivery_mode",
    ],
  },
  drag: {
    inputSchema: closed(
      {
        pid: integer,
        window_id: integer,
        from_x: number,
        from_y: number,
        to_x: number,
        to_y: number,
        duration_ms: { type: "integer", minimum: 0, maximum: 10_000 },
        steps: { type: "integer", minimum: 1, maximum: 200 },
        modifier: stringArray,
        button,
        from_zoom: boolean,
        scope: scopeDefaultWindow,
        delivery_mode: deliveryMode,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
        target: actionTarget,
      },
      ["from_x", "from_y", "to_x", "to_y"],
    ),
    capabilities: ["input.pointer.drag", "input.delivery_mode"],
  },
  scroll: {
    inputSchema: closed(
      {
        pid: integer,
        direction: { type: "string", enum: ["up", "down", "left", "right"] },
        by: { type: "string", enum: ["line", "page"] },
        amount: { type: "integer", minimum: 1, maximum: 50 },
        window_id: integer,
        element_token: elementTokenSchema,
        x: number,
        y: number,
        scope: scopeDefaultWindow,
        delivery_mode: deliveryMode,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
        target: actionTarget,
      },
      ["direction"],
    ),
    capabilities: [
      "input.pointer.scroll",
      "accessibility.element_tokens",
      "input.delivery_mode",
      "input.scroll.coordinates",
    ],
  },
  type_text: {
    inputSchema: closed(
      {
        pid: integer,
        text: string,
        literal: boolean,
        window_id: integer,
        element_token: elementTokenSchema,
        x: number,
        y: number,
        delay_ms: { type: "integer", minimum: 0, maximum: 200 },
        scope: scopeDefaultWindow,
        delivery_mode: deliveryMode,
        locked_input: boolean,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
        target: actionTarget,
      },
      ["text"],
    ),
    capabilities: [
      "input.keyboard.type",
      "input.keyboard.type.terminal_safe",
      "accessibility.element_tokens",
      "input.delivery_mode",
    ],
  },
  press_key: {
    inputSchema: closed(
      {
        pid: integer,
        key: string,
        modifiers: stringArray,
        window_id: integer,
        element_token: elementTokenSchema,
        x: number,
        y: number,
        scope: scopeDefaultWindow,
        delivery_mode: deliveryMode,
        locked_input: boolean,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
        target: actionTarget,
      },
      ["key"],
    ),
    capabilities: ["input.keyboard.press", "accessibility.element_tokens", "input.delivery_mode"],
  },
  hotkey: {
    inputSchema: closed(
      {
        pid: integer,
        keys: { type: "array", items: string, minItems: 2 },
        x: number,
        y: number,
        window_id: integer,
        element_token: elementTokenSchema,
        scope: scopeDefaultWindow,
        delivery_mode: deliveryMode,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
        target: actionTarget,
      },
      ["keys"],
    ),
    capabilities: ["input.keyboard.hotkey", "input.delivery_mode"],
  },
  set_value: {
    inputSchema: closed(
      {
        pid: integer,
        window_id: integer,
        element_token: elementTokenSchema,
        value: string,
        post_action_wait: postActionWait,
        ui_tree_revision: uiTreeRevision,
      },
      ["value"],
    ),
    capabilities: ["input.keyboard.type", "accessibility.element_tokens"],
  },
  invoke_menu: {
    inputSchema: closed(
      {
        pid: { type: "integer", minimum: 1 },
        window_id: { type: "integer", minimum: 1 },
        delivery_mode: deliveryMode,
        path: {
          type: "array",
          minItems: 1,
          maxItems: 16,
          items: { type: "string", minLength: 1, maxLength: 200 },
        },
      },
      ["pid", "window_id", "path"],
    ),
    capabilities: ["menu.path.invoke", "accessibility.menu.native", "input.delivery_mode"],
  },
  set_window_frame: {
    inputSchema: closed(
      {
        pid: { type: "integer", minimum: 1 },
        window_id: { type: "integer", minimum: 1 },
        x: number,
        y: number,
        width: { type: "number", minimum: 1 },
        height: { type: "number", minimum: 1 },
      },
      ["pid", "window_id", "x", "y", "width", "height"],
    ),
    capabilities: ["window.frame.set"],
  },
  // Upstream-only: the broker never forwards these (see UNFORWARDED_TOOLS).
  run_steps: {
    inputSchema: closed(
      {
        steps: {
          type: "array",
          minItems: 1,
          maxItems: 64,
          items: {
            type: "object",
            additionalProperties: true,
            properties: {
              tool: {
                type: "string",
                enum: [
                  "click",
                  "double_click",
                  "right_click",
                  "set_value",
                  "type_text",
                  "press_key",
                  "hotkey",
                  "scroll",
                  "drag",
                  "move_cursor",
                ],
              },
              args: { type: "object" },
              wait_for: { type: "object" },
              expect: { type: "array", maxItems: 4, items: { type: "object" } },
              timeout_ms: { type: "integer", minimum: 0, maximum: 10_000 },
            },
          },
        },
        delay_ms: { type: "integer", minimum: 0, maximum: 2_000 },
        pid: integer,
        window_id: integer,
        app: string,
        window: string,
        delivery_mode: deliveryMode,
        foreground_fallback: boolean,
        observe: { type: "object" },
      },
      ["steps"],
    ),
    capabilities: ["input.batch", "input.delivery_mode"],
  },
  run_script: {
    inputSchema: closed(
      {
        script: { type: "string", minLength: 1, maxLength: 64 * 1024 },
        timeout_ms: { type: "integer", minimum: 100, maximum: 120_000 },
        max_calls: { type: "integer", minimum: 1, maximum: 500 },
      },
      ["script"],
    ),
    capabilities: ["input.script"],
  },
  get_guide: {
    inputSchema: open({
      session: string,
      topic: string,
    }),
    capabilities: [],
  },
  browser_select: {
    inputSchema: closed(
      {
        target_id: string,
        tab_id: string,
        ref: string,
        label: string,
        value: string,
      },
      ["target_id", "tab_id", "ref"],
    ),
    capabilities: [],
  },
  browser_motion_policy: {
    inputSchema: closed({ mode: string }),
    capabilities: [],
  },
  agent_display: {
    inputSchema: closed({ action: string }, ["action"]),
    capabilities: [],
  },
  set_agent_cursor_badge: {
    inputSchema: closed({ show_session_label: boolean }),
    capabilities: ["agent_cursor.set_badge"],
  },
};

/**
 * Tools 0.84.1 lists that Aiden's broker allowlist drops from tools/list and
 * refuses on tools/call: batch/script tools would run many actions past Aiden's
 * per-action approval; `get_guide` is replaced by Aiden's own guidance; and
 * browser, virtual-display (`agent_display`), and cursor-overlay
 * (`set_agent_cursor_badge`) tools stay off the desktop allowlist. The broker
 * also starts the driver with CUA_DRIVER_DISABLE_RUN_SCRIPT=1, so a live driver
 * omits run_script. `run_actions` is run_steps' hidden alias and is never listed.
 */
export const UNFORWARDED_TOOLS = new Set([
  "run_steps",
  "run_actions",
  "run_script",
  "get_guide",
  "browser_select",
  "browser_motion_policy",
  "agent_display",
  "set_agent_cursor_badge",
]);

const ACTION_RESULT_OUTPUT_SCHEMA = {
  type: "object",
  anyOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        committed: {
          anyOf: [
            {
              oneOf: [
                { const: "committed", type: "string" },
                { const: "not_committed", type: "string" },
                { const: "unproven", type: "string" },
              ],
            },
            { type: "null" },
          ],
        },
        effect: {
          type: "string",
          enum: ["confirmed", "partial", "unverifiable", "suspected_noop", "refused"],
        },
        route: { type: "string" },
        delivery: { type: "object" },
        evidence: { type: "array" },
        escalation: { type: "object" },
        summary: string,
        error: { type: "object" },
        fast_path: { type: "object" },
        hint: string,
        next_call: { type: "object" },
      },
      required: ["effect", "route"],
    },
    {
      type: "object",
      additionalProperties: true,
      anyOf: [{ required: ["refusal"] }, { required: ["status"] }, { required: ["code"] }],
    },
  ],
};

/** tools/list entries in the 0.84.1 wire shape for the given tool names. */
export function toolListEntries(names) {
  return names.map((name) => {
    const definition = TOOL_DEFINITIONS[name];
    return {
      name,
      description: `Fake ${name}`,
      inputSchema: structuredClone(definition.inputSchema),
      annotations: {
        readOnlyHint: READ_ONLY.has(name),
        destructiveHint: !READ_ONLY.has(name) && name !== "check_permissions",
        idempotentHint: READ_ONLY.has(name),
        openWorldHint: false,
      },
      capabilities: [...definition.capabilities],
      risk: {
        class: READ_ONLY.has(name) ? "observe" : "act",
        enforcement: "reviewed",
        operation_sensitive: false,
        version: 1,
      },
      ...(ACTION_RESULT_TOOLS.has(name) ? { outputSchema: ACTION_RESULT_OUTPUT_SCHEMA } : {}),
    };
  });
}

/** The full 0.84.1 tools/list result for the given tool names. */
export function toolListResult(names) {
  return {
    tools: toolListEntries(names),
    capability_version: "1",
    schema_version: "1",
    enforcement_adapters: [{ id: "os_permission_prompt", state: "enforced" }],
  };
}

function refusalResult(code, message, extra = {}) {
  return {
    isError: true,
    content: [{ type: "text", text: message }],
    structuredContent: { status: "refused", refusal: { code, message }, ...extra },
  };
}

/** A window-target refusal (`window_target.rs`, background_unavailable, ...). */
export function codedRefusal(code, message, extra = {}) {
  return {
    isError: true,
    content: [{ type: "text", text: message }],
    structuredContent: { code, effect: "refused", ...extra },
  };
}

/**
 * `cua_driver_core::delivery::background_unavailable_result`: the error
 * envelope a background route that cannot finish answers with. `fields` sets
 * `effect` and `reason`; the helper adds `code`, `suggestion` and the
 * foreground `escalation`.
 */
function backgroundUnavailable(message, escalationReason, fields) {
  return {
    isError: true,
    content: [{ type: "text", text: message }],
    structuredContent: {
      ...fields,
      code: "background_unavailable",
      suggestion: 'Retry this action with delivery_mode:"foreground".',
      escalation: { recommended: "foreground", reason: escalationReason },
    },
  };
}

/**
 * `drag.rs` `drag_and_drop_session_result`: a background drag whose press and
 * moves were already posted started a macOS drag-and-drop session; the driver
 * released at once, so the drop did not land where it was asked to.
 */
export function dragAndDropSessionRefusal(pid, windowId) {
  return backgroundUnavailable(
    `The background drag in pid ${pid} window ${windowId} started a macOS drag-and-drop session (for example reordering a list, moving a file or dragging page content). macOS tracks drag-and-drop with the real pointer, so the drop did not land at the requested point; the driver released at once. Look for a route that is not a drag (a Move Up/Down button or menu item, a context-menu command, a keyboard shortcut, cut and paste). If the drag is the only route and the user allows the window to come forward, retry with delivery_mode:"foreground".`,
    "drag-and-drop sessions follow the hardware pointer on macOS",
    {
      effect: "no_drop",
      event_kind: "mouse_drag",
      reason: "drag_and_drop_session",
      requires: ["delivery_mode:foreground", "window_id"],
    },
  );
}

/**
 * `tools/mod.rs` `windowserver_connection_refusal`: a daemon without its own
 * app-bundle identity has no valid WindowServer connection. Nothing was sent.
 */
export function windowServerConnectionRefusal(pid, windowId) {
  return backgroundUnavailable(
    `Background input is not available for pid ${pid}: the WindowServer connection is invalid (SLPSPostEventRecordTo returned 1002).`,
    'the daemon has no valid WindowServer connection, so no-raise focus cannot work; run the app-bundle daemon, or retry with delivery_mode:"foreground".',
    {
      reason: "windowserver_connection_invalid",
      status: 1002,
      effect: "refused",
      pid,
      window_id: windowId,
    },
  );
}

/**
 * The dispatch-boundary check: unknown arguments of a closed schema and
 * missing required arguments are refused before the platform tool runs.
 * Returns null when the arguments are admissible.
 */
export function argumentRefusal(name, args) {
  const definition = TOOL_DEFINITIONS[name];
  if (!definition) return refusalResult("unknown_tool", `Unknown tool: ${name}`);
  const schema = definition.inputSchema;
  if (schema.additionalProperties === false) {
    const unknown = Object.keys(args).find((key) => !Object.hasOwn(schema.properties, key));
    if (unknown) {
      return refusalResult("invalid_arguments", `${name}: unknown argument ${unknown}`);
    }
  }
  const missing = schema.required.find((key) => !Object.hasOwn(args, key));
  if (missing) return refusalResult("invalid_arguments", `${name}: missing required ${missing}`);
  if (Object.hasOwn(args, "target")) {
    if (
      Object.hasOwn(args, "pid") ||
      Object.hasOwn(args, "window_id") ||
      Object.hasOwn(args, "scope")
    ) {
      return codedRefusal(
        "invalid_action_target",
        "target cannot be combined with legacy scope, pid, or window_id fields",
      );
    }
    const target = args.target;
    if (
      target?.kind !== "window" ||
      !Number.isSafeInteger(target.pid) ||
      !Number.isSafeInteger(target.window_id) ||
      Object.keys(target).length !== 3
    ) {
      return codedRefusal(
        "invalid_action_target",
        "window target accepts only kind, pid, and window_id",
      );
    }
  }
  if (
    Object.hasOwn(args, "element_token") &&
    !new RegExp(schema.properties.element_token.pattern, "u").test(String(args.element_token))
  ) {
    return refusalResult("invalid_arguments", `${name}: element_token does not match the schema`);
  }
  return null;
}

/** Flat `{pid, window_id}` for an action call, from `target` or legacy fields. */
export function actionWindow(args) {
  if (args.target) return { pid: args.target.pid, windowId: args.target.window_id };
  return { pid: args.pid, windowId: args.window_id };
}

/** Successful closed ActionResult (`outputs.rs::ActionResult`). */
export function actionResult(name, overrides = {}) {
  const summary = overrides.summary ?? `${name} delivered`;
  return {
    content: [{ type: "text", text: summary }],
    structuredContent: {
      effect: "unverifiable",
      route: "accessibility",
      delivery: { mode: "background" },
      ...overrides,
      summary,
    },
  };
}

/** `snapshot_store.rs::stale_token_refusal`. */
export function staleTokenRefusal(pid) {
  return refusalResult(
    "stale_element_token",
    `element_token is stale; call get_window_state again to refresh; pid ${pid} has no current snapshot`,
    { current_snapshots: [] },
  );
}

/** `snapshot_store.rs::screenshot_context_refusal`. */
export function screenshotContextRefusal(pid, windowId) {
  return {
    isError: true,
    content: [
      {
        type: "text",
        text: "No current snapshot for this window contains a screenshot owned by this session. Call get_window_state with a screenshot on the same connection before using pixels.",
      },
    ],
    structuredContent: { code: "screenshot_context_missing", pid, window_id: windowId },
  };
}

export function elementToken(snapshotId, index) {
  return `s${snapshotId.toString(16).padStart(8, "0")}:${index}`;
}

/**
 * Per-window snapshot bookkeeping: each get_window_state of a window replaces
 * its previous snapshot, staling that snapshot's tokens, and records whether
 * the capture carried a screenshot for pixel actions. Tree reads are also
 * remembered (markdown and view key) as `since` baselines, as
 * `window_state_view.rs` does, even after their tokens go stale.
 */
export class FakeSnapshotStore {
  nextId = 1;
  windows = new Map();
  /** snapshot_id -> { pid, windowId, viewKey, markdown } */
  baselines = new Map();

  publish(pid, windowId, withScreenshot, windowSize) {
    const key = `${pid}:${windowId}`;
    const previous = this.windows.get(key);
    const id = this.nextId++;
    // Mirror cua-driver 0.84.1 snapshot_store.rs: a tree-only read keeps the
    // replaced snapshot's screenshot frame while the window keeps its size.
    const sameSize =
      previous?.windowSize !== undefined &&
      windowSize !== undefined &&
      Math.abs(previous.windowSize.width - windowSize.width) < 0.5 &&
      Math.abs(previous.windowSize.height - windowSize.height) < 0.5;
    const carriesScreenshot = withScreenshot || Boolean(previous?.withScreenshot && sameSize);
    this.windows.set(key, {
      id,
      withScreenshot: carriesScreenshot,
      windowSize: carriesScreenshot
        ? withScreenshot
          ? windowSize
          : previous?.windowSize
        : undefined,
    });
    return { id, invalidated: previous ? [`s${previous.id.toString(16).padStart(8, "0")}`] : [] };
  }

  remember(snapshotId, pid, windowId, viewKey, markdown) {
    this.baselines.set(snapshotId, { pid, windowId, viewKey, markdown });
  }

  /** Returns a refusal result, or null when the call may proceed. */
  admit(name, args) {
    const { pid, windowId } = actionWindow(args);
    if (typeof args.element_token === "string") {
      const [snapshot] = args.element_token.split(":");
      const live = [...this.windows.entries()].some(
        ([key, current]) =>
          key.startsWith(`${pid}:`) && `s${current.id.toString(16).padStart(8, "0")}` === snapshot,
      );
      if (!live) return staleTokenRefusal(pid);
      return null;
    }
    // set_window_frame's x/y are desktop points, not screenshot pixels.
    const pixels =
      name !== "set_window_frame" && ["x", "from_x"].some((key) => typeof args[key] === "number");
    if (pixels) {
      const snapshot = this.windows.get(`${pid}:${windowId}`);
      if (!snapshot?.withScreenshot) return screenshotContextRefusal(pid, windowId);
    }
    if (name === "click" && Array.isArray(args.modifier) && args.modifier.length > 0) {
      if (args.delivery_mode !== "foreground" || windowId === undefined) {
        return {
          isError: true,
          content: [
            {
              type: "text",
              text: 'click modifiers require delivery_mode:"foreground" and window_id on macOS',
            },
          ],
          // mcp_result.rs::conforming_error_envelope marks unstructured errors.
          structuredContent: { code: "tool_invocation_failed" },
        };
      }
    }
    return null;
  }
}

/** A PNG signature and IHDR prefix the controller can size without decoding. */
export function pngHeaderBase64(width, height) {
  const header = Buffer.alloc(24);
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]).copy(header, 0);
  header.writeUInt32BE(width, 16);
  header.writeUInt32BE(height, 20);
  return header.toString("base64");
}

/** A minimal valid JPEG SOI + SOF0 + EOI frame the controller can size without decoding. */
export function jpegHeaderBase64(width, height) {
  const header = Buffer.alloc(17);
  // SOI
  header[0] = 0xff;
  header[1] = 0xd8;
  // SOF0 marker
  header[2] = 0xff;
  header[3] = 0xc0;
  // SOF0 segment length: 8 + 3 * 1 component = 11 bytes
  header.writeUInt16BE(11, 4);
  header[6] = 8; // 8-bit sample precision
  header.writeUInt16BE(height, 7);
  header.writeUInt16BE(width, 9);
  header[11] = 1; // 1 component
  header[12] = 1; // component id
  header[13] = 0x11; // 1x1 sampling
  header[14] = 0; // quant table 0
  // EOI
  header[15] = 0xff;
  header[16] = 0xd9;
  return header.toString("base64");
}

export const DEFAULT_WINDOWS = [
  {
    pid: 42,
    window_id: 7,
    app_name: "Safari",
    title: "Example",
    bounds: { x: 100, y: 50, width: 200, height: 100 },
    layer: 0,
    z_index: 9,
    is_on_screen: true,
  },
  {
    pid: 84,
    window_id: 8,
    app_name: "Hidden App",
    title: "Background",
    bounds: { x: 0, y: 0, width: 300, height: 200 },
    layer: 0,
    z_index: 1,
    is_on_screen: false,
  },
  {
    pid: 99,
    window_id: 9,
    app_name: "Finder",
    title: "Desktop",
    bounds: { x: 0, y: 0, width: 1440, height: 900 },
    layer: 0,
    z_index: 0,
    is_on_screen: true,
  },
];

/** 0.36 `list_apps` records: unknown optional fields are omitted, no `windows`. */
export const DEFAULT_APPS = [
  { pid: 42, name: "Safari", bundle_id: "com.apple.Safari", running: true, active: true },
  { pid: 84, name: "Hidden App", bundle_id: "com.example.hidden", running: true, active: false },
  { pid: 99, name: "Finder", bundle_id: "com.apple.finder", running: true, active: false },
];

/** Default actionable AX rows; frames are screen points like `get_window_state.rs`. */
export const DEFAULT_ELEMENTS = [
  { role: "AXButton", label: "First", frame: { x: 110, y: 60, w: 20, h: 20 }, depth: 1 },
  { role: "AXButton", label: "Second", frame: { x: 250, y: 100, w: 20, h: 20 }, depth: 1 },
];

/**
 * A dialog whose static-text leaf echoes its parent's title. Like
 * `tree.rs::prune_echo_text_rows`, the fake keeps such a row (`echo: true`)
 * in `elements` with its index but omits it from `tree_markdown`.
 */
export const ECHO_ROW_ELEMENTS = [
  { role: "AXGroup", label: "Discard changes?", frame: { x: 110, y: 50, w: 200, h: 80 }, depth: 1 },
  {
    role: "AXStaticText",
    label: "Discard changes?",
    echo: true,
    frame: { x: 120, y: 55, w: 120, h: 16 },
    depth: 2,
  },
  { role: "AXButton", label: "Cancel", frame: { x: 130, y: 100, w: 60, h: 20 }, depth: 2 },
  { role: "AXButton", label: "Delete", frame: { x: 220, y: 100, w: 60, h: 20 }, depth: 2 },
];

/**
 * The same dialog after the unrendered echo row disappeared: the rendered
 * markdown rows are unchanged but every later element index shifted down by one.
 */
export const ECHO_ROW_PRUNED_ELEMENTS = ECHO_ROW_ELEMENTS.filter((row) => row.echo !== true);

/**
 * Stateful 0.84.1 driver behaviour for Aiden's allowlisted tools: closed
 * argument schemas, per-window snapshot tokens that the next capture stales,
 * same-session screenshot context for pixels, background drag, and
 * the closed ActionResult on success. Its get_window_state is lean by default
 * like 0.35+: only `tree_markdown`, with the structured `elements` array only
 * when `tree_format` is "elements" or "both" or `full_output` is true. The
 * broker's unforwarded batch/script tools are refused, never dispatched.
 */
/**
 * A row-level stand-in for `window_state_view.rs::diff_markdown`: rows match
 * by their text without the `[N]` index (upstream `identity_of` carries no
 * index, so a shift alone is never a change); an unmatched new row whose
 * index held a different old row is `~` (changed), otherwise `+`; unmatched
 * old rows are `-`. Rendered like `DiffReport::render`, whose empty report
 * says "no change" even when indices shifted.
 */
function diffRows(oldMarkdown, newMarkdown, since, snapshotId) {
  const parse = (markdown) =>
    markdown
      .split("\n")
      .filter((line) => line.trim().startsWith("- "))
      .map((line) => {
        const text = line.trim().slice(2);
        const match = /^\[(\d+)\]\s*/u.exec(text);
        return {
          text,
          key: match ? text.slice(match[0].length) : text,
          index: match ? Number(match[1]) : undefined,
        };
      });
  const oldRows = parse(oldMarkdown);
  const newRows = parse(newMarkdown);
  const oldKeys = new Set(oldRows.map((row) => row.key));
  const newKeys = new Set(newRows.map((row) => row.key));
  const added = [];
  const changed = [];
  const replaced = new Set();
  for (const row of newRows) {
    if (oldKeys.has(row.key)) continue;
    const old = oldRows.find(
      (candidate) => candidate.index === row.index && !newKeys.has(candidate.key),
    );
    if (old) {
      replaced.add(old.key);
      changed.push(row);
    } else {
      added.push(row);
    }
  }
  const removed = oldRows.filter((row) => !newKeys.has(row.key) && !replaced.has(row.key));
  const counts = { added: added.length, changed: changed.length, removed: removed.length };
  const empty = !added.length && !changed.length && !removed.length;
  const text = empty
    ? `no change since ${since}. Rows and indices are as before; use snapshot_id ${snapshotId} in element_tokens (${snapshotId}:N).`
    : [
        `since ${since}: ${counts.added} added, ${counts.changed} changed, ${counts.removed} removed. Use element_tokens ${snapshotId}:N for + and ~ rows and unchanged rows; - ids are from ${since}.`,
        ...added.map((row) => `+ ${row.text}`),
        ...changed.map((row) => `~ ${row.text}`),
        ...removed.map((row) => `- ${row.text}`),
      ].join("\n");
  return {
    empty,
    text,
    counts,
    kept: [...added, ...changed].map((row) => row.index).filter((index) => index !== undefined),
  };
}

export class FakeCuaDriver {
  constructor({
    windows = DEFAULT_WINDOWS,
    apps = DEFAULT_APPS,
    elements = () => DEFAULT_ELEMENTS,
    observations,
    observationsTruncated = false,
    screenshotScale = 2,
    platform = "darwin",
    hostBundleId = "com.sambitcreate.aiden-agent.cua-driver",
    permissions = { accessibility: true, screen_recording: true },
    actionOverrides = {},
  } = {}) {
    // Copied: set_window_frame mutates bounds, which must not leak between fakes.
    this.windows = structuredClone(windows);
    this.apps = apps;
    this.elements = elements;
    this.observations = observations;
    this.observationsTruncated = observationsTruncated;
    this.screenshotScale = screenshotScale;
    this.platform = platform;
    this.hostBundleId = hostBundleId;
    this.permissions = permissions;
    this.actionOverrides = actionOverrides;
    this.snapshots = new FakeSnapshotStore();
  }

  call(name, args = {}) {
    // The broker drops these before the driver (`jsonrpc.rs`), so an in-memory
    // caller sees the same refusal a live session would.
    if (UNFORWARDED_TOOLS.has(name)) {
      return refusalResult("tool_not_allowed", `${name} is not allowed`);
    }
    const refused = argumentRefusal(name, args);
    if (refused) return refused;
    switch (name) {
      case "start_session":
      case "end_session":
        return {
          content: [{ type: "text", text: `${name} ok` }],
          structuredContent: { session: args.session ?? "", active: name === "start_session" },
        };
      case "health_report":
        return this.healthReport(args);
      case "check_permissions":
        return this.checkPermissions();
      case "list_apps":
        return {
          content: [{ type: "text", text: `Found ${this.apps.length} apps.` }],
          structuredContent: { apps: this.apps },
        };
      case "list_windows": {
        const windows = this.windows.filter(
          (window) =>
            (args.pid === undefined || window.pid === args.pid) &&
            (args.app === undefined || this.appFilterMatches(args.app, window)) &&
            (args.on_screen_only !== true || window.is_on_screen),
        );
        return {
          content: [{ type: "text", text: `Found ${windows.length} windows.` }],
          structuredContent: { windows, current_space_id: 1 },
        };
      }
      case "get_window_state":
        return this.windowState(args);
      case "verify_state":
        return this.verifyState(args);
      case "bring_to_front":
        return {
          content: [{ type: "text", text: "Brought window to front." }],
          structuredContent: {
            status: "ok",
            code: "bring_to_front_exact_window_verified",
            pid: args.pid,
            window_id: args.window_id ?? null,
            activated: true,
          },
        };
      default:
        return this.action(name, args);
    }
  }

  /** `tool_args.rs::app_filter_matches`: name substring or exact bundle id, ignoring case. */
  appFilterMatches(filter, window) {
    const query = String(filter).trim().toLowerCase();
    if (!query) return true;
    const bundleId = this.apps.find((app) => app.pid === window.pid)?.bundle_id;
    if (typeof bundleId === "string" && bundleId.toLowerCase() === query) return true;
    return window.app_name.toLowerCase().includes(query);
  }

  healthReport(args) {
    const names = ["binary_version", "platform_supported", "session_active"];
    const include = Array.isArray(args.include) ? new Set(args.include) : null;
    return {
      content: [{ type: "text", text: `cua-driver 0.84.1 on ${this.platform} — ok` }],
      structuredContent: {
        schema_version: "1",
        platform: this.platform,
        driver_version: "0.84.1",
        overall: "ok",
        checks: names.map((check) =>
          include && !include.has(check)
            ? { name: check, status: "skip", message: "Skipped by include/skip filter." }
            : { name: check, status: "pass", message: `${check} ok` },
        ),
      },
    };
  }

  /** Embedded `check_permissions.rs`: never prompts, never runs the SCK probe. */
  checkPermissions() {
    return {
      content: [{ type: "text", text: "Permission status." }],
      structuredContent: {
        accessibility: this.permissions.accessibility,
        screen_recording: this.permissions.screen_recording,
        input_monitoring: false,
        secure_event_input_enabled: false,
        screen_recording_capturable: null,
        direct_capture_status: "not_checked",
        direct_capture_error: null,
        source: {
          attribution: "host",
          host_bundle_id: this.hostBundleId,
          embedded: true,
          direct_runtime: false,
          pid: 4242,
          responsible_ppid: 4241,
          executable: "/Applications/Aiden Agent.app/Contents/Helpers/cua-driver",
          disclaim_env: false,
          note: "Embedded mode.",
        },
      },
    };
  }

  windowState(args) {
    const window = this.windows.find((candidate) => candidate.window_id === args.window_id);
    if (!window) {
      return codedRefusal("window_id_not_found", `window_id ${args.window_id} was not found`);
    }
    if (window.pid !== args.pid) {
      return codedRefusal(
        "window_owner_pid_mismatch",
        `window_id ${args.window_id} is owned by pid ${window.pid}, not ${args.pid}`,
      );
    }
    const withTree = args.include_accessibility_tree !== false;
    const withScreenshot = args.include_screenshot !== false;
    if (!withTree && !withScreenshot) {
      return {
        isError: true,
        content: [
          {
            type: "text",
            text: "include_accessibility_tree:false and include_screenshot:false leave nothing to return",
          },
        ],
        structuredContent: { code: "invalid_arguments" },
      };
    }
    // Upstream Linux get_window_state passes window_size = None to publish_for_session,
    // so a tree-only ax read retires the prior screenshot frame on Linux.
    const publishedWindowSize =
      this.platform === "darwin" && window.bounds
        ? { width: window.bounds.width, height: window.bounds.height }
        : undefined;
    const { id, invalidated } = this.snapshots.publish(
      window.pid,
      window.window_id,
      withScreenshot,
      publishedWindowSize,
    );
    const width = Math.round(window.bounds.width * this.screenshotScale);
    const height = Math.round(window.bounds.height * this.screenshotScale);
    const rawRows = withTree ? this.elements(window) : [];
    const depthFiltered =
      typeof args.max_depth === "number"
        ? rawRows.filter((row) => (row.depth ?? 0) <= args.max_depth)
        : rawRows;
    const queryTerms =
      typeof args.query === "string" && args.query.trim()
        ? args.query
            .split("|")
            .map((term) => term.trim().toLowerCase())
            .filter(Boolean)
        : null;
    const queryFiltered = queryTerms?.length
      ? depthFiltered.filter((row) => {
          const haystack = `${row.role ?? ""} ${row.label ?? ""} ${row.value ?? ""}`.toLowerCase();
          return queryTerms.some((term) => haystack.includes(term));
        })
      : depthFiltered;
    const rows = queryFiltered.slice(0, args.max_elements ?? 2_000);
    const elements = rows.map((row, index) => ({
      ...row,
      element_index: index,
      element_token: elementToken(id, index),
      ...(withScreenshot && row.frame
        ? {
            screenshot_frame: {
              x: Math.round((row.frame.x - window.bounds.x) * this.screenshotScale),
              y: Math.round((row.frame.y - window.bounds.y) * this.screenshotScale),
              w: Math.round(row.frame.w * this.screenshotScale),
              h: Math.round(row.frame.h * this.screenshotScale),
            },
          }
        : {}),
    }));
    const isJpeg = args.screenshot_format === "jpeg";
    const mimeType = isJpeg ? "image/jpeg" : "image/png";
    const content = [];
    if (withScreenshot) {
      content.push({
        type: "image",
        data: isJpeg ? jpegHeaderBase64(width, height) : pngHeaderBase64(width, height),
        mimeType,
      });
    }
    content.push({
      type: "text",
      text: `window_id=${window.window_id} pid=${window.pid} elements=${elements.length}`,
    });
    // window_state_view.rs: the structured rows are opt-in since 0.35.
    const withElements =
      args.tree_format === "elements" || args.tree_format === "both" || args.full_output === true;
    const treeMarkdown = elements
      .filter((row) => row.echo !== true)
      .map((row) =>
        `${"  ".repeat(row.depth ?? 0)}- [${row.element_index}] ${row.role} ${row.label ?? ""}${
          row.value === undefined ? "" : ` = ${JSON.stringify(row.value)}`
        }`.trimEnd(),
      )
      .join("\n");
    const snapshotId = `s${id.toString(16).padStart(8, "0")}`;
    const viewKey = JSON.stringify({
      max_elements: args.max_elements ?? null,
      max_depth: args.max_depth ?? null,
      query: args.query ?? null,
    });
    const since = withTree ? this.sinceView(args, window, snapshotId, treeMarkdown, viewKey) : null;
    if (withTree) {
      this.snapshots.remember(snapshotId, window.pid, window.window_id, viewKey, treeMarkdown);
    }
    if (since?.diff) {
      // window_state_view.rs: a diff keeps only the + and ~ rows' elements
      // and drops tree_markdown; the text body becomes the diff.
      const keep = new Set(since.diff.kept);
      // get_window_state.rs focused_element_description: an empty diff names
      // the focused row (a row marked `focused: true` here).
      const focused = since.diff.empty ? elements.find((row) => row.focused === true) : undefined;
      content[content.length - 1] = {
        type: "text",
        text: `window_id=${window.window_id} pid=${window.pid} snapshot_id=${snapshotId}\n${since.diff.text}`,
      };
      return {
        content,
        structuredContent: {
          window_id: window.window_id,
          pid: window.pid,
          element_count: elements.length,
          ...(withElements
            ? { elements: elements.filter((row) => keep.has(row.element_index)) }
            : {}),
          snapshot_id: snapshotId,
          ...(invalidated.length ? { invalidated_snapshot_ids: invalidated } : {}),
          since: args.since,
          since_status: since.diff.empty ? "no_change" : "diff",
          tree_diff: since.diff.text,
          diff_counts: since.diff.counts,
          ...(focused
            ? {
                focused_element: `[${focused.element_index}] ${focused.role}${
                  focused.label ? ` "${focused.label}"` : ""
                }`,
              }
            : {}),
          app_name: window.app_name,
          window_title: window.title,
        },
      };
    }
    const observations =
      withTree && typeof this.observations === "function"
        ? this.observations(window)
        : withTree && Array.isArray(this.observations)
          ? this.observations
          : undefined;
    return {
      content,
      structuredContent: {
        window_id: window.window_id,
        pid: window.pid,
        element_count: elements.length,
        total_element_count: rawRows.length,
        returned_element_count: elements.length,
        elements_complete: false,
        tree_markdown: treeMarkdown,
        ...(withElements ? { elements } : {}),
        ...(observations ? { observations } : {}),
        ...(this.observationsTruncated ? { observations_truncated: true } : {}),
        ...(since?.fallback ? { since: args.since, since_status: since.fallback } : {}),
        snapshot_id: snapshotId,
        ...(invalidated.length ? { invalidated_snapshot_ids: invalidated } : {}),
        ...(withScreenshot
          ? {
              screenshot_width: width,
              screenshot_height: height,
              screenshot_mime_type: mimeType,
              window_bounds: window.bounds,
              screenshot_scale: this.screenshotScale,
              screenshot_frame_valid: true,
            }
          : {}),
        app_name: window.app_name,
        window_title: window.title,
      },
    };
  }

  /**
   * `window_state_view.rs` `since` resolution: a diff against a remembered
   * read of the same window and view, or a fallback reason for a full read.
   */
  sinceView(args, window, snapshotId, markdown, viewKey) {
    if (typeof args.since !== "string" || args.full_output === true) return null;
    const old = this.snapshots.baselines.get(args.since);
    if (!old) return { fallback: "unknown_snapshot" };
    if (old.pid !== window.pid || old.windowId !== window.window_id) {
      return { fallback: "other_window" };
    }
    if (old.viewKey !== viewKey) return { fallback: "view_changed" };
    return { diff: diffRows(old.markdown, markdown, args.since, snapshotId) };
  }

  /** `expectation.rs`: one sample, AND of predicates, absence never provable. */
  verifyState(args) {
    const window = this.windows.find(
      (candidate) => candidate.pid === args.pid && candidate.window_id === args.window_id,
    );
    for (const [index, predicate] of args.expect.entries()) {
      if (predicate.element?.exists === false) {
        return {
          isError: true,
          content: [
            {
              type: "text",
              text: `verify_state predicate ${index} element.exists=false is unsupported because element snapshots are not exhaustive`,
            },
          ],
          structuredContent: { code: "tool_invocation_failed" },
        };
      }
    }
    const predicates = args.expect.map((predicate, index) => {
      const outcome = (status, unknownReason = null, observed = null) => ({
        index,
        status,
        unknown_reason: unknownReason,
        observed_json: observed === null ? null : JSON.stringify(observed),
      });
      if (predicate.window && !predicate.element) {
        const exists = Boolean(window);
        if (predicate.window.exists !== undefined && predicate.window.exists !== exists) {
          return outcome("unsatisfied", null, { exists });
        }
        const expected = predicate.window.bounds;
        if (expected) {
          if (!window) return outcome("unsatisfied", null, { exists });
          const tolerance = expected.tolerance_px ?? 0;
          const matches = ["x", "y", "width", "height"].every(
            (key) => Math.abs(window.bounds[key] - expected[key]) <= tolerance,
          );
          return outcome(matches ? "satisfied" : "unsatisfied", null, { bounds: window.bounds });
        }
        return outcome("satisfied", null, { exists });
      }
      if (predicate.element && !predicate.window) {
        if (!window) return outcome("unknown", "target_missing", { window_exists: false });
        const { selector, value_equals: valueEquals, enabled, selected } = predicate.element;
        if (!selector?.role && !selector?.label_contains)
          return outcome("unknown", "invalid_predicate");
        const rows = this.elements(window);
        if (rows.some((row) => row.in_web_content)) return outcome("unknown", "untrusted_source");
        const matches = rows.filter(
          (row) =>
            (!selector.role || row.role === selector.role) &&
            (!selector.label_contains ||
              String(row.label ?? "")
                .toLowerCase()
                .includes(selector.label_contains.toLowerCase())),
        );
        if (matches.length === 0) return outcome("unknown", "observation_unavailable");
        if (matches.length > 1) return outcome("unknown", "multi_match");
        const [row] = matches;
        const holds =
          (valueEquals === undefined || row.value === valueEquals) &&
          (enabled === undefined || row.enabled === enabled) &&
          (selected === undefined || row.selected === selected);
        return outcome(holds ? "satisfied" : "unsatisfied", null, {
          role: row.role,
          label: row.label,
          value: row.value ?? null,
        });
      }
      return outcome("unknown", "invalid_predicate");
    });
    const statuses = predicates.map((predicate) => predicate.status);
    const status = statuses.includes("unsatisfied")
      ? "unsatisfied"
      : statuses.includes("unknown")
        ? "unknown"
        : "satisfied";
    const content = [{ type: "text", text: `verify_state: ${status} after 1 sample(s) in 0 ms` }];
    if (args.include_screenshot === true && window) {
      content.push({
        type: "image",
        data: pngHeaderBase64(
          Math.round(window.bounds.width * this.screenshotScale),
          Math.round(window.bounds.height * this.screenshotScale),
        ),
        mimeType: "image/png",
      });
    }
    return {
      content,
      structuredContent: {
        status,
        stable: status === "satisfied",
        elapsed_ms: 0,
        samples: 1,
        predicates,
      },
    };
  }

  action(name, args) {
    const { pid, windowId } = actionWindow(args);
    if (windowId === undefined && typeof args.element_token !== "string") {
      const candidates = this.windows.filter((window) => window.pid === pid);
      if (candidates.length === 0) {
        return codedRefusal("window_target_not_found", `pid ${pid} has no eligible window`, {
          pid,
          candidates: [],
        });
      }
      if (candidates.length > 1) {
        return codedRefusal(
          "ambiguous_window_target",
          `pid ${pid} owns ${candidates.length} windows; pass window_id`,
          {
            pid,
            candidates: candidates.map((window) => ({
              window_id: window.window_id,
              title: window.title,
              app_name: window.app_name,
              is_on_screen: window.is_on_screen,
            })),
          },
        );
      }
    }
    const refused = this.snapshots.admit(name, args);
    if (refused) return refused;
    const override = this.actionOverrides[name];
    if (override) return typeof override === "function" ? override(args) : override;
    if (name === "set_window_frame") {
      // set_window_frame.rs verifies the frame through an independent readback.
      const window = this.windows.find((candidate) => candidate.window_id === windowId);
      if (!window || window.pid !== pid) {
        return codedRefusal("window_id_not_found", `window_id ${windowId} was not found`);
      }
      window.bounds = { x: args.x, y: args.y, width: args.width, height: args.height };
      return actionResult(name, {
        effect: "confirmed",
        route: "accessibility",
        delivery: { mode: "not_applicable" },
        evidence: [{ kind: "value_readback", detail: "frame read back" }],
      });
    }
    if (name === "invoke_menu") {
      return actionResult(name, {
        effect: "unverifiable",
        route: "accessibility",
        delivery: { mode: "foreground" },
        summary: `Invoked menu ${args.path.join(" > ")}`,
      });
    }
    return actionResult(name, {
      route: typeof args.element_token === "string" ? "accessibility" : "synthetic_events",
      delivery: { mode: args.delivery_mode === "foreground" ? "foreground" : "background" },
    });
  }
}
