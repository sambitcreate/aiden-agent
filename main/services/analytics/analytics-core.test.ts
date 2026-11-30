import assert from "node:assert/strict";
import test from "node:test";

import { createAnalyticsCore, validateOutgoingEvent, type AnalyticsMessage } from "./analytics-core.js";
import { WITHHELD_MESSAGE } from "./analytics-sanitize.js";
import type { AnalyticsSuperProperties } from "./analytics-events.js";

const APP_ROOT = "/Applications/Aiden.app/Contents/Resources/app.asar";
const INSTALL_ID = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";
const SUPER: AnalyticsSuperProperties = {
  app_version: "1.40.0",
  platform: "darwin",
  arch: "arm64",
  os_major: 26,
  surface: "desktop",
  channel: "release",
};

function harness(overrides: { distinctId?: string | undefined; superProperties?: AnalyticsSuperProperties } = {}) {
  const sent: AnalyticsMessage[] = [];
  const internalErrors: unknown[] = [];
  const core = createAnalyticsCore({
    transport: { capture: (message) => sent.push(message) },
    getDistinctId: () => ("distinctId" in overrides ? overrides.distinctId : INSTALL_ID),
    superProperties: overrides.superProperties ?? SUPER,
    appRoots: [APP_ROOT],
    limits: { maxExceptionsPerSession: 5, maxPerFingerprint: 2 },
    onInternalError: (error) => internalErrors.push(error),
  });
  return { core, sent, internalErrors };
}

function failing(message: string, fn = "save"): Error {
  const error = new Error(message);
  error.stack = `Error: ${message}\n    at ${fn} (${APP_ROOT}/dist/main/store.js:12:3)\n    at run (${APP_ROOT}/dist/main/index.js:1:1)`;
  return error;
}

test("a tracked event carries its props, the super properties and no person profile", () => {
  const { core, sent } = harness();

  assert.equal(core.track("chat_message_sent", {
    provider_id: "anthropic",
    model_id: "claude-sonnet",
    in_workspace: true,
    thinking: "medium",
    origin: "phone",
  }), true);

  assert.deepEqual(sent, [{
    distinctId: INSTALL_ID,
    event: "chat_message_sent",
    properties: {
      provider_id: "anthropic",
      model_id: "claude-sonnet",
      in_workspace: true,
      thinking: "medium",
      origin: "phone",
      ...SUPER,
      $process_person_profile: false,
    },
  }]);
});

test("nothing is sent without a distinct id", () => {
  const { core, sent } = harness({ distinctId: undefined });

  assert.equal(core.track("app_active", {}), false);
  assert.equal(core.captureException(failing("x"), { source: "main", level: "error" }), false);
  assert.deepEqual(sent, []);
});

test("an event with a bad or missing required prop is dropped, and unknown props never leave", () => {
  const { core, sent } = harness();

  // Values the type system would reject still reach track() from untyped call sites.
  const untyped = core.track as (event: string, props: Record<string, unknown>) => boolean;
  assert.equal(untyped("chat_created", { workspace_kind: "/Users/jane/project" }), false);
  assert.equal(untyped("chat_created", {}), false);
  assert.equal(untyped("not_an_event", {}), false);
  assert.equal(untyped("chat_created", { workspace_kind: "folder", path: "/Users/jane/project" }), true);

  assert.equal(sent.length, 1);
  assert.equal("path" in sent[0]!.properties, false);
});

test("an invalid optional prop is omitted rather than dropping the event", () => {
  const { core, sent } = harness();
  const untyped = core.track as (event: string, props: Record<string, unknown>) => boolean;

  assert.equal(untyped("onboarding_finished", { outcome: "completed", provider_id: "Has Spaces" }), true);
  assert.equal("provider_id" in sent[0]!.properties, false);
});

test("invalid super properties disable sending entirely", () => {
  const { core, sent } = harness({ superProperties: { ...SUPER, app_version: "/Users/jane" } });

  assert.equal(core.track("app_active", {}), false);
  assert.deepEqual(sent, []);
});

