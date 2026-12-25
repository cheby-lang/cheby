import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import * as bigint from "../../std/bigint.mjs";
import * as bytes from "../../std/bytes.mjs";
import * as digest from "../../std/digest.mjs";
import * as random from "../../std/random.mjs";
import * as string from "../../std/string.mjs";
import { $bytes, $bytesEqual, $emptyBytes, $u8 } from "../bytes.mjs";
import { $compareText, $debug, $equal, $hash } from "../generic.mjs";
import { $listOf, $listToArray } from "../list.mjs";
import { $isSpace } from "../string.mjs";
import { $lowercase, $uppercase } from "../unicode_text.mjs";
import { random as randomFrom } from "./support.mjs";

// scalars.test.mjs compares the results with those of native. Here is what
// that cannot show: sharing, values that stay as they are, and the host.

const bytesOf = (...values) => bytes.from_list($listOf(values));
const arrayOf = (data) => [...$u8(data)];
const hex = (data) => Buffer.from($u8(data)).toString("hex");

test("an append leaves every value as it is", () => {
  const draw = randomFrom(1);
  // Values with what they must hold, each made from one before it.
  const made = [[bytes.new(), []]];
  for (let i = 0; i < 3000; i++) {
    const [data, array] = made[draw(4) ? made.length - 1 : draw(made.length)];
    const [other, otherArray] = made[draw(made.length)];
    const value = draw(256);
    const start = draw(array.length + 2);
    const end = draw(array.length + 2);
    switch (draw(7)) {
      case 0:
        if (array.length > 2000) break;
        made.push([bytes.append(data, other), [...array, ...otherArray]]);
        break;
      case 1:
        made.push([bytes.slice(data, start, end), array.slice(start, end)]);
        break;
      case 2:
        made.push([bytes.push_u16_be(data, 0x1234), [...array, 0x12, 0x34]]);
        break;
      case 3:
        made.push([bytes.push_i32_le(data, -2), [...array, 254, 255, 255, 255]]);
        break;
      case 4:
        made.push([bytes.push_u64_be(data, 0x01020304n), [...array, 0, 0, 0, 0, 1, 2, 3, 4]]);
        break;
      default:
        made.push([bytes.push(data, value), [...array, value]]);
    }
  }
  for (const [data, array] of made) {
    assert.equal(bytes.length(data), array.length);
    assert.deepEqual(arrayOf(data), array);
  }
});

test("a text of any length is reversed by code points", () => {
  for (const n of [0, 1, 64, 65, 4095, 4096, 4097, 10_000]) {
    const text = Array.from({ length: n }, (_, i) => String.fromCharCode(0x100 + (i % 0x2000))).join("");
    const expected = text.split("").reverse().join("");
    assert.equal(string.reverse(text), expected);
    assert.equal(string.reverse(text + "😀"), "😀" + expected);
  }
});

test("every integer that is pushed is read back", () => {
  const kinds = {
    i8: [-128, 127],
    u16: [0, 65535, 258],
    i16: [-32768, 32767, -2],
    u32: [0, 4294967295, 2147483648, 16909060],
    i32: [-2147483648, 2147483647, -2],
    u64: [0n, 2n ** 64n - 1n, 2n ** 63n],
    i64: [-(2n ** 63n), 2n ** 63n - 1n, -2n],
  };
  for (const [kind, values] of Object.entries(kinds)) {
    for (const order of kind === "i8" ? [""] : ["_be", "_le"]) {
      for (const value of values) {
        const data = bytes[`push_${kind}${order}`](bytesOf(9), value);
        assert.equal(bytes[`read_${kind}${order}`](data, 1).f0, value, `${kind}${order}`);
      }
    }
  }
});

test("a small part of a large array does not keep it", () => {
  const large = $bytes(new Uint8Array(1 << 20));
  assert.equal(bytes.slice(large, 5, 15).u.length, 10);
  // A large part is a view.
  assert.equal(bytes.slice(large, 5, 1 << 19).u, large.u);
});

test("bytes over a Node buffer are bytes", () => {
  const data = $bytes(Buffer.from("abc"));
  assert.equal(Object.getPrototypeOf(data.u), Uint8Array.prototype);
  assert.equal($debug(data), "bytes::from_list([0x61, 0x62, 0x63])");
  assert.equal($debug(bytes.new()), "bytes::from_list([])");
});

test("equal bytes have equal hashes wherever they lie", () => {
  const whole = bytesOf(1, 2, 3, 4, 5, 6, 7, 1, 2, 3, 4, 5);
  const [a, b] = [bytes.slice(whole, 0, 5), bytes.slice(whole, 7, 12)];
  assert.ok($equal(a, b, ""));
  assert.equal($hash(a), $hash(b));
  assert.ok(!$equal(a, bytes.slice(whole, 0, 4), ""));
  assert.notEqual($hash(bytesOf(0)), $hash(bytesOf(0, 0)));
});

test("a search takes linear time", () => {
  const data = $bytes(new Uint8Array(1 << 20));
  const part = bytes.push($bytes(new Uint8Array(1 << 16)), 1);
  assert.equal(bytes.index_of(data, part, 0).t, 1);
});

