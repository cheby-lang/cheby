---
status: accepted
date: 2026-12-16
log: D-2275
---

# `std::http` over sockets on Node and Bun

On Node and Bun, `std::http` runs the Cheby code that it runs on native, over `std::net` (ADR-0066). `./net.mjs` binds the host's TCP and TLS sockets, and the kernels that parse request and response heads get JS forms with the native results. Only a browser binds `fetch`, for `http::send`, and `http::serve` is unsupported there. Inside a case of a property every JS host runs the Cheby code over the case's network.

ADR-0066 planned `fetch` and the host's server API on every JS host. But `./net.mjs` must bind sockets for `std::net` in any case, and with them one body of code gives one behaviour on native, Node and Bun: redirects, the order of headers, strict decoding, the 64 KiB head, cancellation by `fiber::timeout` and the simulated network of a property.

## Considered options

- `fetch` and the host's server API on every JS host: the least Cheby code running on JS, with HTTP/2 and compression from the host. `fetch` would have to be made to match the native client, `serve` would need a queue adapter for each host, and neither would work inside a case.
- `fetch` for the client and std's server over sockets: no server adapters, but the client's differences stay on Node and Bun.

## Consequences

- The head parser needs a JS kernel, which must agree with `httparse` on every input. A differential test compares the two.
- HTTP on Node and Bun is slower than the host's own parser and has no HTTP/2, as on native.
- A browser's `fetch` cannot match the native client: CORS, headers that a page may not set or read, and redirects that the browser follows itself. `http.md` lists them, and D-232's guarantee for `std::http` covers native, Node and Bun (D-2276).
- ADR-0066's sentence on JS is refined by this record. Its native design stands.
