---
status: accepted
date: 2026-12-20
log: D-2559
---

# JSON encoders write text

An encoder of `std::json` gives a `json::Json`, an opaque value that already holds the JSON text of what it encodes. `json::object([("id", json::int(record.id)), …])` builds the text of an object from the text of its members, and `json::to_string` gives it back. `json::Value` stays for documents of unknown shape (D-2562).

Until now an encoder built a `json::Value` tree, and `json::to_string` walked it to write the text. Every document was built twice, as a tree and as text, and in `json_roundtrip` the encoding side was half of the 13.7 million allocations of each pass (D-1788). Text fragments remove the tree and the second walk, and a `Json` is valid JSON by construction, since only the encoders make one.

## Considered options

- One buffer threaded through `begin_object`, `key`, values and `end_object`: the fewest allocations, since a unique buffer grows in place, but a missing `end_object` writes invalid JSON unless the buffer also tracks its nesting.
- A faster `to_string` over `json::Value`: no new names, and the tree and its walk stay.

## Consequences

- `ToJson` changes to `fn to_json(Self) -> json::Json`, so every `to_json` of std and of user code changes its return type, and the code action writes the new form (D-2563).
- A `Json` has no structure left. Pretty printing re-indents the text in one scan (D-2561), and nothing can look inside a `Json` once it is built.
- `json::Value` and `json::Json` are two types where there was one. `json::from_value` goes from the first to the second, and nothing goes back.
