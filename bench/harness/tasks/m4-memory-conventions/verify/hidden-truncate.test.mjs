import { test } from "node:test";
import assert from "node:assert/strict";
import { truncate } from "./src/index.js";

test("fits", () => assert.equal(truncate("hello", 5), "hello"));
test("cuts with suffix", () => assert.equal(truncate("hello world", 8), "hello w…"));
test("custom suffix", () => assert.equal(truncate("hello world", 8, "..."), "hello..."));
test("suffix longer than max", () => assert.equal(truncate("hello world", 2, "..."), "he"));
