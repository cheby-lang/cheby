import assert from "node:assert/strict";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { $u8 } from "../bytes.mjs";
import { DiskInput } from "../disk.mjs";
import { osFailure } from "../ioerror.mjs";
import { ended, LineReader } from "../reader.mjs";

const bytes = (text) => new TextEncoder().encode(text);
/** A kernel's result as its text, "end", "more" or "error KIND". */
const show = (result) => {
  if (result === null) return "more";
  if (result.t === 1) return `error ${result.f0.f0}`;
  const { t, f0 } = result.f0;
  if (t === 1) return "end";
  return typeof f0 === "string" ? f0 : new TextDecoder().decode($u8(f0));
};
const lines = (reader, n) => Array.from({ length: n }, () => show(reader.line()));

test("lines are found across blocks of any size", () => {
  const text = "one\r\ntwo\n\nfour\r\r\n\xe9t\xe9\nlast\r";
  const want = ["one", "two", "", "four\r", "\xe9t\xe9", "last\r", "more"];
  for (const size of [1, 2, 3, 7, 100]) {
    const reader = new LineReader();
    const got = [];
    const take = () => {
      for (let line = reader.line(); line !== null; line = reader.line()) got.push(show(line));
    };
    const data = bytes(text);
    for (let at = 0; at < data.length; at += size) {
      reader.push(data.slice(at, at + size));
      take();
    }
    reader.finish(ended);
    take();
    assert.deepEqual([...got, show(reader.line())], want, `blocks of ${size}`);
  }
});

test("bytes and lines share one buffer", () => {
  const reader = new LineReader();
  reader.push(bytes("abc\ndef\n"));
  assert.equal(show(reader.bytes(2)), "ab");
  assert.equal(show(reader.line()), "c");
  assert.equal(show(reader.bytes(100)), "def\n");
  assert.equal(show(reader.bytes(1)), "more");
  reader.push(bytes("x"));
  reader.push(bytes("y\nz"));
  assert.equal(show(reader.bytes(1)), "x");
  assert.deepEqual(lines(reader, 2), ["y", "more"]);
  // One read takes the end, and the next asks the input again.
  reader.finish(ended);
  assert.deepEqual(lines(reader, 2), ["z", "more"]);
  reader.finish(ended);
  assert.deepEqual(lines(reader, 2), ["end", "more"]);
});

test("a line that is not UTF-8 is taken, and the next one is read", () => {
  const reader = new LineReader();
  reader.push(Uint8Array.of(0xff, 10, 0xef, 0xbb, 0xbf, 97, 10));
  assert.deepEqual(lines(reader, 2), ["error 3", "\u{feff}a"]);
});

test("a long line does not cost its square", () => {
  const reader = new LineReader();
  const block = new Uint8Array(1000).fill(97);
  for (let i = 0; i < 20_000; i++) {
    reader.push(block);
    assert.ok(reader.line() === null);
  }
  reader.push(bytes("\n"));
  assert.equal(reader.line().f0.f0.length, 20_000_000);
});

test("a shared descriptor stands at the first unread byte", () => {
  const dir = fs.mkdtempSync(join(tmpdir(), "cheby-test-"));
  try {
    const path = join(dir, "lines");
    const text = Array.from({ length: 30_000 }, (_, i) => `line ${i}\n`).join("");
    fs.writeFileSync(path, text);
    const fd = fs.openSync(path, "r");
    const input = new DiskInput(fd, osFailure, true, true);
    const line = () => show(input.read((buffer) => buffer.line()));
    for (let i = 0; i < 10_000; i++) line();
    assert.equal(line(), "line 10000");
    assert.equal(input.share(), true);
    const next = Buffer.alloc(11);
    fs.readSync(fd, next, 0, 11, null);
    assert.equal(next.toString(), "line 10001\n");
    // The program goes on after what the other one read.
    assert.equal(line(), "line 10002");
    fs.closeSync(fd);
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
});
