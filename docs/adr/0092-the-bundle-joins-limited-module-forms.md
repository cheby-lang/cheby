---
status: accepted
date: 2026-12-16
log: D-2256
---

# The bundle joins limited module forms

`cheby build --target js --bundle` writes one ES module that holds the generated code, std, the runtime and the package's foreign files. `cheby` writes generated code itself, with names that are unique in the bundle. It joins each hand-written file as one function scope, in dependency order, so nothing inside a file is renamed.

Under `--bundle` a hand-written file may use a static `import` from a relative file of its package, from a host module and from `cheby:ffi`, an `export` of a `const`, `function` or `class` declaration, and `export { a as b }`. Every other module form is a tool error that names the file, the line and the form: an import cycle between hand-written files, a top-level `await`, `export * from`, `import.meta`, an exported `let` or `var`, and a dynamic `import()` of a relative file. Without `--bundle` a foreign file is copied as written, and every form works.

A JS parser reads and rewrites a file, but it does not join files. Joining with every ES-module form means lazy start for cycles, live bindings, an asynchronous start for a top-level `await` and `export *`, which is the work of a bundler. The limited forms keep the joiner small, and the runtime's own files go through it, so it is tested by every bundle.

## Considered options

- Foreign files beside the bundle: no joiner for foreign code, but a program with foreign files is then not one file.
- Full ES-module semantics in our own joiner: any foreign file bundles, at several times the code and a long tail of cases.
- A bundler library such as rolldown: full semantics, but a heavy dependency whose output would not be ours to keep deterministic (D-264).
- Calling `esbuild` from `PATH`: an outside tool decides the output, and `--bundle` fails without it.

## Consequences

- A package whose foreign file uses a refused form cannot be bundled until its author changes the file. The directory build still takes it.
- A form can be allowed later without breaking a package.
- `--minify` works on the joined file only (D-2257).
- Imports of host modules and bare specifiers stay imports of the bundle, so a bundle that uses `node:fs` still needs Node or Bun.
