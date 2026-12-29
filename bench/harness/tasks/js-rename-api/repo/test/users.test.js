import { test } from "node:test";
import assert from "node:assert/strict";
import * as api from "../src/index.js";
test("greet", () => assert.equal(api.greet(1), "Hello, Ada!"));
test("report", () => assert.equal(api.report([2, 9]), "Linus,?"));
