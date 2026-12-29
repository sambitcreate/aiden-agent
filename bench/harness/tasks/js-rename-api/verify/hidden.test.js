import { test } from "node:test";
import assert from "node:assert/strict";
import * as api from "./src/index.js";
test("renamed", () => {
  assert.equal(typeof api.getUser, "function");
  assert.equal(api.getUsr, undefined);
  assert.deepEqual(api.getUser(1), { id: 1, name: "Ada" });
  assert.equal(api.getUser(42), null);
  assert.equal(api.greet(3), "Hello, stranger!");
  assert.equal(api.report([1, 2]), "Ada,Linus");
});