test("an exception is sent in PostHog's format with the outermost frame first", () => {
  const { core, sent } = harness();

  assert.equal(core.captureException(failing("Maximum call stack size exceeded"), {
    source: "main",
    level: "fatal",
    processType: "browser",
    origin: "uncaught_exception",
    uptimeSeconds: 120,
  }), true);

  const [message] = sent;
  assert.equal(message!.event, "$exception");
  assert.equal(message!.properties.$process_person_profile, false);
  assert.equal(message!.properties.uptime_bucket, "1-10m");
  assert.equal(message!.properties.$exception_level, "fatal");
  const [entry] = message!.properties.$exception_list as {
    type: string;
    value: string;
    mechanism: { handled: boolean };
    stacktrace: { type: string; frames: { function: string; platform: string }[] };
  }[];
  assert.equal(entry!.value, "Maximum call stack size exceeded");
  assert.equal(entry!.mechanism.handled, false);
  assert.equal(entry!.stacktrace.type, "raw");
  assert.deepEqual(entry!.stacktrace.frames.map((frame) => frame.function), ["run", "save"]);
  assert.equal(entry!.stacktrace.frames[0]!.platform, "node:javascript");
});

test("a replayed crash is reported against the version that crashed", () => {
  const { core, sent } = harness();

  core.captureException(failing("x"), { source: "main", level: "fatal", origin: "pending_crash", appVersion: "1.39.2" });
  core.captureException(failing("x", "load"), { source: "main", level: "fatal", appVersion: "not a version" });

  assert.deepEqual(sent.map((message) => message.properties.app_version), ["1.39.2", SUPER.app_version]);
});

test("repeats of one error are capped per session, but fatal errors are not", () => {
  const { core, sent } = harness();

  for (let i = 0; i < 4; i += 1) core.captureException(failing(`same ${i}`), { source: "renderer", level: "error" });
  assert.equal(sent.length, 2);

  core.captureException(failing("same"), { source: "main", level: "fatal" });
  assert.equal(sent.length, 3);
});

test("the session cap covers exceptions and app_crashed together, and resets", () => {
  const { core, sent } = harness();

  for (let i = 0; i < 4; i += 1) core.captureException(failing("x", `fn${i}`), { source: "main", level: "error" });
  assert.equal(core.track("app_crashed", { kind: "gpu" }), true);
  assert.equal(core.track("app_crashed", { kind: "gpu" }), false);
  assert.equal(core.captureException(failing("x", "late"), { source: "main", level: "fatal" }), false);
  assert.equal(sent.length, 5);

  core.resetSession();
  assert.equal(core.track("app_crashed", { kind: "renderer" }), true);
});

test("a failing transport never throws into the caller", () => {
  const internalErrors: unknown[] = [];
  const core = createAnalyticsCore({
    transport: { capture: () => { throw new Error("socket closed"); } },
    getDistinctId: () => INSTALL_ID,
    superProperties: SUPER,
    appRoots: [APP_ROOT],
    onInternalError: (error) => internalErrors.push(error),
  });

  assert.equal(core.track("app_active", {}), false);
  assert.equal(core.captureException(failing("x"), { source: "main", level: "error" }), false);
  assert.equal(internalErrors.length, 2);
});

test("the outgoing guard strips person, group and undeclared data", () => {
  const cleaned = validateOutgoingEvent({
    distinctId: INSTALL_ID,
    event: "terminal_opened",
    $set: { email: "jane@example.com" },
    groups: { company: "acme" },
    properties: {
      ...SUPER,
      $set: { email: "jane@example.com" },
      $set_once: { name: "Jane" },
      $groups: { company: "acme" },
      $feature_flag: "beta",
      $exception_list: [],
      $lib: "posthog-node",
      cwd: "/Users/jane",
      app_version: "/Users/jane",
      $process_person_profile: true,
    },
  });

  assert.ok(cleaned);
  assert.equal("$set" in cleaned, false);
  assert.equal("groups" in cleaned, false);
  assert.deepEqual(cleaned.properties, {
    platform: "darwin",
    arch: "arm64",
    os_major: 26,
    surface: "desktop",
    channel: "release",
    $process_person_profile: false,
  });
});

