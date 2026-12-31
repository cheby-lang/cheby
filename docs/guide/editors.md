# Cheby in your editor

`cheby lsp` is the language server. It speaks LSP 3.17 over standard input and output, and is part of `cheby`, so [installing Cheby](installing.md) installs it. Any `cheby` on `PATH` works, or point the editor at a binary by its path.

- [zed-cheby](https://github.com/cheby-lang/zed-cheby): the extension for Zed
- [tree-sitter-cheby](https://github.com/cheby-lang/tree-sitter-cheby): the tree-sitter grammar and highlight queries, for other editors

## What the server does

- **Diagnostics:** what `cheby check` reports, as you type, with a link to each explanation.
- **Navigation:** hover, go to definition, references, call hierarchy, workspace symbols and semantic tokens. Go to implementation lists the types that satisfy an interface.
- **Writing:** completion, signature help, inlay hints and formatting. It writes a missing function from its call, and the JSON functions of a type.
- **Renaming:** rename, and updated imports when you move a module file.
- **Code actions:** quick fixes, imports, missing `case` arms, interface stubs and rewrites of habits from other languages.
- **Refactors** that keep the meaning and the comments: between calls and pipes, `use` and callbacks, and `case` and guards, and to extract, inline or move code.
- **Interfaces:** what a type satisfies, and what it nearly satisfies, in hover and in lenses above the type.
- **Running:** for an editor that runs commands, lenses run a test or `main`.
- **Constants:** a package's constants are evaluated in a child process, so hover and inlay hints show their values.
- **Memory marks:** which updates copy, which allocations reuse a dead value, and which recursive calls are tail calls.

## Zed

The extension starts the server for you. It is not in Zed's extension registry yet: [its README](https://github.com/cheby-lang/zed-cheby#install) says how to install it, run tests from the editor and choose another `cheby`.

To change one of the [settings](#settings), add a `cheby` entry under `lsp` in Zed's `settings.json`:

```json
{
  "lsp": {
    "cheby": {
      "binary": {
        "path": "/path/to/cheby",
        "arguments": ["lsp"]
      },
      "settings": {
        "analysis": { "debounceMs": 100 },
        "inlayHints": { "parameterNames": true }
      }
    }
  },
  "inlay_hints": { "enabled": true }
}
```

Zed shows no inlay hints until `inlay_hints.enabled` is `true`. The server's settings can also go in `initialization_options`, with the same shape. A key in `settings` wins over the same key there.

## Settings

Every setting sits in one `cheby` object, so `analysis.debounceMs` is written `{ "analysis": { "debounceMs": 100 } }`. A value of the wrong type is ignored with a warning in the server's log, and the key keeps its earlier value.

| Setting                         | Default    | What it does                                                                |
| ------------------------------- | ---------- | --------------------------------------------------------------------------- |
| `analysis.target`               | `null`     | Check for `"native"` or `"js"` only, as `cheby check --target` does         |
| `analysis.debounceMs`           | `40`       | The quiet time after an edit before the server checks again, 0 to 1000      |
| `analysis.requestWaitMs`        | `10000`    | How long a request waits for the check of its text, 100 to 60000            |
| `completion.autoImport`         | `true`     | Offer the items of modules the file does not import, with the import        |
| `completion.typeDriven`         | `true`     | Rank items of the expected type first, and offer functions after `xs.`      |
| `inlayHints.enable`             | `true`     | Every inlay hint                                                            |
| `inlayHints.letTypes`           | `true`     | The type after a `let` of one name                                          |
| `inlayHints.patternBinders`     | `true`     | The type after each name of a destructuring `let`                           |
| `inlayHints.useBinders`         | `true`     | The type after each `use` binder                                            |
| `inlayHints.closureTypes`       | `true`     | A closure's parameter and result types                                      |
| `inlayHints.localFnTypes`       | `true`     | A local `fn`'s parameter and result types                                   |
| `inlayHints.pipeStages`         | `true`     | The type after each stage of a multi-line pipeline                          |
| `inlayHints.dyn`                | `true`     | An implicit `dyn` conversion                                                |
| `inlayHints.parameterNames`     | `false`    | `name: ` before a literal argument                                          |
| `inlayHints.constants`          | `false`    | A constant's current value after its initializer                            |
| `constants.evaluate`            | `true`     | Evaluate constants, for hover and the back-end diagnostics                  |
| `constants.childTimeoutSeconds` | `60`       | The time limit of one evaluation, 1 to 3600                                 |
| `semanticTokens.enabled`        | `true`     | Colour names by what they are, over the editor's highlighting               |
| `diagnostics.explainLinks`      | `true`     | Link each diagnostic's code to its explanation                              |
| `lenses.enable`                 | `true`     | Every code lens                                                             |
| `lenses.interfaces`             | `true`     | What a type satisfies and nearly satisfies, above it                        |
| `lenses.provides`               | `false`    | What a function makes satisfy what, above it                                |
| `ownership.enabled`             | `true`     | The memory marks, in hover, hints and lenses                                |
| `ownership.inlays`              | `"misses"` | Copies and missed reuses as hints; `"all"` for every fact, or `"off"`       |
| `ownership.tail`                | `"all"`    | Tail-call hints in call cycles; `"notTail"` for the misses only, or `"off"` |
| `ownership.lens`                | `"hot"`    | Counts above functions that copy or miss; `"all"` for each, or `"off"`      |
| `clientCommands`                | `[]`       | Show run lenses for `cheby.runTest` and `cheby.runMain`                     |

## Tips

- If no list appears after `::`, as after accepting a module's name, type the first letter of the item you want, and the module's items are listed.
- Zed asks for no signature while a completion's placeholders are active. Run `editor: show signature help` (`editor::ShowSignatureHelp`) from the command palette, or bind it to a key, to show it then.
- A file of this repository's `std/` is checked as a module of the standard library, from the files of your checkout. Point `binary.path` at this worktree's own build, `target/debug/cheby`, so the compiler matches the `std/` it checks. When the session starts and they differ, the server warns, and a rebuild clears an error that only the older compiler gives.
- Zed shows no code lenses until its `code_lens` setting is `"on"`, and no inlay hints until `inlay_hints.enabled` is `true`.
- "Apply all sure fixes" has the kind `source.fixAll.cheby`, so an editor can run it on save.
- A file of a path dependency shows in the packages that read it once it is saved.
- Memory marks are read once the package first checks clean, then after each save. Those of a function you edit are hidden until the next save.
- Constants are evaluated once the package first checks clean, then after each save that changes it. Hover marks a value that may be out of date, and says why a constant has no value.

## Known issues

- An unpaired `"` while typing marks string errors down the rest of the file until it is closed.
