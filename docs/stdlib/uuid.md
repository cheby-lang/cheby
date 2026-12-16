# `std::uuid`

UUIDs as [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562) defines them: random ones of version 4, name-based ones of version 5, time-ordered ones of version 7, their text, their 16 bytes and their JSON (D-2124, D-2137). In the form `cheby doc` prints:

```cheby
pub type Uuid
```

- **`Uuid`.** 128 bits. It is opaque: a record written in Cheby that holds the bits in two `U64` halves, so it is exact on JS too (D-2124, ADR-0030). It satisfies `Show` through [`show`](#show), `Compare` through [`compare`](#compare) and `json::ToJson` through [`to_json`](#to_json), so `"{id}"`, `a < b` and `json::list(ids)` work.
- **Versions.** [`v4`](#v4) makes random UUIDs, [`v5`](#v5) makes the same UUID for the same name in a namespace, and [`v7`](#v7) makes UUIDs whose first 48 bits are the time in milliseconds, so they sort by when they were made, which suits database keys and logs (D-2124, D-2137). [`parse`](#parse), [`from_bytes`](#from_bytes) and the other readers take UUIDs of any version.
- **Random bits.** Both versions draw their random bits from [`std::random`](random.md)'s host functions, and [`v7`](#v7) reads [`time::now`](time.md#now). So under [`random::with_generator`](random.md#with_generator) and [`time::fixed_clock`](time.md#fixed_clock) in context, a test gets the same UUIDs on every run and every target (D-2125, D-2126).
- **Not for secrets.** [`std::random`](random.md) makes no promise of cryptographic strength, and RFC 9562 §8 says that a UUID must not be used as a security capability, such as a session token or a password reset link.
- **Repeats under a seeded stream.** Each [`context::with`](context.md#with) of one captured context starts its stream from the same generator ([`random::with_generator`](random.md#with_generator), item 3), so under a seeded stream, jobs run under one captured context, such as those of a worker pool, make the same UUIDs. Without a seeded stream every draw takes fresh bits from the host, and this never happens (D-2125).
- **Equality, hashing and printing.** Two UUIDs are `==` when their 128 bits are, and they hash alike. Debug printing writes the text of [`show`](#show), as in `Some(017f22e2-79b0-7cc3-98c4-dc0c0c07398f)`, through the standard-library-only attribute of D-342 (§3.13, D-2128).
- **Written in Cheby.** The module has no kernels of its own. [`v5`](#v5) hashes with [`std::digest`](digest.md), whose kernels run in constants, so it works on Windows only from M6 (D-2130, D-2136, D-2137). Everything except [`v4`](#v4) and [`v7`](#v7) runs in constants, and reaching those two while computing a constant is E0077, because they read a kernel and the context (D-537, D-2124). It runs on JS unchanged.
- **The name `uuid`.** A module that imports `std::uuid` cannot use `uuid` as the name of a local or a parameter, since a binding must not have the name of an imported module (D-062, D-1053). `id` is the name the examples use.
- **Tier.** The module is in tier 4, and shipped before M4's JS runtime, as `std::secret` did (D-1901, D-2124).

Every function costs O(1). The costs are informative.

## Constants

### `nil`

```cheby
pub const nil: Uuid = Uuid { high: 0, low: 0 }
```

The Nil UUID, all 128 bits zero, `00000000-0000-0000-0000-000000000000`. It is the smallest UUID (D-2129).

### `max_value`

```cheby
pub const max_value: Uuid = Uuid { high: u64::max_value, low: u64::max_value }
```

The Max UUID, all 128 bits one, `ffffffff-ffff-ffff-ffff-ffffffffffff`. It is the largest UUID. The name follows `int::max_value` (D-2129).

```cheby
test "nil and max_value are the ends of the order" {
  assert uuid::show(uuid::nil) == "00000000-0000-0000-0000-000000000000"
  assert uuid::show(uuid::max_value) == "ffffffff-ffff-ffff-ffff-ffffffffffff"
  let assert Ok(id) = uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398f")
  assert uuid::nil < id
  assert id < uuid::max_value
}
```

### `dns`, `url`, `oid`, `x500`

```cheby
pub const dns: Uuid = Uuid { high: 0x6BA7_B810_9DAD_11D1, low: 0x80B4_00C0_4FD4_30C8 }
pub const url: Uuid = Uuid { high: 0x6BA7_B811_9DAD_11D1, low: 0x80B4_00C0_4FD4_30C8 }
pub const oid: Uuid = Uuid { high: 0x6BA7_B812_9DAD_11D1, low: 0x80B4_00C0_4FD4_30C8 }
pub const x500: Uuid = Uuid { high: 0x6BA7_B814_9DAD_11D1, low: 0x80B4_00C0_4FD4_30C8 }
```

The four namespaces of RFC 9562 for [`v5`](#v5): fully qualified domain names, URLs, ISO object identifiers and X.500 distinguished names, `6ba7b810-9dad-11d1-80b4-00c04fd430c8`, `6ba7b811-…`, `6ba7b812-…` and `6ba7b814-…` (D-2137). Any other UUID works as a namespace too.

## Making UUIDs

### `v4`

```cheby
pub fn v4() -> Uuid
```

Returns a new random UUID of version 4 (D-2125). Its bits are four draws of `random::int_between(0, 0xFFFF_FFFF)`, each giving 32 bits in order from the first byte, with the version field set to `4` and the variant to RFC 9562's `10`, so 122 bits are random. Under a seeded stream in context the draws are the stream's, so the UUID is the same on every run (D-1048).

```cheby
test "v4 writes its version and variant" {
  let id = uuid::v4()
  assert uuid::version(id) == 4
  let variant_digit = string::slice(uuid::show(id), 19, 20)
  assert list::contains(["8", "9", "a", "b"], variant_digit)
  assert uuid::timestamp(id) == None
  assert uuid::v4() != uuid::v4()
}

test "v4 draws from the seeded stream in context" {
  let first = random::with_generator(random::from_seed(42), uuid::v4)
  let again = random::with_generator(random::from_seed(42), uuid::v4)
  assert first == again
  assert uuid::show(first) == "2feb6e95-b266-4103-930f-9f520e4ae394"
}

test "each with of one captured context repeats its UUIDs" {
  use <- random::with_generator(random::from_seed(7))
  let captured = context::capture()
  let first = context::with(captured, uuid::v4)
  let second = context::with(captured, uuid::v4)
  assert first == second
}
```

### `v5`

```cheby
pub fn v5(namespace: Uuid, name: String) -> Uuid
```

Returns the UUID of version 5 for `name` in `namespace`: the first 16 bytes of the SHA-1 hash of the namespace's 16 bytes followed by the UTF-8 bytes of `name`, with the version `5` and RFC 9562's variant written over them (D-2137). The same namespace and name give the same UUID in every program and every language that follows RFC 9562, so it names a thing without a table of names. SHA-1's collisions do not matter here, but a UUID of version 5 hides nothing: anyone who guesses the name can check it. It runs in constants.

```cheby
test "v5 gives the UUIDs of other implementations" {
  assert uuid::show(uuid::v5(uuid::dns, "python.org")) == "886313e1-3b8a-5372-9b90-0c9aee199e5d"
  assert uuid::show(uuid::v5(uuid::dns, "www.example.com")) ==
    "2ed6657d-e927-568b-95e1-2665a8aea6a2"
  assert uuid::version(uuid::v5(uuid::url, "https://cheby-lang.org")) == 5
}
```

### `v7`

```cheby
pub fn v7() -> Uuid
```

Returns a new UUID of version 7 (D-2126). Let `t` be the span from the Unix epoch to `time::now()`, which reads the clock in context.

1. The first 48 bits are the whole milliseconds of `t`.
2. The version field is `7`.
3. The 12 bits after it are the fraction of the millisecond, the nanoseconds of `t` after its whole milliseconds times 4096, divided by 1,000,000 and rounded down. This is RFC 9562's method 3. So two UUIDs made in one millisecond sort by time to about 244 ns on native. On JS, whose clock has milliseconds only, the fraction is `0`, and such UUIDs sort by their random bits.
4. The variant is RFC 9562's `10`, and the last 62 bits are random: two draws as in [`v4`](#v4), the first one high, with the top two bits replaced.

A `t` before the epoch counts as `0` milliseconds with fraction `0`, and a `t` of 2⁴⁸ milliseconds or more, after the year 10889, counts as 2⁴⁸−1 milliseconds with fraction `4095`, the nearest point that 48 bits hold. Only a clock provided in context can give either, and `v7` never panics (D-297).

```cheby
test "v7 writes the clock in context" {
  let at = time::from_unix(duration::seconds(1_645_557_742))
  use <- context::provide(time::clock, time::fixed_clock(at))
  let id = uuid::v7()
  assert uuid::version(id) == 7
  assert uuid::timestamp(id) == Some(at)
  assert string::starts_with(uuid::show(id), "017f22e2-79b0-7000-")
}

test "v7 under a seeded stream and a fixed clock is the same on every run" {
  let since_epoch = duration::add(
    duration::seconds(1_645_557_742),
    duration::nanoseconds(123_456_789),
  )
  use <- context::provide(time::clock, time::fixed_clock(time::from_unix(since_epoch)))
  let id = random::with_generator(random::from_seed(42), uuid::v7)
  assert uuid::show(id) == "017f22e2-7a2b-774f-afeb-6e95b266f103"
}

test "v7 clamps a clock outside its 48 bits" {
  fn at(seconds) {
    let point = time::from_unix(duration::seconds(seconds))
    use <- context::provide(time::clock, time::fixed_clock(point))
    uuid::v7()
  }
  assert uuid::timestamp(at(-5)) == Some(time::from_unix(duration::zero))
  assert string::slice(uuid::show(at(-5)), 0, 18) == "00000000-0000-7000"
  assert string::slice(uuid::show(at(300_000_000_000)), 0, 18) == "ffffffff-ffff-7fff"
}
```

## Text

### `show`

```cheby
pub fn show(id: Uuid) -> String
```

Returns the UUID as 32 lowercase hex digits in groups of 8, 4, 4, 4 and 12, joined by `-`, the form of RFC 9562 (D-2127). It makes `Uuid` satisfy `Show` (§8.8). [`parse`](#parse) reads it back.

```cheby
test "show writes lowercase groups" {
  let assert Ok(id) = uuid::parse("017F22E2-79B0-7CC3-98C4-DC0C0C07398F")
  assert uuid::show(id) == "017f22e2-79b0-7cc3-98c4-dc0c0c07398f"
  assert "{id}" == "017f22e2-79b0-7cc3-98c4-dc0c0c07398f"
}
```

### `parse`

```cheby
pub fn parse(text: String) -> Result<Uuid, Nil>
```

Reads a UUID of any version written in one of four forms, with hex digits in either case (D-2127):

| Form                         | Example                                         |
| ---------------------------- | ----------------------------------------------- |
| hyphenated, as `show` writes | `017f22e2-79b0-7cc3-98c4-dc0c0c07398f`          |
| 32 digits                    | `017f22e279b07cc398c4dc0c0c07398f`              |
| hyphenated, in braces        | `{017f22e2-79b0-7cc3-98c4-dc0c0c07398f}`        |
| hyphenated, as a URN         | `urn:uuid:017f22e2-79b0-7cc3-98c4-dc0c0c07398f` |

The prefix `urn:uuid:` may be in either case too. These are the forms that Rust's `uuid` crate and Go's `google/uuid` read.

- **Fails:** `Err(Nil)` for every other text, such as one with whitespace, hyphens in other places, braces around 32 digits, parentheses, or a prefix other than `urn:uuid:`.

```cheby
test "parse reads four forms in either case" {
  let assert Ok(id) = uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398f")
  assert uuid::parse("017F22E2-79B0-7CC3-98C4-DC0C0C07398F") == Ok(id)
  assert uuid::parse("017f22e279b07cc398c4dc0c0c07398f") == Ok(id)
  assert uuid::parse("\{017f22e2-79b0-7cc3-98c4-dc0c0c07398f}") == Ok(id)
  assert uuid::parse("urn:uuid:017f22e2-79b0-7cc3-98c4-dc0c0c07398f") == Ok(id)
  assert uuid::parse("URN:UUID:017f22e2-79b0-7cc3-98c4-dc0c0c07398f") == Ok(id)
}

test "parse rejects every other text" {
  assert uuid::parse("") == Err(Nil)
  assert uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398") == Err(Nil)
  assert uuid::parse("017f22e279b0-7cc3-98c4-dc0c0c07398f-") == Err(Nil)
  assert uuid::parse(" 017f22e2-79b0-7cc3-98c4-dc0c0c07398f") == Err(Nil)
  assert uuid::parse("\{017f22e279b07cc398c4dc0c0c07398f}") == Err(Nil)
  assert uuid::parse("(017f22e2-79b0-7cc3-98c4-dc0c0c07398f)") == Err(Nil)
  assert uuid::parse("uuid:017f22e2-79b0-7cc3-98c4-dc0c0c07398f") == Err(Nil)
}
```

## Bytes

### `to_bytes`

```cheby
pub fn to_bytes(id: Uuid) -> bytes::Bytes
```

Returns the 16 bytes of the UUID, in the order of its text, which is RFC 9562's network order (D-2129).

### `from_bytes`

```cheby
pub fn from_bytes(data: bytes::Bytes) -> Result<Uuid, Nil>
```

Reads a UUID from 16 bytes in the order of its text, whatever its version and variant (D-2129).

- **Fails:** `Err(Nil)` when `data` does not hold exactly 16 bytes.

```cheby
test "bytes are in the order of the text" {
  let assert Ok(id) = uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398f")
  let data = uuid::to_bytes(id)
  assert hex::encode(data) == "017f22e279b07cc398c4dc0c0c07398f"
  assert uuid::from_bytes(data) == Ok(id)
  assert uuid::from_bytes(bytes::slice(data, 0, 15)) == Err(Nil)
  assert uuid::from_bytes(bytes::push(data, 0)) == Err(Nil)
}
```

## Fields

### `version`

```cheby
pub fn version(id: Uuid) -> Int
```

Returns the version field, the four bits that start the third group of the text, from 0 to 15, whatever the variant (D-2129). The Nil UUID gives `0` and the Max UUID `15`.

```cheby
test "version reads the version field" {
  let assert Ok(random_example) = uuid::parse("919108f7-52d1-4320-9bac-f847db4148a8")
  assert uuid::version(random_example) == 4
  assert uuid::version(uuid::nil) == 0
  assert uuid::version(uuid::max_value) == 15
}
```

### `timestamp`

```cheby
pub fn timestamp(id: Uuid) -> Option<time::Timestamp>
```

Returns the time that a UUID of version 7 holds, its first 48 bits as milliseconds since the Unix epoch, and `None` for any other version or a variant other than RFC 9562's `10` (D-2129). It ignores the 12 bits after the version, which hold the fraction of a millisecond in UUIDs from [`v7`](#v7), and random bits in those of other generators.

```cheby
test "timestamp reads the milliseconds of version 7" {
  let assert Ok(id) = uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398f")
  let written = time::parse("2022-02-22T19:22:22Z")
  assert uuid::timestamp(id) == result::to_option(written)
  assert uuid::timestamp(uuid::nil) == None
}
```

## Order

### `compare`

```cheby
pub fn compare(a: Uuid, b: Uuid) -> Order
```

Orders UUIDs by their 128 bits as an unsigned number, which is the order of their bytes and of their text from [`show`](#show), so UUIDs of version 7 sort by time (D-2128). It makes `Uuid` satisfy `Compare` (§8.7), so `<` and `list::sort` work.

```cheby
test "a UUID debug-prints as its text" {
  let found = Some(uuid::nil)
  assert "{found:?}" == "Some(00000000-0000-0000-0000-000000000000)"
}
```

## JSON

### `to_json`

```cheby
pub fn to_json(id: Uuid) -> json::Value
```

Returns the UUID as a JSON string of the text of [`show`](#show). It makes `Uuid` satisfy `json::ToJson`, so a record field of type `Uuid` encodes with the generated code (§13.11.1, D-2129).

### `decoder`

```cheby
pub fn decoder() -> decode::Decoder<Uuid>
```

A decoder of a JSON string that [`parse`](#parse) reads (D-2129).

- **Fails:** with `expected` set to `"String"` for a value that is not a string, and to `"Uuid"` for a string that `parse` rejects. The placeholder is [`nil`](#nil) (D-322).

```cheby
test "a UUID is a JSON string" {
  let assert Ok(id) = uuid::parse("017f22e2-79b0-7cc3-98c4-dc0c0c07398f")
  let text = json::to_string(uuid::to_json(id))
  assert text == "\"017f22e2-79b0-7cc3-98c4-dc0c0c07398f\""
  assert json::parse(text, uuid::decoder()) == Ok(id)
  let problem = decode::Error { expected: "Uuid", found: "String", path: [] }
  assert json::parse("\"not a uuid\"", uuid::decoder()) == Err(json::Decode([problem]))
}
```

## Not in this module

Each of these can be added later without breaking a program:

- version 3, from a namespace and a name, which needs MD5 (D-2131);
- versions 1, 6 and 8, and the variant field as a value of its own;
- a seeded `next_v4(generator)` that returns the next generator, for pure code and constants (D-2125);
- a counter that keeps UUIDs of version 7 made in one millisecond in order under a fixed clock (D-2126).