test("the bytes of a big integer are those of native", () => {
  const value = bigint.parse_base("-18446744073709551617", 10).f0.f0;
  assert.equal(bytes.length(value), 17);
  assert.deepEqual(arrayOf(value), [1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
  // The same value from bytes that hold no `BigInt`.
  const copy = bytes.from_list(bytes.to_list(value));
  assert.equal(bigint.show(0, copy), "-18446744073709551617");
  assert.ok($equal(value, copy, "") && $equal(copy, value, ""));
  assert.ok($bytesEqual(value, copy));
  assert.equal($hash(value), $hash(copy));
  assert.equal($debug(value), $debug(copy));
});

test("the order of text is that of its code points", () => {
  const texts = ["", "a", "ab", "b", "\ud7ff", "\ue000", "\uffff", "\u{10000}", "\u{10ffff}"];
  for (const [i, a] of texts.entries()) {
    for (const [k, b] of texts.entries()) {
      assert.equal(Math.sign($compareText(a, b)), Math.sign(i - k), `${i} ${k}`);
      assert.equal(string.compare(a, b).t, Math.sign(i - k) + 1);
    }
  }
});

test("the host maps the case of the scripts left to it as the tables do", () => {
  // The last code point needs the tables, so they map all of the text.
  const byTables = (map, c) => map(c + "\u{1e943}").slice(0, -2);
  for (let i = 0; i < 0xd7a4; i++) {
    const c = String.fromCharCode(i);
    if (c === "Σ") continue;
    assert.equal($uppercase(c), byTables($uppercase, c), i.toString(16));
    assert.equal($lowercase(c), byTables($lowercase, c), i.toString(16));
  }
});

test("white space is the 25 code points of White_Space", () => {
  let count = 0;
  for (let c = 0; c < 0x10000; c++) if ($isSpace(c)) count++;
  assert.equal(count, 25);
});

test("no kernel gives a lone surrogate", () => {
  assert.equal(string.slice("a😀b", 1, 2), "😀");
  assert.equal(string.pad_start("", 3, "a😀"), "a😀a");
  assert.equal(string.split_once("😀a", "").f0.f0, "😀");
  assert.equal(string.from_code_point_values($listOf([0xd83d, 0xde00])).t, 1);
  assert.equal(string.from_bytes(bytesOf(0xed, 0xa0, 0x80)).t, 1);
});

test("a byte order mark stays", () => {
  const data = bytes.from_string("\ufeffa");
  assert.equal(string.from_bytes(data).f0, "\ufeffa");
  assert.equal(string.from_byte_range(data, 0, 4), "\ufeffa");
});

// @decisions: D-2302
test("a hasher is a value", () => {
  const read = (hasher, text) => digest.sys_update(hasher, bytes.from_string(text));
  const hashOf = (text) => hex(digest.sys_hash(256, bytes.from_string(text)));
  const start = read(digest.sys_new(256), "a");
  const [left, right] = [read(start, "b"), read(start, "c")];
  assert.equal(hex(digest.sys_finish(start)), hashOf("a"));
  assert.equal(hex(digest.sys_finish(left)), hashOf("ab"));
  assert.equal(hex(digest.sys_finish(right)), hashOf("ac"));
  assert.equal(hex(digest.sys_finish(left)), hashOf("ab"));
  assert.equal($debug(start), "<Hasher>");
});

test("an HMAC in pieces is that of the whole", () => {
  const data = bytes.from_string("hello, world");
  for (const code of [1, 256, 384, 512]) {
    for (const length of [0, 1, 64, 65, 128, 129, 300]) {
      const key = $bytes(new Uint8Array(length).fill(7));
      let hasher = digest.sys_new_hmac(code, key);
      hasher = digest.sys_update(hasher, bytes.slice(data, 0, 5));
      hasher = digest.sys_update(hasher, bytes.slice(data, 5, 12));
      assert.equal(hex(digest.sys_finish(hasher)), hex(digest.sys_hmac(code, key, data)));
    }
  }
});

// A hash outside a run panics there (D-2459).
// @decisions: D-2302, D-2459
test("a browser gives the same digests", () => {
  const script = fileURLToPath(new URL("digest_browser.mjs", import.meta.url));
  const { stdout, stderr } = spawnSync(process.execPath, [script], { encoding: "utf8" });
  const data = bytes.from_string("hello, world");
  const expected = [1, 256, 384, 512].flatMap((code) => {
    const hash = hex(digest.sys_hash(code, data));
    const keyed = (key) => hex(digest.sys_hmac(code, bytes.from_string(key), data));
    return [hash, hash, keyed("key"), keyed("key"), keyed("")];
  });
  expected.push("digest::hash waits for the host, and a constant cannot wait on this host");
  expected.push(
    "std::digest needs crypto.subtle, which a browser gives only to a page over HTTPS or from localhost",
  );
  assert.deepEqual(stdout.trim().split("\n"), expected, stderr);
});

test("digests are compared whole", () => {
  assert.ok(digest.sys_equal(bytesOf(1, 2), bytesOf(1, 2)));
  assert.ok(!digest.sys_equal(bytesOf(1, 2), bytesOf(1, 3)));
  assert.ok(!digest.sys_equal(bytesOf(1, 2), bytesOf(1)));
});

test("a CRC32 goes on from another", () => {
  const data = bytes.from_string("123456789");
  assert.equal(digest.sys_crc32_update(0, data), 0xcbf43926);
  const before = digest.sys_crc32_update(0, bytes.slice(data, 0, 4));
  assert.equal(digest.sys_crc32_update(before, bytes.slice(data, 4, 9)), 0xcbf43926);
});

test("random words are 64 bits and differ", () => {
  const words = Array.from({ length: 1000 }, () => random.host_bits());
  assert.ok(words.every((word) => BigInt.asUintN(64, word) === word));
  assert.equal(new Set(words).size, words.length);
});

test("joining puts the separator between parts", () => {
  const parts = string.split("a,b,c", ",");
  assert.deepEqual($listToArray(parts), ["a", "b", "c"]);
  assert.equal(string.join(parts, "--"), "a--b--c");
  assert.equal(string.join($listOf([]), "--"), "");
  assert.equal(bytes.length(bytes.concat($listOf([$emptyBytes, bytesOf(1), bytesOf(2, 3)]))), 3);
});
