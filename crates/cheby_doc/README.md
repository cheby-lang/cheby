# cheby_doc

What `cheby doc` shows (spec §13.10).

## What is in it

- `lib.rs`: `cheby doc <path>`, which looks an API up and prints it as text or JSON (D-1947).
- `html.rs`: `cheby doc` without a path, which makes a package's HTML pages and writes them into a directory (D-2440 to D-2442). `style.css` and `search.js` are copied beside the pages.
- `highlight.rs`: Cheby code as HTML, coloured by the compiler's lexer.

## Place in the pipeline

`cheby_doc` depends on `cheby_driver`, which reads the package: `analysis::api_index` for the lookup and `analysis::doc_package` for the pages. The driver's `examples` module holds the Markdown options and the reader of a code block's tag, so a page shows as an example what `cheby test` runs. Only `cheby_cli` depends on this crate.

## Read more

- [`docs/plan/architecture.md`](../../docs/plan/architecture.md) §1, the repository layout.
- [`crates/README.md`](../README.md) for the whole crate graph.
