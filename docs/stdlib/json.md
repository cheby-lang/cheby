# `std::json`

JSON text as RFC 8259 defines it: reading it, writing it, and the type `Value` that holds a document of unknown shape (D-210, ADR-0038). Typed data is read with the decoders of [`std::json::decode`](json/decode.md) (D-320), and written with encoders, which give a `Json` (D-2559, ADR-0108). The language server generates both for a type (§13.11.1).

```cheby
pub type Json
```

`Json` is JSON that an encoder wrote. It is opaque and holds the text, and only the functions of this module make one, so it is always valid JSON (D-2559, ADR-0108). An object is built from the text of its members, so no tree is built and walked again. `==` compares the text: `json::int(1) == json::float(1.0)` is `False`, since the texts are `1` and `1.0`.

```cheby
pub exposed type Value {
  Null,
  Bool(Bool),
  Int(Int),
  Float(Float),
  String(String),
  Array(List<Value>),
  Object(List<(String, Value)>),
}
```

`Value` is for documents whose shape the program does not know (D-2562). It is `exposed`, because the JSON specification fixes its shapes (D-321, ADR-0052). `parse_value` and the decoder [`value`](#value) give one, `case` takes it apart, and [`from_value`](#from_value) writes it as JSON. Its constructors build one too, such as `json::Object([("year", json::Int(1965))])`, but a program that writes typed data uses the encoders. The constructors `Bool`, `Int`, `Float` and `String` hide nothing, because the prelude has types with those names but no constructors (§7.6, D-212).

- Integers and floats stay apart (D-217). `Int` and `Float` are different variants, so `json::Int(1) == json::Float(1.0)` is `False`.
- An `Object` is a list of key and value pairs in the order they were written, not a `Map`, so the same value always prints the same text (D-218). A key may occur more than once (D-223). Two objects with the same members in a different order are not `==` (ADR-0052).
- `Int` holds any `Int`. One outside ±(2⁵³−1) is written as is and reads back as a `Float` (D-321, D-222).

`==`, hashing and debug printing are the built-in structural ones (§3.13).

`Value` does not satisfy `Show`, because a module satisfies `Show` for one type only and `json::show` is `Error`'s (D-045, D-362). A program prints a value with `{value:?}`, or with [`to_string`](#to_string) of its `from_value`. `Json` does not satisfy `Show` for the same reason.

```cheby
pub exposed type Position {
  line: Int,
  column: Int,
}

pub exposed type Error {
  Syntax(Position),
  Decode(List<decode::Error>),
}
```

`Error` is what `parse` returns. It is `exposed`, because JSON's ways to fail are fixed by its specification, and callers may match on it, as example 011 matches `json::Syntax(_)` (D-304, ADR-0051).

- `Syntax(position)`: the text is not JSON. `position` is where `parse_value` stopped (D-324). `line` and `column` both start at 1. A line ends at `\n`, so `\r\n` also ends one line, and `column` counts code points (D-302).
- `Decode(errors)`: the text is JSON, but the decoder did not accept it. `errors` holds every value that did not fit, in the order the decoder visited them, and is never empty when `parse` returns it (D-322). The fields of `decode::Error` are described in [`std::json::decode`](json/decode.md).

`Error` satisfies `Show` through `show` below. `Position` does not satisfy `Show`, since `json::show` is taken, and `Error`'s text includes it.

```cheby
pub interface ToJson {
  fn to_json(value: Self) -> Json
}
```

A type satisfies `ToJson` when its module has a `to_json` function with this signature that is at least as visible as the type (§8.2), as the generated code is (§13.11.1). There is no decoding interface, because an interface function cannot mention `Self` only in its return type (D-209, ADR-0037). Decoding uses decoder values instead (§8.8).

## Encoding

Every encoder gives a `Json` (D-2560). The names are short because they are written with the module: `json::int`, `json::object`.

```cheby
test "the encoders of scalars write JSON" {
  assert json::to_string(json::null()) == "null"
  assert json::to_string(json::bool(True)) == "true"
  assert json::to_string(json::int(-7)) == "-7"
  assert json::to_string(json::float(1.0e21)) == "1.0e21"
  assert json::to_string(json::float(-0.0)) == "-0.0"
  assert json::to_string(json::float(float::nan)) == "null"
  assert json::to_string(json::float(float::infinity)) == "null"
}
```

### `null`

```cheby
pub fn null() -> Json
```

Returns `null`.

- **Cost:** O(1). Informative.

### `bool`

```cheby
pub fn bool(b: Bool) -> Json
```

Returns `true` or `false`.

- **Cost:** O(1). Informative.

### `int`

```cheby
pub fn int(n: Int) -> Json
```

Returns `n` as its decimal digits, with `-` when negative, as `int::show` writes them, also outside ±(2⁵³−1), where a reader takes the number for a `Float` (D-321, D-222).

- **Cost:** O(1). Informative.

### `float`

```cheby
pub fn float(x: Float) -> Json
```

Returns a finite `x` as `float::show` writes it, so `2.0` keeps its `.0` and reads back as a `Float`, and `1.0e21` and `-0.0` are valid JSON numbers (D-325, §3.3.6). `NaN` and the infinities are written as `null`, so encoding never fails (D-325).

- **Cost:** O(1). Informative.

### `string`

```cheby
pub fn string(s: String) -> Json
```

Returns `s` between `"`, with `"` as `\"`, `\` as `\\` and each control character escaped. Every other code point is written unchanged, including `/` and non-ASCII text (D-326). These are the escapes `JSON.stringify` writes, so output matches the JS host (D-398).

- **Cost:** O(n) in the length of `s`, required (D-300).

```cheby
test "string escapes only quotes, backslashes and control characters" {
  assert json::to_string(json::string("say \"hi\"\n")) == r#""say \"hi\"\n""#
  assert json::to_string(json::string("a\\b/c")) == r#""a\\b/c""#
  assert json::to_string(json::string("\u{1}é\u{1F600}")) == "\"\\u0001é\u{1F600}\""
}
```

### `object`

```cheby
pub fn object(members: List<(String, Json)>) -> Json
```

Returns an object: `{`, the members as `"key":value` separated by `,`, and `}`. They are in the order given, and a repeated key is written each time (D-218, D-223). Keys are escaped as `string` escapes.

- **Cost:** O(n) in the length of the result, required (D-300).

```cheby
test "object writes its members in order" {
  let book = json::object([
    ("title", json::string("Dune")),
    ("year", json::int(1965)),
    ("author", json::object([("name", json::string("Frank Herbert"))])),
  ])
  assert json::to_string(book) == r#"{"title":"Dune","year":1965,"author":{"name":"Frank Herbert"}}"#
  assert json::to_string(json::object([])) == "\{}"
}
```

### `array`

```cheby
pub fn array<T>(items: List<T>, encode: fn(T) -> Json) -> Json
```

Returns an array holding `encode` applied to each element of `items`, in order (D-321).

- **Cost:** O(n) in the length of the result, plus the calls to `encode`, required (D-300).

```cheby
test "array encodes each element with the given function" {
  assert json::to_string(json::array(["a", "b"], json::string)) == r#"["a","b"]"#
  assert json::to_string(json::array([1, 2], json::int)) == "[1,2]"
  assert json::to_string(json::array([], json::int)) == "[]"
}
```

### `nullable`

```cheby
pub fn nullable<T>(option: Option<T>, encode: fn(T) -> Json) -> Json
```

Returns `encode` applied to the value of a `Some`, and `null` for `None` (D-321). Generated code uses it for `Option` fields (§13.11.1).

- **Cost:** O(1), plus the call to `encode`. Informative.

```cheby
test "nullable writes null for None" {
  assert json::to_string(json::nullable(Some(1920), json::int)) == "1920"
  assert json::to_string(json::nullable(None, json::int)) == "null"
}
```

### `list`

```cheby
pub fn list<T: ToJson>(items: List<T>) -> Json
```

Returns an array holding the `to_json` of each element of `items`, in order (D-320). It is `array` with each element's own encoding function.

- **Cost:** O(n) in the length of the result, plus the calls to `to_json`, required (D-300).

```cheby
import std::json

type Point {
  x: Int,
  y: Int,
}

fn to_json(point: Point) -> json::Json {
  json::object([("x", json::int(point.x)), ("y", json::int(point.y))])
}

test "list encodes each element with its type's to_json" {
  let points = [Point { x: 1, y: 2 }, Point { x: 3, y: 4 }]
  assert json::to_string(json::list(points)) == r#"[{"x":1,"y":2},{"x":3,"y":4}]"#
}
```

### `from_value`

```cheby
pub fn from_value(document: Value) -> Json
```

Returns `document` as JSON, for a part of a document that is kept as a `Value` (D-2560, D-2562). Each part is written as the encoder of its kind writes it, so a `Float` that is not finite is `null` (D-325).

`parse_value` reads the text back as an equal `Value`, except for a non-finite `Float`, which comes back as `Null`, and an `Int` outside ±(2⁵³−1), which comes back as a `Float` (D-222). The stack does not grow with the nesting depth of `document` (D-094).

- **Cost:** O(n) in the length of the result, required (D-300).

```cheby
test "from_value puts a value among encoded parts" {
  let extra = json::Array([json::String("classic"), json::Null, json::Bool(False)])
  let book = json::object([("year", json::int(1965)), ("extra", json::from_value(extra))])
  assert json::to_string(book) == r#"{"year":1965,"extra":["classic",null,false]}"#
}
```

### `to_string`

```cheby
pub fn to_string(document: Json) -> String
```

Returns the text of `document`: compact JSON, with no whitespace between tokens. The name is not a `show` (D-307): it gives JSON rather than a Cheby value's text.

- **Cost:** O(1), since a `Json` holds its text (D-2559). Informative.

### `to_pretty_string`

```cheby
pub fn to_pretty_string(document: Json) -> String
```

Returns `document` as JSON text indented by two spaces, with `": "` after each key (D-327). An empty array or object is `[]` or `{}`. Any other array or object is its opening bracket, then each element or member on a line of its own, indented two spaces more than the line of the bracket and followed by `,` except the last, and then the closing bracket on a line of its own at the bracket's indentation. Scalars are written as `to_string` writes them. There is no final line ending. This is the layout of `JSON.stringify(value, null, 2)`. It indents the text of `document` in one pass and builds no tree (D-2561).

- **Cost:** O(n) in the length of the result, required (D-300).

```cheby
test "to_pretty_string indents by two spaces" {
  let document = json::object([
    ("title", json::string("Dune")),
    ("tags", json::array(["classic", "1"], json::string)),
    ("extra", json::object([])),
    ("none", json::array([], json::int)),
  ])
  let expected = string::join(
    [
      r"{",
      r#"  "title": "Dune","#,
      r#"  "tags": ["#,
      r#"    "classic","#,
      r#"    "1""#,
      "  ],",
      r#"  "extra": {},"#,
      r#"  "none": []"#,
      r"}",
    ],
    "\n",
  )
  assert json::to_pretty_string(document) == expected
  assert json::to_pretty_string(json::int(1)) == "1"
}
```

## Parsing

### `parse`

```cheby
pub fn parse<T>(text: String, decoder: decode::Decoder<T>) -> Result<T, Error>
```

Reads `text` as one JSON value with `decoder`, in one pass that builds no tree (D-320, D-2875). What it accepts as JSON is what `parse_value` accepts.

- **Fails:** `Err(Syntax(position))` when `text` is not JSON, as for `parse_value`, whatever the decoder found before that position. `Err(Decode(errors))` when the decoder reports errors, with every one of them in the order it visited the values (D-322).
- **Order of effects:** the functions given to the decoder, such as the one of `decode::map`, may run on values that stand before a syntax error, and their results are then dropped (D-2908).
- **Cost:** O(n) in the length of `text`, required (D-300), plus running `decoder`.

```cheby
test "parse decodes a document in one step" {
  fn point() -> decode::Decoder<(Int, Int)> {
    decode::object2(
      fn(x, y) { (x, y) },
      decode::field("x", decode::int()),
      decode::field("y", decode::int()),
    )
  }
  assert json::parse(r#"{"x": 1, "y": 2}"#, point()) == Ok((1, 2))
  let x_problem = decode::Error { expected: "Int", found: "String", path: ["x"] }
  let y_problem = decode::Error { expected: "Int", found: "Null", path: ["y"] }
  assert json::parse(r#"{"x": "1", "y": null}"#, point()) == Err(json::Decode([
    x_problem,
    y_problem,
  ]))
  assert json::parse(r#"{"x": 1"#, point()) == Err(json::Syntax(json::Position {
    line: 1,
    column: 8,
  }))
}
```

### `parse_value`

```cheby
pub fn parse_value(text: String) -> Result<Value, Error>
```

Parses `text` as one JSON value and returns it without decoding, so that generic tools can walk any document with `case` (D-321). The value may have whitespace (space, tab, `\n` and `\r`) before and after it.

- **Numbers.** A number written without `.` or an exponent is an `Int` when it lies within ±(2⁵³−1), on every target. Every other number is a `Float`, the nearest one to the decimal value, with ties to even (D-217, D-222). `-0` is `Int(0)`.
- **Objects.** Members are kept in the order written, and a repeated key keeps every member (D-218, D-223).
- **Strings.** The escapes are those of RFC 8259. A `\u` escape of a high surrogate followed by one of a low surrogate is one code point. An unpaired surrogate escape, such as `\ud800`, is a syntax error, because a `String` holds only scalar values (D-326, §3.5).
- **Nesting.** Depth is limited only by memory, because the parser keeps its stack on the heap (D-326, D-094).
- Nothing outside RFC 8259 is accepted: no comments, trailing commas, single quotes, `NaN`, leading `+` or zeros, or byte order mark.

- **Fails:** `Err(Syntax(position))` when `text` is not one JSON value. `position` is that of the first code point at which `text` stops being the start of a JSON text, or the position just after the last code point when `text` ends too early, as `""` and `[1,` do (D-324). It never returns `Decode`.
- **Cost:** O(n) in the length of `text`, required (D-300).

```cheby
test "parse_value keeps integers and floats apart" {
  assert json::parse_value("1965") == Ok(json::Int(1965))
  assert json::parse_value("-0") == Ok(json::Int(0))
  assert json::parse_value("2.0") == Ok(json::Float(2.0))
  assert json::parse_value("1e3") == Ok(json::Float(1000.0))
  assert json::parse_value("9007199254740991") == Ok(json::Int(9_007_199_254_740_991))
  assert json::parse_value("9007199254740992") == Ok(json::Float(9_007_199_254_740_992.0))
  assert json::Int(1) != json::Float(1.0)
}

test "parse_value keeps object members in order, repeated keys too" {
  let assert Ok(first) = json::parse_value(r#"{"b": 1, "a": [true, null]}"#)
  assert first == json::Object([
    ("b", json::Int(1)),
    ("a", json::Array([json::Bool(True), json::Null])),
  ])
  let assert Ok(reordered) = json::parse_value(r#"{"a": [true, null], "b": 1}"#)
  assert first != reordered
  let twice = json::Object([("a", json::Int(1)), ("a", json::Int(2))])
  assert json::parse_value(r#"{"a": 1, "a": 2}"#) == Ok(twice)
}

test "parse_value reads escapes and rejects unpaired surrogates" {
  assert json::parse_value(r#""tab\t\u00e9 \ud83d\ude00""#) == Ok(json::String("tab\té \u{1F600}"))
  assert json::parse_value(r#""\ud800""#) == Err(json::Syntax(json::Position {
    line: 1,
    column: 8,
  }))
}

test "a syntax error gives the line and the column in code points" {
  let lf = string::join([r#"{"a": 1,"#, r#" "b" 2}"#], "\n")
  let crlf = string::join([r#"{"a": 1,"#, r#" "b" 2}"#], "\r\n")
  let colon_missing = json::Syntax(json::Position { line: 2, column: 6 })
  assert json::parse_value(lf) == Err(colon_missing)
  assert json::parse_value(crlf) == Err(colon_missing)
  assert json::parse_value(r#"["é", x]"#) == Err(json::Syntax(json::Position {
    line: 1,
    column: 7,
  }))
  assert json::parse_value("[1, 2,]") == Err(json::Syntax(json::Position { line: 1, column: 7 }))
  assert json::parse_value("1 2") == Err(json::Syntax(json::Position { line: 1, column: 3 }))
  assert json::parse_value("") == Err(json::Syntax(json::Position { line: 1, column: 1 }))
}

test "parse_value accepts any nesting depth" {
  let deep = string::repeat("[", 100_000) + string::repeat("]", 100_000)
  assert result::is_ok(json::parse_value(deep))
}

test "parse_value rounds numbers beyond the range of Float" {
  assert json::parse_value("1e400") == Ok(json::Float(float::infinity))
  assert json::parse_value("-1e400") == Ok(json::Float(float::neg_infinity))
}
```

A number beyond `Float`'s range rounds to an infinity or a zero with its sign, as `float::parse` does (D-394).

`parse_value` returns `json::Error` so that it chains with `parse` under `use` (D-399).

### `decode_value`

```cheby
pub fn decode_value<T>(document: Value, decoder: decode::Decoder<T>) -> Result<T, List<decode::Error>>
```

Runs `decoder` on a value already parsed or built in the program, with paths starting at `document` itself. It gives what `parse` gives for the text of `document`, but it reads the `Value` as it is: it writes no text and builds no other tree (D-2876).

- **Fails:** `Err(errors)` with every error the decoder reported, in the order it visited the values (D-322). The list is never empty.
- **Cost:** the cost of running `decoder`. Informative.

```cheby
test "decode_value decodes a value built in the program" {
  let year = decode::object1(fn(year) { year }, decode::field("year", decode::int()))
  assert json::decode_value(json::Object([("year", json::Int(1965))]), year) == Ok(1965)
  let problem = decode::Error { expected: "Int", found: "Float", path: ["year"] }
  assert json::decode_value(json::Object([("year", json::Float(1965.0))]), year) == Err([problem])
}
```

`decode_value` lives in `std::json` because `std::json::decode` cannot import `std::json` (D-145, D-361, ADR-0053). For the same reason, the decoder that gives a raw `Value`, [`value`](#value), lives here too. Decoders read text through the internal module `std::json::scan`, and a `Value` through a view of one level at a time that `std::json::tree` declares (D-2906). Their items are package-visible, so no other package can name them (D-483).

### `value`

```cheby
pub fn value() -> decode::Decoder<Value>
```

A decoder that accepts every JSON value and gives it as a `Value`, with `Null` as its placeholder (D-1087). It keeps the generic parts of a document, such as `metadata` or `extensions` fields, as they were written, and it is the way out for shapes that the combinators of [`std::json::decode`](json/decode.md) cannot express: a program decodes the part as a `Value` and walks it with `case`.

- **Fails:** never, since every JSON value fits. For a missing field, `field` records its own error and goes on with the placeholder `Null` (D-401).
- **Cost:** O(n) in the size of the value. The stack does not grow with the nesting depth (D-094). Informative.

```cheby
test "value keeps any part of a document" {
  let event = decode::object2(
    fn(kind, data) { (kind, data) },
    decode::field("kind", decode::string()),
    decode::field("data", json::value()),
  )
  let text = r#"{"kind": "click", "data": {"x": 1, "tags": [true, null]}}"#
  let tags = json::Array([json::Bool(True), json::Null])
  let data = json::Object([("x", json::Int(1)), ("tags", tags)])
  assert json::parse(text, event) == Ok(("click", data))
}
```

`value` lives in `std::json` and is built from the package-visible parts of `decode::Decoder`, as `parse` calls the package-visible `decode::read_document`, so ADR-0053's split between the two modules stands (D-1087).

## Errors

### `show`

```cheby
pub fn show(error: Error) -> String
```

Makes `Error` satisfy `Show` (§8.8), so `{reason}` prints a JSON error, as example 011 does. `Syntax` gives `invalid JSON at line L, column C`. `Decode` gives `unexpected JSON: ` followed by the `show` of each `decode::Error`, separated by `; `.

- **Cost:** O(n) in the number of decode errors and the length of their paths. Informative.

```cheby
test "a json error shows as a message" {
  let syntax = json::Syntax(json::Position { line: 2, column: 6 })
  assert json::show(syntax) == "invalid JSON at line 2, column 6"
  let year = decode::Error { expected: "Int", found: "String", path: ["year"] }
  let edition = decode::Error {
    expected: "Format",
    found: "String",
    path: ["books", "1", "format"],
  }
  let wrong = json::Decode([year, edition])
  assert "{wrong}" ==
    "unexpected JSON: expected Int, found String at year; expected Format, found String at books.1.format"
}
```

The wording reads as one line after a file name, as example 011 prints it (D-400).

## Generating values

The generator of `Value`s for property tests is `text::json_value`, in [`std::gen::text`](gen/text.md#json_value) (D-2016).
