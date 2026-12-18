---
status: accepted
date: 2026-12-18
log: D-2447
---

# The compiler runs in the browser

The playground and the tutorial site compile Cheby in the reader's browser. The compiler, the formatter and the language server are one WebAssembly module for `wasm32-wasip1` in a Web Worker, over a WASI file system that the page keeps in memory. The program runs in another worker through the `run` of its JS output (D-2254). Std's records come with the site, made by a native build of the same compiler (D-2450).

A browser cannot run native code, so this compiler cannot evaluate constants with the JIT. It builds a constant's initializer to JS and runs it on its host instead (D-2448). The native compiler and the browser's then evaluate constants through different back ends, under the same rules.

## Considered options

- A server that compiles and runs programs: the browser loads little, but the site needs a service that runs untrusted code in a sandbox, and it stops working when the service does.
- `wasm32-unknown-unknown` in place of WASI: no shim in the page, but no `std::fs` either, so the driver would need a file system layer of its own.

## Consequences

- The site is static files: the page, the compiler's module of 17.6 MB, 3.4 MB with Brotli, and std's records, 0.9 MB with Brotli.
- The workspace's crates must keep compiling for `wasm32-wasip1`. The playground's crate is outside the workspace and CI does not build it yet, so nothing stops a change from breaking that.
- A constant's value comes from JS in the browser and from native code elsewhere. A difference between the two back ends can then show as a constant with two values.
- The language server runs without threads in the browser (D-2451), so features that need a child process, constants' values in hover and the ownership marks, are missing there.
