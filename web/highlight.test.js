import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { tokenize } from "./highlight.js";

const examples = new URL("../examples/", import.meta.url);
const join = (tokens) => tokens.map(([, text]) => text).join("");
const kinds = (code) => Object.fromEntries(tokenize(code).map(([kind, text]) => [text, kind]));

test("no character gets lost", () => {
  const files = readdirSync(examples).filter((file) => file.endsWith(".loq"));
  assert.ok(files.length > 0);
  for (const file of files) {
    const code = readFileSync(new URL(file, examples), "utf8");
    assert.equal(join(tokenize(code)), code);
  }
});

test("unfinished code is kept too", () => {
  for (const code of ['"', '"{', '"{a', '"{"', '"\\', "}", "", '"{ {a: 1}["a"] } end"']) {
    assert.equal(join(tokenize(code)), code);
  }
});

test("words get their kind", () => {
  const found = kinds("let Point = size(3) # done");
  assert.equal(found.let, "keyword");
  assert.equal(found.Point, "type");
  assert.equal(found.size, "call");
  assert.equal(found["3"], "number");
  assert.equal(found["# done"], "comment");
});

test("code inside a string is code", () => {
  const found = kinds('"a {len("b")} c"');
  assert.equal(found['"a {'], "string");
  assert.equal(found.len, "call");
  assert.equal(found['"b"'], "string");
  assert.equal(found['} c"'], "string");
});
