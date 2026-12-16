import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { $bytes } from "../bytes.mjs";
import { $listArray } from "../list.mjs";
import { sys_parse_request_head, sys_parse_response_head } from "../../std/http.mjs";

const bytesOf = (text) => new TextEncoder().encode(text);
const PLAIN = { r: "\r", n: "\n", t: "\t", "\\": "\\" };
const unescape = (text) => {
  const chars = text.replace(/\\(?:x(..)|(.))/g, (_, hex, c) =>
    hex === undefined ? PLAIN[c] : String.fromCharCode(parseInt(hex, 16)),
  );
  return Uint8Array.from(chars, (c) => c.charCodeAt(0));
};
const escape = (text) => text.replaceAll("\\", "\\\\").replaceAll("\t", "\\t");

const outcome = (kind, data) => {
  const parse = kind === "request" ? sys_parse_request_head : sys_parse_response_head;
  const { t, f0 } = parse($bytes(data));
  if (t === 1) return `err ${f0.f0} ${f0.f1}`;
  if (f0.t === 1) return "partial";
  const { f0: first, f1: headers, f2: length } = f0.f0;
  const shown = $listArray(headers).map(({ f0, f1 }) => ` ${f0}=[${escape(f1)}]`);
  return `ok ${length} ${typeof first === "string" ? escape(first) : first}${shown.join("")}`;
};

test("the heads of http_heads.txt have their results", () => {
  const lines = readFileSync(new URL("./http_heads.txt", import.meta.url), "utf8")
    .split("\n")
    .filter((line) => line !== "" && !line.startsWith("#"));
  assert.ok(lines.length > 100);
  for (let i = 0; i < lines.length; i += 2) {
    const [, kind, input] = /^(\w+) (.*)$/.exec(lines[i]);
    assert.equal(outcome(kind, unescape(input)), lines[i + 1], lines[i]);
  }
});

test("a head has at most 64 KiB", () => {
  const first = "HTTP/1.1 200 OK\r\n";
  const head = (length) => first + "a: " + "x".repeat(length - first.length - 7) + "\r\n\r\n";
  const tooLong = "err 431 the head is over 64 KiB";
  assert.match(outcome("response", bytesOf(head(65_536) + "body")), /^ok 65536 200 a=/);
  assert.equal(outcome("response", bytesOf(head(65_537))), tooLong);
  assert.equal(outcome("response", bytesOf(head(65_540).slice(0, 65_536))), "partial");
  assert.equal(outcome("response", bytesOf(head(65_540).slice(0, 65_537))), tooLong);
  const many = first + "a:\n".repeat(16_000) + "\n";
  assert.match(outcome("response", bytesOf(many)), new RegExp(`^ok ${many.length} 200 a=`));
});
