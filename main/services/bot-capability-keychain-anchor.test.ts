import assert from "node:assert/strict";
import test from "node:test";
import {
  botCapabilityKeychainAccountForCanonicalRoot,
  botCapabilitySecurityInteractiveWrite,
  createBotCapabilityKeychainAnchor,
  createBotCapabilityKeychainBootstrapMarker,
  createTelegramBotBindingKeychainAnchor,
  createTelegramBotBindingKeychainBootstrapMarker,
  type BotCapabilitySecurityCommand,
} from "./bot-capability-keychain-anchor.js";

const TEST_ACCOUNT = botCapabilityKeychainAccountForCanonicalRoot(
  "/private/aiden-test-profile",
);
const DEFAULT_KEYCHAIN = {
  exitCode: 0,
  stdout: '    "/Users/test/Library/Keychains/login.keychain-db"\n',
  stderr: "",
};
const keychainExists = async () => true;

test("production Keychain writes use bounded interactive hex without argv secrets", () => {
  const value = '{"signed":"authority-value"}';
  const command = botCapabilitySecurityInteractiveWrite(
    [
      "add-generic-password",
      "-U",
      "-a",
      TEST_ACCOUNT,
      "-s",
      "com.aiden.bot-capability.test.v1",
      "-w",
    ],
    value,
  );
  assert.match(
    command,
    /^add-generic-password -U -a user-data:[a-f0-9]{64} -s com\.aiden\.bot-capability\.test\.v1 -X [a-f0-9]+\n$/u,
  );
  assert.equal(command.includes(value), false);
  assert.equal(command.includes(Buffer.from(value, "utf8").toString("hex")), true);
  assert.throws(
    () => botCapabilitySecurityInteractiveWrite(
      ["add-generic-password", "-a", "unsafe account", "-w"],
      value,
    ),
    /write command is invalid/u,
  );
});

test("Keychain authority sends its value only through bounded stdin", async () => {
  let stored: string | null = null;
  const calls: Array<{ args: readonly string[]; stdin?: string }> = [];
  const command: BotCapabilitySecurityCommand = async (args, stdin) => {
    calls.push({ args, ...(stdin === undefined ? {} : { stdin }) });
    if (args[0] === "default-keychain") return DEFAULT_KEYCHAIN;
    if (args[0] === "find-generic-password") {
      return stored === null
        ? { exitCode: 44, stdout: "", stderr: "item could not be found" }
        : { exitCode: 0, stdout: `${stored}\n`, stderr: "" };
    }
    assert.equal(args[args.length - 1], "-w");
    assert.ok(stdin);
    stored = stdin;
    return { exitCode: 0, stdout: "", stderr: "" };
  };
  const anchor = createBotCapabilityKeychainAnchor({
    account: TEST_ACCOUNT,
    command,
    keychainExists,
  });
  const value = '{"signed":"authority-value"}';
  await anchor.store(value, null);
  assert.equal(await anchor.load(), value);
  assert.equal(
    calls.some(({ args }) => args.includes(value)),
    false,
  );
  assert.deepEqual(
    calls
      .filter(({ args }) => args[0] === "add-generic-password")
      .map(({ stdin }) => stdin),
    [value],
  );
});

test("Keychain authority uses compare-before-store and fails closed on command errors", async () => {
  const conflict = createBotCapabilityKeychainAnchor({
    account: TEST_ACCOUNT,
    command: async () => ({ exitCode: 0, stdout: "current\n", stderr: "" }),
  });
  await assert.rejects(conflict.store("next", null), /changed outside/u);

  const unavailable = createBotCapabilityKeychainAnchor({
    account: TEST_ACCOUNT,
    command: async () => ({ exitCode: 1, stdout: "", stderr: "denied" }),
  });
  await assert.rejects(unavailable.load(), /unavailable/u);
});

