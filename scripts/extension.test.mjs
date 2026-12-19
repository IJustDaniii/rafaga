// node --test scripts/extension.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { DEFAULTS, parseList, wants } from "../extension/settings.js";

const item = {
  url: "https://dl.ejemplo.com/a.ZIP",
  referrer: "https://ejemplo.com/",
  fileName: "a.ZIP",
  totalBytes: 50 * 1024 * 1024,
};
const decide = (settings, change) =>
  wants({ ...DEFAULTS, ...settings }, { ...item, ...change });

test("por defecto captura lo grande y deja lo pequeño", () => {
  assert.equal(decide(), true);
  assert.equal(decide({}, { totalBytes: 1000 }), false);
  assert.equal(decide({}, { totalBytes: -1 }), true);
  assert.equal(decide({ enabled: false }), false);
});

test("solo http y https", () => {
  for (const url of ["blob:https://a/1", "data:text/plain,a", "file:///c:/a", "ftp://a/b"]) {
    assert.equal(decide({}, { url }), false);
  }
});

test("tipos y dominios", () => {
  assert.equal(decide({ extensions: ["zip"] }), true);
  assert.equal(decide({ extensions: ["exe"] }), false);
  assert.equal(decide({ excludedDomains: ["ejemplo.com"] }), false);
  assert.equal(decide({ excludedDomains: ["plo.com"] }), true);
  assert.equal(decide({ excludedDomains: ["web.org"] }, { referrer: "https://www.web.org/x" }), false);
  assert.deepEqual(parseList(".ZIP, exe;*.rar zip"), ["zip", "exe", "rar"]);
});
