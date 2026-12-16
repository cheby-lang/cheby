# `std::digest`

Hashes, message authentication codes and checksums of `Bytes`: SHA-1 and the SHA-2 family, HMAC over each of them, a comparison that takes the same time whatever the bytes hold, and CRC32 (D-2130). In the form `cheby doc` prints:

```cheby
pub exposed type Algorithm {
  Sha1,
  Sha256,
  Sha384,
  Sha512,
}

pub type Hasher
```

- **`Algorithm`.** The algorithms of [`hash`](#hash), [`hmac`](#hmac), [`new`](#new) and [`new_hmac`](#new_hmac), so code can choose one at run time (D-2131).
- **SHA-1 is for old formats.** Two different inputs with the same SHA-1 hash can be made on purpose (SHAttered, 2017), so SHA-1 must not protect against someone who chooses the input, as a signature or a content address of uploads does. It is here for the formats that name it: UUIDs of version 5 ([`uuid::v5`](uuid.md#v5)), git's object names, and HMAC-SHA1 for one-time passwords, which collisions do not break (D-2131). There is no MD5, whose collisions are easier still.
- **Not for passwords.** These hashes are fast by design. A stored password needs a slow hash, such as Argon2 or scrypt, which this module does not have.
- **`Hasher`.** A hash or an HMAC in progress, for data that comes in pieces, such as a file read in parts (D-2133). It is a value: [`update`](#update) and [`finish`](#finish) leave the hasher they are given usable, so two hashes can share a start. It holds the host's state, so it is a handle: `==` and hashing panic on it, its debug text is `<Hasher>`, and no constant may hold one (§3.13, §4.5, D-233). Inside a case of a property, [`update`](#update) and [`finish`](#finish) on a hasher made outside the case panic with `a Hasher from outside the case was used inside it`, as the other handles do ([`std::property`](property.md), D-2194).
- **Results are `Bytes`.** Write them with [`hex::encode`](hex.md#encode) or [`base64::encode`](base64.md#encode). Compare a code that comes from outside with [`equal`](#equal), never `==` (D-2132, D-2134).
- **Kernels.** The module's public functions are Cheby over eight private kernels, which use `ring` on native and the host's `crypto` on JS, `node:crypto` on Node and Bun and `crypto.subtle` in browsers, in `./digest.mjs` (D-986, D-2130). The kernels are effect-free and give the same bytes on every target, so constants may run them (D-537, D-2136).
- **In a browser.** `crypto.subtle` exists only on a page served over HTTPS or from the machine itself. On any other page every function that hashes panics with a message that says so, while `crc32`, `crc32_update`, `equal` and `output_length` work (D-2302). Hashing suspends the fiber there, since the browser answers with a `Promise`, and a `Hasher` keeps its bytes until `finish`.
- **Windows.** Until M6, every function that hashes ends the program on Windows with a fatal runtime error, as `std::net` and `std::http` do there (D-714, D-983, D-2130). `crc32`, `crc32_update`, `equal` and `output_length` work.
- **Tier.** The module is in tier 4, and shipped on native before M4's JS side (D-2130).

The costs are informative. Hashing costs O(n) in the length of the data.

## Hashes

### `hash`

```cheby
pub fn hash(algorithm: Algorithm, data: bytes::Bytes) -> bytes::Bytes
```

Returns the hash of `data` with `algorithm`, [`output_length(algorithm)`](#output_length) bytes long (D-2132).

```cheby
test "hash gives the standard digests" {
  let abc = bytes::from_string("abc")
  assert hex::encode(digest::hash(digest::Sha1, abc)) == "a9993e364706816aba3e25717850c26c9cd0d89d"
  assert hex::encode(digest::hash(digest::Sha256, abc)) ==
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  assert hex::encode(digest::hash(digest::Sha256, bytes::new())) ==
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
}
```

### `output_length`

```cheby
pub fn output_length(algorithm: Algorithm) -> Int
```

Returns the number of bytes of `algorithm`'s hash and HMAC: 20 for SHA-1, and 32, 48 and 64 for SHA-256, SHA-384 and SHA-512 (D-2132).

### `hmac`

```cheby
pub fn hmac(algorithm: Algorithm, key: bytes::Bytes, data: bytes::Bytes) -> bytes::Bytes
```

Returns the HMAC of `data` under `key` with `algorithm`, as RFC 2104 defines it, `output_length(algorithm)` bytes long. A key of any length works: one longer than the algorithm's block is hashed first (D-2132).

```cheby
test "hmac gives the codes of RFC 4231 and RFC 2202" {
  let key = bytes::from_string("Jefe")
  let data = bytes::from_string("what do ya want for nothing?")
  assert hex::encode(digest::hmac(digest::Sha1, key, data)) == "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
  assert hex::encode(digest::hmac(digest::Sha256, key, data)) ==
    "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
}
```

## Hashing in pieces

### `new`

```cheby
pub fn new(algorithm: Algorithm) -> Hasher
```

Returns a hasher of `algorithm` that has read nothing (D-2133).

### `new_hmac`

```cheby
pub fn new_hmac(algorithm: Algorithm, key: bytes::Bytes) -> Hasher
```

Returns an HMAC hasher of `algorithm` under `key` that has read nothing. Its [`finish`](#finish) gives the [`hmac`](#hmac) of what it has read (D-2133).

### `update`

```cheby
pub fn update(hasher: Hasher, data: bytes::Bytes) -> Hasher
```

Returns a hasher that has read what `hasher` has read and then `data`. `hasher` itself is unchanged (D-2133).

- **Cost:** O(n) in the length of `data`. When nothing else holds `hasher`, the state is updated in place, and otherwise it is copied first, a few hundred bytes (D-525). On JS it is always copied (D-2302).

### `finish`

```cheby
pub fn finish(hasher: Hasher) -> bytes::Bytes
```

Returns the hash or HMAC of everything `hasher` has read. `hasher` is unchanged, so it may read more and finish again (D-2133).

```cheby
test "hashing in pieces gives the hash of the whole" {
  let pieces = digest::new(digest::Sha256)
    |> digest::update(_, bytes::from_string("hello"))
    |> digest::update(_, bytes::from_string(", world"))
  assert digest::finish(pieces) == digest::hash(digest::Sha256, bytes::from_string("hello, world"))
}

test "a hasher is a value" {
  let start = digest::update(digest::new(digest::Sha1), bytes::from_string("a"))
  let left = digest::update(start, bytes::from_string("b"))
  let right = digest::update(start, bytes::from_string("c"))
  assert digest::finish(left) == digest::hash(digest::Sha1, bytes::from_string("ab"))
  assert digest::finish(right) == digest::hash(digest::Sha1, bytes::from_string("ac"))
  assert "{start:?}" == "<Hasher>"
}
```

## Comparing

### `equal`

```cheby
pub fn equal(a: bytes::Bytes, b: bytes::Bytes) -> Bool
```

Returns whether `a` and `b` hold the same bytes. For two inputs of one length it takes the same time whatever they hold, so checking a code that comes from outside, such as the HMAC of a webhook, tells nothing about how much of it was right. `==` stops at the first difference. Inputs of different lengths are `False` at once, since a code's length is no secret (D-2134).

```cheby
test "equal compares the bytes" {
  let key = bytes::from_string("key")
  let expected = digest::hmac(digest::Sha256, key, bytes::from_string("message"))
  let received = digest::hmac(digest::Sha256, key, bytes::from_string("massage"))
  assert digest::equal(expected, expected)
  assert digest::equal(expected, received) == False
  assert digest::equal(expected, bytes::slice(expected, 0, 31)) == False
}
```

## Checksums

### `crc32`

```cheby
pub fn crc32(data: bytes::Bytes) -> U32
```

Returns the CRC32 of `data` with the reflected IEEE polynomial `0xEDB88320`, the one of zip, gzip and PNG (D-2135). It finds accidental changes, not deliberate ones: anyone can make data with a chosen CRC32.

### `crc32_update`

```cheby
pub fn crc32_update(crc: U32, data: bytes::Bytes) -> U32
```

Returns the CRC32 of the bytes that gave `crc` followed by `data`, so `crc32_update(crc32(a), b)` is the CRC32 of `a` followed by `b`, and `crc32_update(0, data)` is `crc32(data)` (D-2135).

```cheby
test "crc32 gives the check value and continues" {
  assert digest::crc32(bytes::from_string("123456789")) == 0xCBF4_3926
  assert digest::crc32(bytes::new()) == 0
  let first = digest::crc32(bytes::from_string("1234"))
  assert digest::crc32_update(first, bytes::from_string("56789")) == 0xCBF4_3926
}
```

## Not in this module

Each of these can be added later without breaking a program:

- MD5, SHA-3, BLAKE3 and CRC32C (D-2131, D-2135);
- password hashing, such as Argon2 or scrypt;
- hashing an `io::Source` to its end;
- signatures and encryption.
