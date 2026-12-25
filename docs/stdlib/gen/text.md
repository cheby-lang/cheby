# `std::gen::text`

Generators of structured text, for property tests (D-2016): [`filepath`](#filepath), [`json_value`](#json_value) and [`url`](#url). The combinators and the generators of the built-in types, `String` among them, are in [`std::gen`](../gen.md).

- **Importing it.** A test writes `import std::gen::text`, which binds the name `text` (D-351), beside `import std::gen`, and calls `text::json_value()`. `std::gen` alone does not bring it into scope. The name `text` is then taken for the whole module, so a `let`, a parameter or a pattern binding named `text` is an error, and `import std::gen::text as …` gives the module another name (§5.2.3, D-062).
- **Written in Cheby.** The module has no kernels. It imports `std::gen`, `std::filepath`, `std::int`, `std::json`, `std::list`, `std::set`, `std::string` and `std::url`, and nothing else, so a program that imports it loads those modules and the modules they import, and no other area module's (D-1177, D-2016, D-2018). Its tests hold properties of `std::json`, `std::url` and `std::filepath`: `json::parse_value` reads back `json::to_string` and `json::to_pretty_string` of `json::from_value`, `url::decode_segment` and `url::decode_query` read back `url::encode_segment` and `url::encode_query`, `filepath::normalize` is idempotent and `filepath::components` rebuild the normal path, `filepath::split` gives the parent and the file name, `filepath::stem` and `filepath::extension` make up the file name, and `filepath::join` takes back what `filepath::relative_to` gives. They import `std::property`, and so bring `std::property` and the modules it imports into those programs too (D-1848, D-2017).
- **Constants.** Its functions run in constants, as those of `std::gen` do, so a constant may hold what `gen::sample` returns (D-1977).
- **Status.** Wave 1 of property testing ships it with `std::gen`, and the same Cheby code runs on JS (D-1847, D-2016).

## `std::filepath`

### `filepath`

```cheby
pub fn filepath() -> gen::Generator<String>
```

Gives paths, as text: relative and absolute paths of a few components separated by `/`, with short names, some with extensions, and now and then `.`, `..`, an empty component or a trailing `/`. Shrinking moves toward the empty path.

```cheby
test "filepath gives paths that normalize once" {
  let paths = gen::sample(text::filepath(), 0, 50)
  assert list::all(paths, fn(p) {
    filepath::normalize(filepath::normalize(p)) == filepath::normalize(p)
  })
}
```

## `std::json`

### `json_value`

```cheby
pub fn json_value() -> gen::Generator<json::Value>
```

Gives a `json::Value` of every variant, with arrays and objects nested a few levels deep, and reaches itself through [`gen::lazy`](../gen.md#lazy). Its floats are finite and its integers are in the safe range, because other numbers do not read back as they were written (D-222, D-321). An object can hold a key more than once, as `std::json` keeps repeated keys (D-223, D-2012). Shrinking moves toward `Null` and toward shallower values.

```cheby
test "json_value gives values that print and parse back" {
  let values = gen::sample(text::json_value(), 0, 50)
  assert list::all(values, fn(v) {
    let written = json::to_string(json::from_value(v))
    json::parse(written, json::value()) == Ok(v)
  })
}
```

## `std::url`

### `url`

```cheby
pub fn url() -> gen::Generator<String>
```

Gives URLs, as text: an absolute URL with the scheme `http` or `https`, an ASCII host name, sometimes a port, a path of segments encoded as `url::encode_segment` writes them, and sometimes a query written by `url::encode_query`. Shrinking moves toward `http://a`.

```cheby
test "url gives absolute http and https URLs" {
  let urls = gen::sample(text::url(), 0, 50)
  assert list::all(urls, fn(u) {
    string::starts_with(u, "http://") || string::starts_with(u, "https://")
  })
}
```
