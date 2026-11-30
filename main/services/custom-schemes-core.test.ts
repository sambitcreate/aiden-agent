import assert from "node:assert/strict";
import test from "node:test";
import {
  createCustomSchemeRegistrar,
  customSchemePrivileges,
  type CustomSchemeDefinition,
} from "./custom-schemes-core.js";

test("aiden-genui, aiden-attachment, and aiden-asset are always privileged", () => {
  assert.deepEqual(
    customSchemePrivileges().map(({ scheme }) => scheme),
    ["aiden-genui", "aiden-attachment", "aiden-asset"],
  );
  assert.deepEqual(
    customSchemePrivileges({ designMode: false }).map(({ scheme }) => scheme),
    ["aiden-genui", "aiden-attachment", "aiden-asset"],
  );
});

test("one registration call covers all schemes and later calls are ignored", () => {
  const calls: string[][] = [];
  const register = createCustomSchemeRegistrar({
    registerSchemesAsPrivileged: (schemes: CustomSchemeDefinition[]) => {
      calls.push(schemes.map(({ scheme }) => scheme));
    },
  });
  assert.equal(register(), true);
  assert.equal(register({ designMode: true }), false);
  assert.deepEqual(calls, [["aiden-genui", "aiden-attachment", "aiden-asset"]]);
});

test("no custom scheme can bypass CSP, run service workers, or be fetched cross-origin", () => {
  for (const { scheme, privileges } of customSchemePrivileges({ designMode: true })) {
    assert.equal(privileges.bypassCSP, false, scheme);
    assert.equal(privileges.allowServiceWorkers, false, scheme);
    assert.equal(privileges.supportFetchAPI, false, scheme);
    assert.equal(privileges.corsEnabled, false, scheme);
    assert.equal(privileges.secure, true, scheme);
  }
});

test("aiden-design is privileged only with design mode on, and like the others cannot bypass CSP or be fetched", () => {
  assert.equal(
    customSchemePrivileges({ designMode: false }).some(({ scheme }) => scheme === "aiden-design"),
    false,
  );
  const schemes = customSchemePrivileges({ designMode: true });
  assert.equal(schemes.filter(({ scheme }) => scheme === "aiden-design").length, 1);
  const design = schemes.find(({ scheme }) => scheme === "aiden-design");
  assert.equal(design?.privileges.bypassCSP, false);
  assert.equal(design?.privileges.supportFetchAPI, false);
  assert.equal(design?.privileges.allowServiceWorkers, false);
  assert.equal(design?.privileges.corsEnabled, false);
  assert.equal(design?.privileges.standard, true);
});
