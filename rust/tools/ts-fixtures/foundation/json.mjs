// Byte goldens for aiden-json: what JSON.parse + JSON.stringify, Number#toFixed, Math.round
// and String(n) produce on this Node, for the Rust golden test
// rust/crates/aiden-json/tests/fixtures.rs. Read-only over the repo; writes one fixture.

import { fileURLToPath } from "node:url";
import { preflight } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

preflight();

// Inputs are JSON texts, so lone surrogates and key order are exercised through JSON.parse.
const documents = [
  ["unicode", String.raw`{"emoji":"😀","escaped":"😀","cjk":"漢字","rtl":"שלום","nbsp":" ","ls":"  "}`],
  ["lone surrogates", String.raw`["\ud800","\udfff","a\ud83db","\ude00\ud83d","\ud83d😀"]`],
  ["controls and escapes", String.raw`{"c":"\u0000\u0001\u001f\u007f\b\f\n\r\t","q":"\"\\\/"}`],
  ["floats", "[0.1,0.2,0.30000000000000004,1e21,1e-7,1.5e-7,123456789012345680000,5e-324,1.7976931348623157e308,-0,0.000001,1e300,2.5,-1.25e-10]"],
  ["large integers", "[9007199254740991,9007199254740993,18446744073709551615,-9007199254740993,1e16,12345678901234567890123]"],
  ["key order", `{"b":1,"a":2,"10":3,"2":4,"01":5,"-1":6,"4294967294":7,"4294967295":8,"a":9,"":10}`],
  ["nesting", `{"x":[{"y":{"z":[[],{},[{}]]}}],"e":[],"o":{}}`],
  ["duplicate keys", `{"k":1,"j":2,"k":3}`],
  ["whitespace", " \t\n\r{ \"a\" : [ 1 , 2 ] } \n"],
];

const parsed = documents.map(([name, text]) => {
  const value = JSON.parse(text);
  return {
    name,
    input: text,
    stringify: JSON.stringify(value),
    pretty: JSON.stringify(value, null, 2),
    tabs: JSON.stringify(value, null, "\t"),
  };
});

const numbers = [
  0, -0, 1, -1, 0.5, 1.5, 2.5, -2.5, 1.005, 1.45, 1.55, 9.995, 99.5, 0.1, 0.2, 0.3, 1 / 3, 2 / 3, 123.456, 1e-7,
  1.23e-5, 1e20, 1e21, 5e-324, 1.7976931348623157e308, 0.49999999999999994, 4503599627370495.5, 12.4, 999.95, 1234.5678,
];
const FIXED_DIGITS = [0, 1, 2, 3, 5, 10, 20];
const formatting = numbers.map((n) => ({
  // String(n) round-trips exactly; -0 is spelled out because String(-0) is "0".
  input: Object.is(n, -0) ? "-0" : String(n),
  string: String(n),
  fixed: FIXED_DIGITS.map((digits) => n.toFixed(digits)),
  round: Object.is(Math.round(n), -0) ? "-0" : String(Math.round(n)),
}));

const path = writeFixture("foundation", "json-corpus.json", fileURLToPath(import.meta.url), {
  fixedDigits: FIXED_DIGITS,
  documents: parsed,
  numbers: formatting,
});
console.log(`wrote ${path}`);
