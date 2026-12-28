import { test } from "node:test";
import assert from "node:assert/strict";
import { total } from "./src/cart.js";
import { discountFor } from "./src/discounts.js";

test("fixed", () => assert.equal(total([{ price: 3.5, qty: 2 }], "FIVEOFF"), 2));
test("floor at zero", () => assert.equal(total([{ price: 1, qty: 1 }], "FIVEOFF"), 0));
test("percent", () => assert.equal(total([{ price: 9.99, qty: 3 }], "SAVE10"), 26.97));
test("none", () => assert.equal(total([{ price: 0.1, qty: 3 }]), 0.3));
test("discount cents", () => assert.equal(discountFor("FIVEOFF", 10000), 500));