test("the outgoing guard admits a real exception unchanged and drops undeclared dollar fields", () => {
  const { core, sent } = harness();
  core.captureException(failing("disk full"), { source: "renderer", level: "error" });
  const [message] = sent;

  const cleaned = validateOutgoingEvent({
    event: message!.event,
    properties: { ...message!.properties, $email: "jane.doe@example.com", $ip: "192.0.2.1", $exception_secret: "private" },
  });

  assert.ok(cleaned);
  assert.deepEqual(cleaned.properties, message!.properties);
});

test("the outgoing guard rejects an exception whose fields were not built by the sanitizer", () => {
  const { core, sent } = harness();
  core.captureException(failing("disk full"), { source: "main", level: "error" });
  const valid = sent[0]!.properties;
  const [entry] = valid.$exception_list as { stacktrace: { frames: Record<string, unknown>[] } }[];
  const withFrame = (frame: Record<string, unknown>) => [{ ...entry, stacktrace: { type: "raw", frames: [frame] } }];

  for (const properties of [
    { ...valid, $exception_list: withFrame({ platform: "node:javascript", filename: "/Users/jane/secret.js", function: "f", in_app: false }) },
    { ...valid, $exception_list: [{ ...entry, extra: "private content" }, { nope: true }] },
    { ...valid, $exception_level: "private" },
    { ...valid, $exception_fingerprint: "jane.doe@example.com" },
    { ...valid, $exception_list: undefined },
  ]) {
    assert.equal(validateOutgoingEvent({ event: "$exception", properties }), null);
  }
});

test("the outgoing guard keeps a listed system error code on a server's report and nowhere else", () => {
  const report = (source: "server" | "main" | "renderer", value: string) => {
    const { core, sent } = harness();
    core.captureSanitizedException(
      { errors: [{ type: "Error", value, frames: [] }], fingerprint: "0123456789abcdef0123456789abcdef" },
      { source, level: "fatal" },
    );
    const [message] = sent;
    const checked = validateOutgoingEvent({ event: message!.event, properties: message!.properties });
    return (checked?.properties?.$exception_list as { value: string }[])[0]!.value;
  };

  assert.equal(report("server", "EACCES"), "EACCES");
  assert.equal(report("server", "ECONNRESET"), "ECONNRESET");
  assert.equal(report("main", "EACCES"), WITHHELD_MESSAGE);
  assert.equal(report("renderer", "ENOSPC"), WITHHELD_MESSAGE);
  for (const text of ["ACME_MERGER_Q3", "EVERYONE_KNOWS_BOB", "eacces", "EACCES acme-merger-q3.md"]) {
    assert.equal(report("server", text), WITHHELD_MESSAGE);
  }
});

test("server_started passes with a known launch and is dropped with anything else", () => {
  const { core, sent } = harness({ superProperties: { ...SUPER, surface: "server" } });
  assert.equal(core.track("server_started", { launch: "service" }), true);
  assert.equal(sent[0]!.properties.launch, "service");
  assert.equal(sent[0]!.properties.surface, "server");
  const checked = validateOutgoingEvent({ event: sent[0]!.event, properties: sent[0]!.properties });
  assert.equal(checked?.properties?.launch, "service");

  const argument = { launch: "/Users/jane/secret-plan.json" } as unknown as { launch: "service" };
  assert.equal(core.track("server_started", argument), false);
  assert.equal(sent.length, 1);
});

test("the outgoing guard rejects events outside the registry", () => {
  assert.equal(validateOutgoingEvent({ event: "$identify", properties: {} }), null);
  assert.equal(validateOutgoingEvent({ event: "$pageview", properties: {} }), null);
  assert.equal(validateOutgoingEvent({ event: "$exception", properties: { source: "main", level: "error" } }), null);
});