test("canonical user-data roots isolate distinct authority and bootstrap marker items", async () => {
  const values = new Map<string, string>();
  const calls: Array<{ args: string[]; stdin?: string }> = [];
  const command: BotCapabilitySecurityCommand = async (args, stdin) => {
    calls.push({ args: [...args], ...(stdin === undefined ? {} : { stdin }) });
    const accountIndex = args.indexOf("-a") + 1;
    const account = args[accountIndex];
    const serviceIndex = args.indexOf("-s") + 1;
    const service = args[serviceIndex];
    assert.ok(account);
    assert.ok(service);
    const item = `${service}/${account}`;
    if (args[0] === "default-keychain") return DEFAULT_KEYCHAIN;
    if (args[0] === "find-generic-password") {
      const stored = values.get(item);
      return stored === undefined
        ? { exitCode: 44, stdout: "", stderr: "item could not be found" }
        : { exitCode: 0, stdout: `${stored}\n`, stderr: "" };
    }
    assert.ok(stdin);
    values.set(item, stdin);
    return { exitCode: 0, stdout: "", stderr: "" };
  };
  const productionAccount = botCapabilityKeychainAccountForCanonicalRoot(
    "/Users/test/Library/Application Support/Aiden Agent",
  );
  const developmentAccount = botCapabilityKeychainAccountForCanonicalRoot(
    "/Users/test/Library/Application Support/Aiden Agent Dev",
  );
  assert.notEqual(productionAccount, developmentAccount);
  assert.equal(
    productionAccount,
    botCapabilityKeychainAccountForCanonicalRoot(
      "/Users/test/Library/Application Support/../Application Support/Aiden Agent",
    ),
  );

  const production = createBotCapabilityKeychainAnchor({
    account: productionAccount,
    command,
    keychainExists,
  });
  const development = createBotCapabilityKeychainAnchor({
    account: developmentAccount,
    command,
    keychainExists,
  });
  const productionMarker = createBotCapabilityKeychainBootstrapMarker({
    account: productionAccount,
    command,
    keychainExists,
  });
  const developmentMarker = createBotCapabilityKeychainBootstrapMarker({
    account: developmentAccount,
    command,
    keychainExists,
  });
  const telegramBindings = createTelegramBotBindingKeychainAnchor({
    account: productionAccount,
    command,
    keychainExists,
  });
  const telegramBootstrap = createTelegramBotBindingKeychainBootstrapMarker({
    account: productionAccount,
    command,
    keychainExists,
  });
  const productionProof = "a".repeat(64);
  const developmentProof = "b".repeat(64);
  await production.store("production-head", null);
  await development.store("development-head", null);
  await productionMarker.store(
    { phase: "pending", keyProof: productionProof },
    null,
  );
  await productionMarker.store(
    { phase: "consumed", keyProof: productionProof },
    { phase: "pending", keyProof: productionProof },
  );
  await developmentMarker.store(
    { phase: "pending", keyProof: developmentProof },
    null,
  );
  await telegramBindings.store("7:" + "c".repeat(64), null);
  await telegramBootstrap.store("consumed", null);
  await developmentMarker.store(
    { phase: "consumed", keyProof: developmentProof },
    { phase: "pending", keyProof: developmentProof },
  );
  assert.equal(await production.load(), "production-head");
  assert.equal(await development.load(), "development-head");
  assert.deepEqual(await productionMarker.load(), {
    phase: "consumed",
    keyProof: productionProof,
  });
  assert.deepEqual(await developmentMarker.load(), {
    phase: "consumed",
    keyProof: developmentProof,
  });
  assert.equal(await telegramBindings.load(), "7:" + "c".repeat(64));
  assert.equal(await telegramBootstrap.load(), "consumed");
  assert.equal(values.size, 6);
  assert.equal(
    new Set([...values.keys()].map((key) => key.split("/", 1)[0])).size,
    4,
  );
  const secrets = [
    "production-head",
    "development-head",
    `pending:${productionProof}`,
    `consumed:${productionProof}`,
    `pending:${developmentProof}`,
    `consumed:${developmentProof}`,
    "7:" + "c".repeat(64),
    "consumed",
  ];
  assert.ok(
    calls.every(({ args }) =>
      secrets.every((secret) => !args.includes(secret)),
    ),
  );
  assert.ok(
    calls
      .filter(({ args }) => args[0] === "add-generic-password")
      .every(
        ({ args, stdin }) => args[args.length - 1] === "-w" && Boolean(stdin),
      ),
  );
});

