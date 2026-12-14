# `std::gen::web`

Generators of the data of [`std::http`](../http.md), for property tests (D-2016): [`http_method`](#http_method), [`http_request`](#http_request) and [`http_response`](#http_response). The combinators and the generators of the built-in types are in [`std::gen`](../gen.md), and the generator of URLs is [`text::url`](text.md#url).

- **Importing it.** A test writes `import std::gen::web`, which binds the name `web` (D-351), beside `import std::gen`, and calls `web::http_request()`. `std::gen` alone does not bring it into scope. The name `web` is then taken for the whole module, so a `let`, a parameter or a pattern binding named `web` is an error, and `import std::gen::web as …` gives the module another name (§5.2.3, D-062).
- **Written in Cheby.** The module has no kernels. It imports `std::gen`, `std::bytes`, `std::http`, `std::list`, `std::string` and `std::url`, `std::gen::text`, whose URLs its tests check against what `http::send` accepts, `std::property`, for the properties of `std::http` that its tests hold, and `std::channel`, `std::fiber`, `std::io`, `std::map` and `std::net`, for its tests and properties of the network inside a case. So a program that imports it loads those modules and the modules they import, `std::property` among them, which `std::gen::text` imports too. The last five add no module to what a program that imports it loads, since `std::http` and `std::property` load them already (D-1177, D-2016, D-2017, D-2018, D-2023, D-2227).
- **Properties.** Its tests hold round trips of `std::http`: `http::method_of` reads back `http::method_name`; a request's path and query, given to `http::send` as a URL, are sent as they were, and a head in the form that `http::send` writes for them, its request line and the caller's headers, reads back, through the parser of `http::serve`, to the request's method, segments, query and headers. The tests write that head themselves, because the writer of `http::send` is private, so its `host` line and default headers are not under the property; and `http::header` reads back what `http::with_header` and `http::add_header` set (D-1848, D-2023).
- **The network.** Its tests also hold the page test of [the network of a case](../property.md#the-network) and std's properties of the network: bytes arrive in order and whole under any read sizes and pieces, `io::copy` moves bytes through a connection, the writes of two writers stay whole, a request that `http::send` writes reaches `http::serve_on` whole, with the `host` line and the default headers of the client's writer, and a key-value handler served in a case agrees with a `Map` under `property::run_sequential` and under `property::run_parallel` (D-1845, D-1848, D-2227).
- **Constants.** Its functions run in constants, as those of `std::gen` do, so a constant may hold what `gen::sample` returns (D-1977).
- **Status.** Wave 1 of property testing ships it on native with `std::gen`, and it runs on JS unchanged with M4's JS runtime (D-1847, D-2016).

## `std::http`

### `http_method`

```cheby
pub fn http_method() -> gen::Generator<http::Method>
```

Gives an `http::Method`: each of the seven named methods, and now and then `Other` with a token of upper-case letters that is none of them. Shrinking moves toward `Get`.

```cheby
test "http_method gives methods" {
  assert list::length(gen::sample(web::http_method(), 0, 20)) == 20
}
```

### `http_request`

```cheby
pub fn http_request() -> gen::Generator<http::Request>
```

Gives an `http::Request` as `http::serve` hands one to a handler: a method from [`http_method`](#http_method), a `path` that starts with `/`, the `segments` and the `query` that this path has, a few headers with token names, and a body.

```cheby
test "http_request gives requests whose path starts with a slash" {
  let requests = gen::sample(web::http_request(), 0, 20)
  assert list::all(requests, fn(request) { string::starts_with(request.path, "/") })
}
```

### `http_response`

```cheby
pub fn http_response() -> gen::Generator<http::Response>
```

Gives an `http::Response`: a status from 100 to 599, a few headers with token names, and a body.

```cheby
test "http_response gives statuses from 100 to 599" {
  let responses = gen::sample(web::http_response(), 0, 20)
  assert list::all(responses, fn(response) { response.status >= 100 && response.status <= 599 })
}
```