test("browser_element_grabbed and browser_grab_sent pass content-free props and reject invalid or free-text fields", () => {
  const { core, sent } = harness();
  const untyped = core.track as (event: string, props: Record<string, unknown>) => boolean;

  assert.equal(
    untyped("browser_element_grabbed", {
      kind: "react",
      source: "toolbar",
      pageUrl: "https://private.example/app",
      selector: ".secret-card",
    }),
    true,
  );
  assert.equal(
    core.track("browser_element_grabbed", { kind: "dom", source: "shortcut" }),
    true,
  );
  assert.equal(
    untyped("browser_element_grabbed", { kind: "vue", source: "toolbar" }),
    false,
  );
  assert.equal(
    untyped("browser_element_grabbed", { kind: "react", source: "menu" }),
    false,
  );

  assert.equal(
    untyped("browser_grab_sent", {
      count_bucket: "2-3",
      with_screenshot: true,
      html: "<div>secret</div>",
    }),
    true,
  );
  assert.equal(
    untyped("browser_grab_sent", { count_bucket: "99", with_screenshot: false }),
    false,
  );
  assert.equal(
    untyped("browser_grab_sent", { count_bucket: "1" }),
    false,
  );

  assert.equal(sent.length, 3);
  assert.equal(sent[0]!.event, "browser_element_grabbed");
  assert.equal(sent[0]!.properties.kind, "react");
  assert.equal(sent[0]!.properties.source, "toolbar");
  assert.equal("pageUrl" in sent[0]!.properties, false);
  assert.equal("selector" in sent[0]!.properties, false);
  assert.ok(validateOutgoingEvent(sent[0]!));

  assert.equal(sent[2]!.event, "browser_grab_sent");
  assert.equal(sent[2]!.properties.count_bucket, "2-3");
  assert.equal(sent[2]!.properties.with_screenshot, true);
  assert.equal("html" in sent[2]!.properties, false);
  assert.ok(validateOutgoingEvent(sent[2]!));
});

test("floating Quick Chat events accept allowlisted enums/booleans and drop invalid payloads", () => {
  const { core, sent } = harness();
  assert.equal(core.track("floating_chat_opened", { source: "hotkey" }), true);
  assert.equal(core.track("floating_chat_expanded", { during_stream: true, was_ephemeral: true }), true);
  assert.equal(core.track("floating_chat_promoted", { target: "workspace" }), true);
  assert.equal(sent.length, 3);
  assert.equal(sent[0]!.properties.source, "hotkey");
  assert.equal(sent[1]!.properties.during_stream, true);
  assert.equal(sent[1]!.properties.was_ephemeral, true);
  assert.equal(sent[2]!.properties.target, "workspace");

  // Unknown enum values and extra free-text fields must be dropped or stripped.
  assert.equal(
    core.track("floating_chat_opened", { source: "secret" } as unknown as { source: "hotkey" }),
    false,
  );
  assert.equal(
    core.track("floating_chat_promoted", { target: "/Users/dev/secret" } as unknown as { target: "chats" }),
    false,
  );
  assert.equal(sent.length, 3);
});

test("Create Images events accept only anonymous enums and buckets and strip free-text fields", () => {
  const { core, sent } = harness();
  const untyped = core.track as (event: string, props: Record<string, unknown>) => boolean;

  assert.equal(core.track("create_images_opened", {}), true);
  assert.equal(
    untyped("create_images_workflow_created", {
      template: "starter",
      title: "Secret product launch",
      prompt: "do not send",
    }),
    true,
  );
  assert.equal(
    untyped("create_images_run_started", {
      scope: "all",
      node_count_bucket: "4-10",
      model: "flux-pro",
      path: "/Users/dev/img.png",
    }),
    true,
  );
  assert.equal(core.track("create_images_run_completed", { outcome: "succeeded" }), true);
  assert.equal(core.track("create_images_imported", { source: "workflow-json" }), true);
  assert.equal(core.track("create_images_imported", { source: "chat" }), true);
  assert.equal(core.track("create_images_imported", { source: "archive" }), true);

  // Invalid enum values are rejected.
  assert.equal(untyped("create_images_workflow_created", { template: "/Users/dev/secret" }), false);
  assert.equal(untyped("create_images_run_started", { scope: "everything", node_count_bucket: "1" }), false);
  assert.equal(untyped("create_images_run_started", { scope: "all", node_count_bucket: "99" }), false);
  assert.equal(untyped("create_images_run_completed", { outcome: "exploded" }), false);
  assert.equal(untyped("create_images_imported", { source: "clipboard-secret" }), false);

  assert.equal(sent.length, 7);
  assert.equal("title" in sent[1]!.properties, false);
  assert.equal("prompt" in sent[1]!.properties, false);
  assert.equal("model" in sent[2]!.properties, false);
  assert.equal("path" in sent[2]!.properties, false);
  for (const message of sent) {
    assert.ok(validateOutgoingEvent(message), message.event);
  }
});
