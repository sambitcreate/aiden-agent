import { test } from "node:test";
import assert from "node:assert/strict";
import { camelCase, kebabCase } from "../src/index.js";

test("camelCase", () => assert.equal(camelCase("hello-big_world"), "helloBigWorld"));
test("kebabCase simple", () => assert.equal(kebabCase("helloWorld"), "hello-world"));
test("kebabCase acronym", () => assert.equal(kebabCase("parseHTMLString"), "parse-html-string"));