test("bootstrap marker rejects corrupt values and non-monotonic transitions", async () => {
  let stored: string | null = null;
  const command: BotCapabilitySecurityCommand = async (args, stdin) => {
    if (args[0] === "default-keychain") return DEFAULT_KEYCHAIN;
    if (args[0] === "find-generic-password") {
      return stored === null
        ? { exitCode: 44, stdout: "", stderr: "item could not be found" }
        : { exitCode: 0, stdout: `${stored}\n`, stderr: "" };
    }
    assert.ok(stdin);
    stored = stdin;
    return { exitCode: 0, stdout: "", stderr: "" };
  };
  const marker = createBotCapabilityKeychainBootstrapMarker({
    account: TEST_ACCOUNT,
    command,
    keychainExists,
  });
  const proof = "c".repeat(64);
  await assert.rejects(
    marker.store({ phase: "consumed", keyProof: proof }, null),
    /transition is invalid/u,
  );
  stored = "pending:not-a-proof";
  await assert.rejects(marker.load(), /marker is invalid/u);
});

test("Keychain writes fail closed without prompting when no default keychain exists", async () => {
  const scenarios: Array<{
    name: string;
    defaultKeychain: { exitCode: number; stdout: string; stderr: string };
    exists: boolean;
  }> = [
    {
      name: "isolated HOME without a keychain search domain",
      defaultKeychain: {
        exitCode: 1,
        stdout: "",
        stderr: "security: SecKeychainCopyDomainDefault user: A default keychain could not be found.",
      },
      exists: true,
    },
    {
      name: "default keychain file missing on disk",
      defaultKeychain: DEFAULT_KEYCHAIN,
      exists: false,
    },
    {
      name: "unparseable default keychain output",
      defaultKeychain: { exitCode: 0, stdout: "login.keychain-db\n", stderr: "" },
      exists: true,
    },
  ];
  for (const scenario of scenarios) {
    const calls: string[][] = [];
    const checked: string[] = [];
    const command: BotCapabilitySecurityCommand = async (args) => {
      calls.push([...args]);
      if (args[0] === "default-keychain") return scenario.defaultKeychain;
      if (args[0] === "find-generic-password") {
        return { exitCode: 44, stdout: "", stderr: "item could not be found" };
      }
      assert.fail(`${scenario.name}: unexpected ${args[0]}`);
    };
    const anchor = createBotCapabilityKeychainAnchor({
      account: TEST_ACCOUNT,
      command,
      keychainExists: async (file) => {
        checked.push(file);
        return scenario.exists;
      },
    });
    await assert.rejects(anchor.store("next", null), /could not be updated/u, scenario.name);
    assert.deepEqual(
      calls.find(([verb]) => verb === "default-keychain"),
      ["default-keychain", "-d", "user"],
      scenario.name,
    );
    assert.equal(
      calls.some(([verb]) => verb === "add-generic-password"),
      false,
      scenario.name,
    );
    if (scenario.name === "default keychain file missing on disk") {
      assert.deepEqual(checked, ["/Users/test/Library/Keychains/login.keychain-db"]);
    }
  }
});

test("repeated Keychain writes resolve the default keychain once while its file exists", async () => {
  let stored: string | null = null;
  let present = true;
  const verbs: string[] = [];
  const command: BotCapabilitySecurityCommand = async (args, stdin) => {
    verbs.push(args[0]!);
    if (args[0] === "default-keychain") return DEFAULT_KEYCHAIN;
    if (args[0] === "find-generic-password") {
      return stored === null
        ? { exitCode: 44, stdout: "", stderr: "item could not be found" }
        : { exitCode: 0, stdout: `${stored}\n`, stderr: "" };
    }
    stored = stdin ?? null;
    return { exitCode: 0, stdout: "", stderr: "" };
  };
  const anchor = createBotCapabilityKeychainAnchor({
    account: TEST_ACCOUNT,
    command,
    keychainExists: async () => present,
  });
  await anchor.store("one", null);
  await anchor.store("two", "one");
  await anchor.store("three", "two");
  assert.equal(await anchor.load(), "three");
  assert.equal(verbs.filter((verb) => verb === "default-keychain").length, 1);

  present = false;
  await assert.rejects(anchor.store("four", "three"), /could not be updated/u);
  assert.equal(verbs.filter((verb) => verb === "default-keychain").length, 2, "a vanished keychain file re-resolves instead of prompting");
  assert.equal(await anchor.load(), "three");
});
