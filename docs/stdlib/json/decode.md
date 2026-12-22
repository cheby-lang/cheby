# `std::json::decode`

Decoders, which turn a JSON value into typed data (D-320). A decoder is built from the primitive decoders below. An object's decoder lists the object's fields before it reads any, with `object1` to `object8` (D-2874, ADR-0116), so it reads each member once. `json::parse(text, decoder)` parses and decodes in one step, and `json::decode_value(value, decoder)` decodes a value already parsed (D-361). Decoders exist because an interface function cannot return `Self` without taking it, so there is no `FromJson` interface (D-209, ADR-0037). This module cannot name `json::Value` (D-145, D-361), so the decoder that keeps any part of a document as a `Value` is [`json::value`](../json.md#value) (D-1087).

```cheby
pub type Decoder<T>

pub type Field<T>

pub exposed type Error {
  expected: String,
  found: String,
  path: List<String>,
}
```

`Decoder<T>` is opaque. It decodes a `T`, from text and from a `json::Value` alike (D-2876).

`Field<T>` is opaque. It is one field of an object decoder: the name of a member, the decoder of its value, and what a missing member gives. `field` and `optional_field` make one, and `object1` to `object8` take them. A `Field` is not a `Decoder`, so a field outside an object decoder does not type-check.

`Error` describes one value that did not fit. It is `exposed`, because its fields follow from JSON's kinds, which do not change (D-304, ADR-0051).

- `expected` says what the decoder wanted. The primitive decoders give a kind name, a missing field gives `"Field"`, and `failure` gives its own text, such as `"Format"` (D-323).
- `found` names the kind of the JSON value that was there: `Null`, `Bool`, `Int`, `Float`, `String`, `Array` or `Object`, as the variants of `json::Value` are named. A missing field gives `"Nothing"` (D-323).
- `path` leads from the decoded value to the one that did not fit. Each object key is one element, and each array index is one element written in decimal, so the third book's format is `["books", "2", "format"]`. The path is `[]` when the value itself did not fit.

## How errors are reported

Decoding reports every value that did not fit, not just the first (D-322). A decoder that fails records its error and still produces a **placeholder** value of its type, and decoding goes on with that value, so later fields are checked too.

- The primitive decoders give `""`, `0`, `0.0` and `False`, `list` and `pairs` give `[]`, and `optional` gives `Some` of its decoder's placeholder.
- `failure(placeholder, expected)` gives its `placeholder`.
- A missing field gives the value its decoder produces when run on `json::Null`, with that run's errors dropped. For a missing field, and for a field read from a value that is not an object, a [`lazy`](#lazy) decoder gives its own `placeholder` instead, without making its decoder (D-1086).

Errors are reported in the order the decoder lists the values, not in the order of the text: the errors of an object's fields come in the order of the fields, and those of an array's elements from the first to the last. Members that no field reads are skipped (D-323). Of a key that repeats, only the last member's value and errors count (D-223, D-2565).

Placeholders are made only where they are needed. The functions given to a decoder may also run on values before a syntax error that `json::parse` then reports (D-2908).

```cheby
test "every value that does not fit is reported, in the order visited" {
  fn pair() -> decode::Decoder<(String, Int)> {
    decode::object2(
      fn(name, year) { (name, year) },
      decode::field("name", decode::string()),
      decode::field("year", decode::int()),
    )
  }
  let name_problem = decode::Error { expected: "String", found: "Int", path: ["name"] }
  let year_problem = decode::Error { expected: "Field", found: "Nothing", path: ["year"] }
  let text = r#"{"year_of_birth": 1920, "name": 42}"#
  assert json::parse(text, pair()) == Err(json::Decode([name_problem, year_problem]))
}
```

These placeholders need no zero value for each type (D-401).

## Primitive decoders

### `string`

```cheby
pub fn string() -> Decoder<String>
```

Decodes a JSON string.

- **Fails:** `expected: "String"` for any other kind, with the placeholder `""`.
- **Cost:** O(1). Informative.

```cheby
test "string accepts only a JSON string" {
  assert json::parse(r#""Dune""#, decode::string()) == Ok("Dune")
  let problem = decode::Error { expected: "String", found: "Null", path: [] }
  assert json::parse("null", decode::string()) == Err(json::Decode([problem]))
}
```

### `int`

```cheby
pub fn int() -> Decoder<Int>
```

Decodes a JSON number that `json::parse` read as an `Int`: one written without `.` or an exponent and within ±(2⁵³−1) (D-217, D-222). A `Float` with a whole value, such as `1965.0` or `1e3`, is not accepted, so a decoder can tell which kind it found.

- **Fails:** `expected: "Int"` for any other kind, including every `Float`, with the placeholder `0`.
- **Cost:** O(1). Informative.

```cheby
test "int accepts only numbers read as integers" {
  assert json::parse("1965", decode::int()) == Ok(1965)
  let float_problem = decode::Error { expected: "Int", found: "Float", path: [] }
  assert json::parse("1965.0", decode::int()) == Err(json::Decode([float_problem]))
  assert json::parse("1e3", decode::int()) == Err(json::Decode([float_problem]))
  assert json::parse("9007199254740992", decode::int()) == Err(json::Decode([float_problem]))
}
```

### `float`

```cheby
pub fn float() -> Decoder<Float>
```

Decodes a JSON number as a `Float`. A number read as a `Float` is returned as it is. A number read as an `Int` is converted to the nearest `Float`, which is exact within ±(2⁵³−1).

- **Fails:** `expected: "Float"` for any kind other than `Float` and `Int`, with the placeholder `0.0`.
- **Cost:** O(1). Informative.

```cheby
test "float accepts any JSON number" {
  assert json::parse("2.5", decode::float()) == Ok(2.5)
  assert json::parse("2", decode::float()) == Ok(2.0)
  let problem = decode::Error { expected: "Float", found: "String", path: [] }
  assert json::parse(r#""2.5""#, decode::float()) == Err(json::Decode([problem]))
}
```

`float` accepts an `Int`, because `JSON.stringify(1.0)` writes `1` and reading an integer as a float loses nothing, while `int` rejects every `Float` (D-402).

### `bool`

```cheby
pub fn bool() -> Decoder<Bool>
```

Decodes `true` or `false`.

- **Fails:** `expected: "Bool"` for any other kind, with the placeholder `False`.
- **Cost:** O(1). Informative.

```cheby
test "bool accepts only true and false" {
  assert json::parse("true", decode::bool()) == Ok(True)
  let problem = decode::Error { expected: "Bool", found: "Int", path: [] }
  assert json::parse("1", decode::bool()) == Err(json::Decode([problem]))
}
```

## Arrays, objects and null

### `list`

```cheby
pub fn list<T>(decoder: Decoder<T>) -> Decoder<List<T>>
```

Decodes a JSON array, running `decoder` on each element in order. An element's errors have its index added to the front of their paths.

- **Fails:** `expected: "Array"` for any other kind, with the placeholder `[]`. When elements do not fit, every one of their errors is reported, in index order, and the list holds their placeholders.
- **Cost:** O(n) in the number of elements, plus running `decoder` on each. Informative.

```cheby
test "list decodes every element and reports each that does not fit" {
  assert json::parse("[1, 2, 3]", decode::list(decode::int())) == Ok([1, 2, 3])
  let second = decode::Error { expected: "Int", found: "String", path: ["1"] }
  let fourth = decode::Error { expected: "Int", found: "Null", path: ["3"] }
  let text = r#"[1, "two", 3, null]"#
  assert json::parse(text, decode::list(decode::int())) == Err(json::Decode([second, fourth]))
  let not_array = decode::Error { expected: "Array", found: "Object", path: [] }
  assert json::parse(r"{}", decode::list(decode::int())) == Err(json::Decode([not_array]))
}
```

### `optional`

```cheby
pub fn optional<T>(decoder: Decoder<T>) -> Decoder<Option<T>>
```

Decodes `null` as `None`, and any other value as `Some` of what `decoder` gives for it. It adds nothing to the path. It handles only `null`, not a missing key: that is `optional_field`'s part.

- **Fails:** with `decoder`'s errors when the value is not `null` and `decoder` does not accept it. The placeholder is then `Some` of `decoder`'s placeholder.
- **Cost:** O(1), plus running `decoder`. Informative.

```cheby
test "optional turns null into None" {
  assert json::parse("null", decode::optional(decode::int())) == Ok(None)
  assert json::parse("5", decode::optional(decode::int())) == Ok(Some(5))
  let problem = decode::Error { expected: "Int", found: "String", path: [] }
  assert json::parse(r#""5""#, decode::optional(decode::int())) == Err(json::Decode([problem]))
}
```

### `pairs`

```cheby
pub fn pairs<T>(decoder: Decoder<T>) -> Decoder<List<(String, T)>>
```

Decodes a JSON object whose keys are data rather than field names, such as `{"en": "one", "fr": "un"}`. It returns every member in the order written, repeated keys included (D-218, D-223), with `decoder` run on each value. A value's errors have its key added to the front of their paths. `map::from_list` turns the result into a `Map`, where the last occurrence of a key wins, as it does for `field` (D-329).

- **Fails:** `expected: "Object"` for any other kind, with the placeholder `[]`. When values do not fit, every one of their errors is reported, in member order.
- **Cost:** O(n) in the number of members, plus running `decoder` on each. Informative.

```cheby
test "pairs decodes an object with any keys, in order" {
  let text = r#"{"en": "one", "fr": "un", "en": "uno"}"#
  let words = [("en", "one"), ("fr", "un"), ("en", "uno")]
  assert json::parse(text, decode::pairs(decode::string())) == Ok(words)
  let problem = decode::Error { expected: "String", found: "Int", path: ["fr"] }
  let wrong = r#"{"en": "one", "fr": 1}"#
  assert json::parse(wrong, decode::pairs(decode::string())) == Err(json::Decode([problem]))
}
```

Besides the decoders of D-320, the module has `pairs` and `map` (D-403), and [`one_of`](#one_of) and [`at`](#at) (D-1088). There is no `Map`-returning `dict`: `map::from_list` makes one from what `pairs` returns.

## Objects

### `field`

```cheby
pub fn field<T>(name: String, decoder: Decoder<T>) -> Field<T>
```

The member `name` of an object, whose value `decoder` decodes. `decoder`'s errors have `name` added to the front of their paths.

- **Fails:** `expected: "Field"`, `found: "Nothing"` and `path: [name]` when the object has no member `name`, and `decoder`'s errors when it does not accept the member. The build function then gets `decoder`'s placeholder (D-401).
- **Cost:** O(n) in the length of `name` to build. Informative.

### `optional_field`

```cheby
pub fn optional_field<T>(name: String, default: T, decoder: Decoder<T>) -> Field<T>
```

Like `field`, but a missing member gives `default` and records no error. When the member is present, `decoder` decodes it, even when its value is `null`. So `optional_field` handles only a missing key, and `null` is `decoder`'s concern: for a field that may be missing or `null`, as generated code writes for an `Option` field, pass `None` as `default` and wrap the decoder in `optional`.

- **Fails:** with `decoder`'s errors when the member is present and `decoder` does not accept it. The build function then gets `decoder`'s placeholder. When the value is not an object it gets `default`, since such a value has no members (D-485).
- **Cost:** as `field`. Informative.

```cheby
test "optional_field handles a missing key, and optional handles null" {
  let year_field = decode::optional_field("born", None, decode::optional(decode::int()))
  let born = decode::object1(fn(year) { year }, year_field)
  assert json::parse(r#"{"name": "Homer"}"#, born) == Ok(None)
  assert json::parse(r#"{"name": "Homer", "born": null}"#, born) == Ok(None)
  assert json::parse(r#"{"name": "Frank Herbert", "born": 1920}"#, born) == Ok(Some(1920))
}

test "optional_field passes null to its decoder" {
  let tags_field = decode::optional_field("tags", [], decode::list(decode::string()))
  let tags = decode::object1(fn(found) { found }, tags_field)
  assert json::parse(r"{}", tags) == Ok([])
  let problem = decode::Error { expected: "Array", found: "Null", path: ["tags"] }
  assert json::parse(r#"{"tags": null}"#, tags) == Err(json::Decode([problem]))
}
```

### `object1` to `object8`

```cheby
pub fn object1<A, R>(build: fn(A) -> R, a: Field<A>) -> Decoder<R>

pub fn object2<A, B, R>(build: fn(A, B) -> R, a: Field<A>, b: Field<B>) -> Decoder<R>

pub fn object3<A, B, C, R>(
  build: fn(A, B, C) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
) -> Decoder<R>

pub fn object4<A, B, C, D, R>(
  build: fn(A, B, C, D) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
  d: Field<D>,
) -> Decoder<R>

pub fn object5<A, B, C, D, E, R>(
  build: fn(A, B, C, D, E) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
  d: Field<D>,
  e: Field<E>,
) -> Decoder<R>

pub fn object6<A, B, C, D, E, F, R>(
  build: fn(A, B, C, D, E, F) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
  d: Field<D>,
  e: Field<E>,
  f: Field<F>,
) -> Decoder<R>

pub fn object7<A, B, C, D, E, F, G, R>(
  build: fn(A, B, C, D, E, F, G) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
  d: Field<D>,
  e: Field<E>,
  f: Field<F>,
  g: Field<G>,
) -> Decoder<R>

pub fn object8<A, B, C, D, E, F, G, H, R>(
  build: fn(A, B, C, D, E, F, G, H) -> R,
  a: Field<A>,
  b: Field<B>,
  c: Field<C>,
  d: Field<D>,
  e: Field<E>,
  f: Field<F>,
  g: Field<G>,
  h: Field<H>,
) -> Decoder<R>
```

Decode a JSON object with the fields given, one to eight of them, and build the result from their values with `build`, whose parameters come in the order of the fields (D-2874). A constructor with positional fields is such a function itself. A record of more than eight fields joins two object decoders with [`map2`](#map2).

Each member is read once (D-2875). Its key is compared with the names of the fields where it stands in the text, its value is decoded by the field that has the name, and a member that no field has is checked and skipped. When a key occurs more than once, the last member counts, and the earlier ones give neither a value nor an error (D-223, D-2565). When two fields have one name, the first of them reads the member, and the other one is missing.

- **Fails:** with the errors of each field, in the order of the fields. `expected: "Object"`, the kind found and the value's own path when the value is not an object, once, however many fields there are. In each case `build` is still called, with placeholders where there are errors (D-401, D-485).
- **Cost:** O(n) in the length of the object's text, plus running the fields' decoders, plus one comparison of names for each member and field. Informative.

#### Fields in any order

```cheby
type Author {
  name: String,
  born: Int,
}

fn author() -> decode::Decoder<Author> {
  decode::object2(
    fn(name, born) { Author { name, born } },
    decode::field("name", decode::string()),
    decode::field("born", decode::int()),
  )
}

test "an object decoder reads its fields in any order" {
  let text = r#"{"born": 1931, "died": 2019, "name": "Toni Morrison"}"#
  assert json::parse(text, author()) == Ok(Author { name: "Toni Morrison", born: 1931 })
}

test "every field is checked, and the last of repeated members counts" {
  let name_problem = decode::Error { expected: "String", found: "Int", path: ["name"] }
  let born_problem = decode::Error { expected: "Field", found: "Nothing", path: ["born"] }
  assert json::parse(r#"{"name": 42}"#, author()) ==
    Err(json::Decode([name_problem, born_problem]))
  let twice = r#"{"born": "?", "name": "Homer", "born": 1}"#
  assert json::parse(twice, author()) == Ok(Author { name: "Homer", born: 1 })
}

test "a value that is not an object is reported once" {
  let problem = decode::Error { expected: "Object", found: "Array", path: [] }
  assert json::parse("[1, 2]", author()) == Err(json::Decode([problem]))
}
```

A chain of `use` over `field` learns which field it wants only as it runs, so it cannot read an object in one pass. The object decoders replace it (D-2563, D-2874).

## Combining decoders

### `map2`

```cheby
pub fn map2<A, B, R>(first: Decoder<A>, second: Decoder<B>, build: fn(A, B) -> R) -> Decoder<R>
```

Runs `first` and `second` on the same value and builds the result from theirs with `build` (D-2877). It joins the object decoders of a record with more than eight fields.

- **Fails:** with the errors of both, `first`'s before `second`'s. An error that both give, such as that of a value that is not an object, is reported once (D-404).
- **Cost:** reading the value twice, once with each decoder. Informative.

```cheby
test "map2 joins two object decoders" {
  let x_decoder = decode::object1(fn(x) { x }, decode::field("x", decode::int()))
  let y_decoder = decode::object1(fn(y) { y }, decode::field("y", decode::int()))
  let point = decode::map2(x_decoder, y_decoder, fn(x, y) { (x, y) })
  assert json::parse(r#"{"x": 1, "y": 2}"#, point) == Ok((1, 2))
  let missing_x = decode::Error { expected: "Field", found: "Nothing", path: ["x"] }
  let missing_y = decode::Error { expected: "Field", found: "Nothing", path: ["y"] }
  assert json::parse(r"{}", point) == Err(json::Decode([missing_x, missing_y]))
}
```

### `then`

```cheby
pub fn then<T, U>(decoder: Decoder<T>, next: fn(T) -> Decoder<U>) -> Decoder<U>
```

Decodes the value with `decoder`, calls `next` with the result, and decodes the same value with the decoder `next` returns. It is how a decoder chooses what to do from a value it has read. When `decoder` fails, `next` is still called with the placeholder, so decoding goes on, but only `decoder`'s errors are reported, since the errors of a choice made on a placeholder would be noise.

- **Fails:** with `decoder`'s errors when it fails, and otherwise with the errors of the decoder from `next`.
- **Cost:** reading the value twice, once with each decoder. Informative.

```cheby
test "then chooses the next decoder from a decoded value" {
  fn side(name: String) -> decode::Decoder<Float> {
    decode::object1(fn(length) { length }, decode::field(name, decode::float()))
  }

  fn shape() -> decode::Decoder<Float> {
    use kind <- decode::then(decode::at(["type"], decode::string()))
    case kind {
      "circle" => side("radius")
      "square" => side("side")
      _ => decode::failure(0.0, "Shape")
    }
  }
  assert json::parse(r#"{"type": "circle", "radius": 1.5}"#, shape()) == Ok(1.5)
  let unknown = decode::Error { expected: "Shape", found: "Object", path: [] }
  assert json::parse(r#"{"type": "star"}"#, shape()) == Err(json::Decode([unknown]))
  let not_string = decode::Error { expected: "String", found: "Int", path: ["type"] }
  assert json::parse(r#"{"type": 3}"#, shape()) == Err(json::Decode([not_string]))
}
```

`then` reports only `decoder`'s errors when `decoder` fails, because a decoder chosen from a placeholder describes a value that was never there (D-405).

### `map`

```cheby
pub fn map<T, U>(decoder: Decoder<T>, f: fn(T) -> U) -> Decoder<U>
```

Decodes the value with `decoder` and applies `f` to the result. `f` is also applied to the placeholder when `decoder` fails, and the errors are `decoder`'s (D-403).

- **Cost:** O(1), plus running `decoder` and the call to `f`. Informative.

```cheby
test "map changes the decoded value" {
  let length = decode::map(decode::string(), string::length)
  assert json::parse(r#""Dune""#, length) == Ok(4)
  let problem = decode::Error { expected: "String", found: "Bool", path: [] }
  assert json::parse("false", length) == Err(json::Decode([problem]))
}
```

### `one_of`

```cheby
pub fn one_of<T>(first: Decoder<T>, others: List<Decoder<T>>) -> Decoder<T>
```

Runs `first`, and then each decoder of `others` in order, on the same value, and gives the result of the first one that records no errors. It decodes an untagged union, such as an `"id"` that is `1` in one document and `"a1"` in another. The decoders after the one that fits are not run.

- **Fails:** when every decoder records errors, with `first`'s result and only `first`'s errors, so its placeholder is `first`'s (D-1088).
- **Missing fields.** For a missing field, `one_of` is decoded on `null`, as any decoder is (D-401), so a later decoder that accepts `null`, such as an `optional`, gives the field's value.
- **Cost:** running up to `1 + length(others)` decoders on the value. Informative.

```cheby
test "one_of takes the first decoder that fits" {
  let id = decode::one_of(decode::map(decode::int(), int::show), [decode::string()])
  assert json::parse("7", id) == Ok("7")
  assert json::parse(r#""a1""#, id) == Ok("a1")
  let problem = decode::Error { expected: "Int", found: "Bool", path: [] }
  assert json::parse("true", id) == Err(json::Decode([problem]))
}
```

Only `first`'s errors are reported, because the errors of every alternative would mostly be noise, as Gleam's `one_of` decides too (D-1088).

### `at`

```cheby
pub fn at<T>(path: List<String>, decoder: Decoder<T>) -> Decoder<T>
```

Decodes the member reached through the object keys of `path`, from the outermost key in, with `decoder`. It is the nested object decoders of one field that it stands for, with their errors and paths, and `at([], decoder)` is `decoder` (D-1088). The steps are object keys only: an array index would be ambiguous with the key `"1"` (D-400).

- **Fails:** with the errors of those object decoders: a missing member, a value that is not an object on the way, and `decoder`'s errors, each with its path.
- **Cost:** the cost of those object decoders and of `decoder`. Informative.

```cheby
test "at reads a member through nested objects" {
  let name = decode::at(["author", "name"], decode::string())
  assert json::parse(r#"{"author": {"name": "Toni Morrison"}}"#, name) == Ok("Toni Morrison")
  let missing = decode::Error { expected: "Field", found: "Nothing", path: ["author", "name"] }
  assert json::parse(r#"{"author": {}}"#, name) == Err(json::Decode([missing]))
}
```

### `lazy`

```cheby
pub fn lazy<T>(placeholder: T, make: fn() -> Decoder<T>) -> Decoder<T>
```

A decoder that calls `make` each time it decodes a value, and decodes the value with the decoder that `make` returns. A decoder is a value built when its function runs, so a decoder that refers to itself, such as the decoder of a tree, must reach itself through `lazy`, or building it never ends. Where a placeholder is needed without a value, which is for a missing field and for a field read from a value that is not an object, a `lazy` decoder gives `placeholder` and does not call `make` (D-1086). So a recursive decoder is built in O(1), and computing its placeholders never recurses.

- **Fails:** with the errors of the decoder that `make` returns.
- **Cost:** O(1) to build, plus the call to `make` and the decoder it returns for each value decoded. Informative.

```cheby
test "lazy lets a decoder refer to itself" {
  fn size() -> decode::Decoder<Int> {
    let children = decode::list(decode::lazy(0, size))
    decode::map(children, fn(sizes) { list::fold(sizes, 1, int::add) })
  }
  assert json::parse("[[], [[]]]", size()) == Ok(4)
  let problem = decode::Error { expected: "Array", found: "Int", path: ["1", "0"] }
  assert json::parse("[[], [3]]", size()) == Err(json::Decode([problem]))
}

test "a lazy decoder's placeholder stands in for a missing field" {
  fn depth() -> decode::Decoder<Int> {
    use kind <- decode::then(decode::at(["kind"], decode::string()))
    case kind {
      "leaf" => decode::success(0)
      _ => decode::map(decode::at(["child"], decode::lazy(0, depth)), fn(d) { d + 1 })
    }
  }
  assert json::parse(r#"{"kind": "node", "child": {"kind": "leaf"}}"#, depth()) == Ok(1)
  let missing = decode::Error { expected: "Field", found: "Nothing", path: ["child"] }
  assert json::parse(r#"{"kind": "node"}"#, depth()) == Err(json::Decode([missing]))
}
```

Without `lazy`, `size()` would build `list(size())` before it could return, and overflow the stack. A placeholder is needed too: under D-401's rule, the placeholder of the missing `child` would be `depth()` run on `null`, which reads `kind` as `""`, needs the placeholder of its own missing `child` again and never ends. Elm's `lazy` and Gleam's `recursive` take only `make`, which fixes the first trap but not the second (D-1086).

### `success`

```cheby
pub fn success<T>(value: T) -> Decoder<T>
```

A decoder that ignores the value and gives `value`. It is what a decoder chosen by `then` gives when there is nothing more to read.

- **Cost:** O(1). Informative.

```cheby
test "success gives its value whatever the input" {
  assert json::parse("null", decode::success(7)) == Ok(7)
  assert json::parse(r#"{"a": [1]}"#, decode::success("done")) == Ok("done")
}
```

### `failure`

```cheby
pub fn failure<T>(placeholder: T, expected: String) -> Decoder<T>
```

A decoder that always fails, recording an error with `expected`, the kind of the value as `found`, and the path of the value. Decoding goes on with `placeholder`, which is never the result of a successful decode (D-322).

- **Fails:** always.
- **Cost:** O(1). Informative.

```cheby
test "failure reports what was expected" {
  fn even() -> decode::Decoder<Int> {
    use n <- decode::then(decode::int())
    case n % 2 {
      0 => decode::success(n)
      _ => decode::failure(0, "EvenInt")
    }
  }
  assert json::parse("[2, 4]", decode::list(even())) == Ok([2, 4])
  let problem = decode::Error { expected: "EvenInt", found: "Int", path: ["1"] }
  assert json::parse("[2, 3]", decode::list(even())) == Err(json::Decode([problem]))
}
```

## Errors

### `show`

```cheby
pub fn show(error: Error) -> String
```

Makes `Error` satisfy `Show` (§8.8). The text is `expected E, found F`, followed by `at` and the path's elements separated by `.` when the path is not empty. `json::show` uses it for each error in a `json::Decode`.

- **Cost:** O(n) in the length of the path. Informative.

```cheby
test "a decode error shows what was expected, found and where" {
  let nested = decode::Error { expected: "Format", found: "String", path: ["books", "1", "format"] }
  assert decode::show(nested) == "expected Format, found String at books.1.format"
  let top = decode::Error { expected: "Array", found: "Null", path: [] }
  assert "{top}" == "expected Array, found Null"
}
```

Programs that need an exact path read the `path` field (D-400).
