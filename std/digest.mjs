// The kernels of std/digest.cheby: SHA-1, the SHA-2 family and HMAC by the
// host (D-2130), a comparison in constant time, and CRC32.
//
// Node, Deno and Bun hash at once with node:crypto. A browser hashes with
// crypto.subtle, which gives a `Promise` and takes the whole input, so a
// kernel waits there and a hasher keeps what it read until `finish` (D-2133).

import { $bytes, $concatBytes, $u8 } from "../runtime-js/bytes.mjs";
import { $builtin } from "../runtime-js/host.mjs";
import { $unknown } from "../runtime-js/num.mjs";
import { $Handle, $Panic } from "../runtime-js/rt.mjs";
import { $await, checkMade } from "../runtime-js/sched.mjs";

const crypto = $builtin("crypto");

// The algorithms by the codes of std/digest.cheby.
const NAMES = { 1: "sha1", 256: "sha256", 384: "sha384", 512: "sha512" };
const SUBTLE_NAMES = { 1: "SHA-1", 256: "SHA-256", 384: "SHA-384", 512: "SHA-512" };

/** The length of the block that HMAC pads a key to. */
const blockLength = (code) => (code > 256 ? 128 : 64);

// In browsers

/** The browser's hashing, which only a page from a secure origin has. */
const subtle = () => {
  const found = globalThis.crypto?.subtle;
  if (found === undefined) {
    throw new $Panic(
      "std::digest needs crypto.subtle, which a browser gives only to a page over HTTPS or from localhost",
      $unknown,
    );
  }
  return found;
};

const toBytes = (buffer) => $bytes(new Uint8Array(buffer));

const subtleHash = (code, data) =>
  $await(subtle().digest(SUBTLE_NAMES[code], $u8(data)).then(toBytes), "digest::hash", $unknown);

const subtleHmac = (code, key, data) => {
  const host = subtle();
  const hash = SUBTLE_NAMES[code];
  // Some hosts refuse an empty key. Zeros pad every key (RFC 2104), so one
  // zero is the same key.
  const raw = key.n === 0 ? new Uint8Array(1) : $u8(key);
  const signed = host
    .importKey("raw", raw, { name: "HMAC", hash }, false, ["sign"])
    .then((imported) => host.sign("HMAC", imported, $u8(data)))
    .then(toBytes);
  return $await(signed, "digest::hmac", $unknown);
};

// Hashes at once

export const sys_hash = (code, data) => {
  if (crypto === null) return subtleHash(code, data);
  return $bytes(crypto.createHash(NAMES[code]).update($u8(data)).digest());
};

export const sys_hmac = (code, key, data) => {
  if (crypto === null) return subtleHmac(code, key, data);
  return $bytes(crypto.createHmac(NAMES[code], $u8(key)).update($u8(data)).digest());
};

// Hashers

/**
 * A hasher is a value: `update` makes a new one and leaves this one as it
 * is. Native changes it in place when nobody else holds it. A kernel here
 * cannot tell, because it borrows its arguments, and a copy of the host's
 * state takes less than a microsecond.
 *
 * `inner` is the host's hash, which read the key's inner padding first in an
 * HMAC. `outer` is the hash that read the outer padding, or null without a
 * key. Node's own HMAC cannot be copied.
 */
class Hasher extends $Handle {
  constructor(inner, outer) {
    super();
    this.inner = inner;
    this.outer = outer;
  }
  update(data) {
    return new Hasher(this.inner.copy().update($u8(data)), this.outer);
  }
  finish() {
    const digest = this.inner.copy().digest();
    return $bytes(this.outer === null ? digest : this.outer.copy().update(digest).digest());
  }
}

/**
 * A hasher in a browser: the key of an HMAC or null, and the pieces it read,
 * the last one first.
 */
class Keeper extends $Handle {
  constructor(code, key, pieces) {
    super();
    this.code = code;
    this.key = key;
    this.pieces = pieces;
  }
  update(data) {
    return new Keeper(this.code, this.key, { data, before: this.pieces });
  }
  finish() {
    const parts = [];
    for (let piece = this.pieces; piece !== null; piece = piece.before) parts.push(piece.data);
    const data = $concatBytes(parts.reverse());
    return this.key === null ? subtleHash(this.code, data) : subtleHmac(this.code, this.key, data);
  }
}

Hasher.prototype.$name = "Hasher";
Keeper.prototype.$name = "Hasher";

export const sys_new = (code) =>
  crypto === null ? new Keeper(code, null, null) : new Hasher(crypto.createHash(NAMES[code]), null);

export const sys_new_hmac = (code, key) => {
  if (crypto === null) return new Keeper(code, key, null);
  const name = NAMES[code];
  const block = new Uint8Array(blockLength(code));
  // A key longer than a block is hashed first (RFC 2104).
  block.set(key.n > block.length ? crypto.createHash(name).update($u8(key)).digest() : $u8(key));
  const padded = (byte) => crypto.createHash(name).update(block.map((b) => b ^ byte));
  return new Hasher(padded(0x36), padded(0x5c));
};

export const sys_update = (hasher, data) => {
  checkMade(hasher);
  return hasher.update(data);
};
export const sys_finish = (hasher) => {
  checkMade(hasher);
  return hasher.finish();
};

// Comparing

/** It looks at every pair of bytes, so its time tells only the length (D-2134). */
export const sys_equal = (a, b) => {
  if (a.n !== b.n) return false;
  let difference = 0;
  for (let i = 0; i < a.n; i++) difference |= a.u[a.s + i] ^ b.u[b.s + i];
  return difference === 0;
};

// CRC32 (D-2135)

/**
 * Four tables of the reflected polynomial 0xEDB88320, so that one step takes
 * four bytes: table `k` is for a byte that `k` others follow.
 */
const crcTables = () => {
  const tables = new Int32Array(1024);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    tables[i] = c;
  }
  for (let i = 256; i < 1024; i++) {
    const c = tables[i - 256];
    tables[i] = tables[c & 255] ^ (c >>> 8);
  }
  return tables;
};
const crc = { tables: null };

export const sys_crc32_update = (before, data) => {
  if (crc.tables === null) crc.tables = crcTables();
  const { tables } = crc;
  const { u, s, n } = data;
  const end = s + n;
  let c = ~before;
  let i = s;
  for (; i + 4 <= end; i += 4) {
    c ^= u[i] | (u[i + 1] << 8) | (u[i + 2] << 16) | (u[i + 3] << 24);
    c =
      tables[768 + (c & 255)] ^
      tables[512 + ((c >>> 8) & 255)] ^
      tables[256 + ((c >>> 16) & 255)] ^
      tables[c >>> 24];
  }
  for (; i < end; i++) c = tables[(c ^ u[i]) & 255] ^ (c >>> 8);
  return ~c >>> 0;
};
