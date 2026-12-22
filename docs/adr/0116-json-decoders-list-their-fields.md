---
status: accepted
date: 2026-12-22
log: D-2874
---

# JSON decoders list their fields

An object is decoded by `decode::object1` to `decode::object8`, given a function that builds the value and one field for each of its parameters: `decode::object3(fn(name, age, tags) { Person { name, age, tags } }, decode::field("name", decode::string()), …)`. The `use` chain of `decode::field` and `decode::optional_field` goes.

A decoder that lists its fields before the object is read can read each member once: it compares the key in place with its fields' names, decodes the value into that field's slot, and skips the rest. A `use` chain learns which field it wants only as it runs, so reading it in one pass needs either a probe of the chain, which must keep values of different types in one plan, or a stream that keeps the members it passed over and reads the object again when a key repeats (D-2872). The spike F3.1 measured both on `json_roundtrip` (D-2873): the listed fields took 0.7 times the chain's time and allocated less than half as often, and 0.8 times with the kernels that std would use.

## Considered options

- The `use` chain read in one pass (A): every decoder written today keeps working, but it stays at 5.8 times Rust with the kernels, and at 13 times when no object comes in the chain's order.
- Both: two APIs freeze at 1.0 (D-2563).

## Consequences

- Every decoder of an object is written again, by hand or by "Generate JSON functions" (D-2878), and example 011 changes with F4.
- A record with more than eight fields is read by two object decoders joined by `decode::map2`, which reads the object twice (D-2877).
- A field whose decoder depends on an earlier field's value is read by `decode::then` over the object, which also reads it twice.
- Every decoder also reads a `json::Value`, so `json::decode_value` reads a tree without building another one (D-2876).
