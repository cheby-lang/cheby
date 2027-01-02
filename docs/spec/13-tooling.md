# 13. Tooling

Cheby ships as one `cheby` binary that contains the compiler, runtime, REPL, test runner, formatter, language server, documentation generator and package manager. All of them are part of v1 (D-031). This chapter specifies the parts of the tooling that affect how programs are written, built and shared. Command-line details that do not affect programs (flag spellings, output formats) are informative.

## 13.1 The cheby command

| Command                                    | Purpose                                                                               | Decisions           |
| ------------------------------------------ | ------------------------------------------------------------------------------------- | ------------------- |
| `cheby new <name>`                         | create a package                                                                      | D-097, D-1032       |
| `cheby check`                              | type-check the package without producing artifacts                                    | D-282, D-459, D-550 |
| `cheby build [module_path]`                | compile a module's `main`, for `native` (AOT) or `js`                                 | D-006, D-007, D-937 |
| `cheby run [module_path]`                  | compile with the JIT and run a module's `main`                                        | D-007, D-019, D-137 |
| `cheby repl`                               | interactive session ([§13.5](#135-repl))                                              | D-008, D-043, D-098 |
| `cheby test`                               | run `test` blocks ([§13.6](#136-tests))                                               | D-055, D-541        |
| `cheby fmt`                                | format source files ([§13.7](#137-formatter))                                         | D-079, D-1031       |
| `cheby lsp`                                | language server over stdio ([§13.11](#1311-language-server))                          | D-031               |
| `cheby doc [path]`                         | look an API up, or generate HTML ([§13.10](#1310-documentation))                      | D-078, D-1947       |
| `cheby verify`                             | prove a package's contracts and write `cheby.proofs` ([§13.14](#1314-verification))   | D-2344, D-2537      |
| `cheby add`, `cheby update`, `cheby fetch` | manage dependencies ([§13.4](#134-dependencies-and-lockfile))                         | D-044, D-097        |
| `cheby capabilities`                       | list the capabilities of a build's packages ([§13.4](#134-dependencies-and-lockfile)) | D-2511              |
| `cheby explain <code>`                     | explain a diagnostic code ([§13.8](#138-diagnostics-and-warnings))                    | D-420               |
| `cheby guide`                              | print the guide for coding agents                                                     | D-1952              |
| `cheby completions <shell>`                | print the script that turns completion on in a shell                                  | D-1958, D-1959      |
| `cheby debugger-script <debugger>`         | print the script that shows Cheby's values in a debugger                              | D-3221              |
| `cheby self update`                        | replace the toolchain with a newer release                                            | D-2122              |

`cheby build --target native` produces an executable. Object files from Cranelift are linked by a linker that the `cheby` binary carries, against link-time files that the toolchain carries too, so a package without native code is built with no C compiler, linker or SDK installed (D-088, D-2471, D-2472). `cheby build --target js` produces a directory of ES modules, or one ES module with `--bundle` (D-074, D-2255, D-2256).

`cheby build [module_path] [--target native|js] [--platform PLATFORM] [-o PATH]` builds one `main`: that of the module that `module_path` names, or of the root module without it, with the tool errors of `cheby run` for a module path that is malformed or names no module with `main` (D-137, D-464, D-937). Without `--target`, the target is `native` when the manifest's `targets` include it, and `js` otherwise. A target that the manifest leaves out is a tool error, as for `cheby check` (D-550, D-937). For `native`, the executable is written to `build/native/<package>` for the root module, and otherwise to `build/native/` followed by the module path with each `::` replaced by `-`, such as `build/native/my_app-tools-migrate`. On Windows the name ends in `.exe`, which `-o` does not add (D-3163). `-o PATH` writes it to `PATH` instead. The file is replaced as a whole, never written in place. Only the executable is written to `build/`, with its debug info beside it, a `.dSYM` directory for macOS and a `.pdb` file for Windows ([§13.12.5](#13125-build-profiles)) (D-2482, D-2920, D-3211). Compile errors are reported first, and then nothing is linked. Warnings are printed to standard error, and success prints nothing else (D-937). An executable runs the program as `cheby run` runs it, with the same output and exit status ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-926).

`--platform` builds the executable for a platform other than the one `cheby` runs on. A platform is an operating system with an architecture ([§12.1](12-targets-and-ffi.md#121-targets)), and its name is one of `macos-aarch64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64` and `windows-aarch64`. Without the flag the executable is for the platform that `cheby` runs on. No other command takes a platform: `cheby run` and `cheby test` run where `cheby` runs (D-2475). The first build for another platform fetches that platform's runtime and link-time files, checks them against a checksum that the `cheby` binary holds, and keeps them in the build cache ([§13.12.4](#13124-build-cache-and-standard-library)) (D-2476). A build for another platform of a package that has native code, its own or a dependency's, is a tool error ([§12.5.4](12-targets-and-ffi.md#1254-native-code-in-packages)) (D-2477). An executable for a Windows platform is linked against libraries of Microsoft, which the first such build fetches, on every platform. The user accepts their licence once, at a prompt on a terminal or through an environment variable, and without the acceptance the build is a tool error that names both ways (D-2479).

_Note:_ in the reference implementation, the libraries are the static C runtime and the import libraries of five system libraries (D-3130, D-3162), from packages that Microsoft publishes on nuget.org and for Visual Studio, whose lengths and hashes `cheby` holds. They are fetched with the `curl` on `PATH` and kept in the build cache, with a record of the acceptance, which covers both Windows platforms. `CHEBY_MICROSOFT_LICENSE=accept` is the variable that accepts the terms (D-3131, D-3132, D-3133).

With `--platform`, the target is `native`, without `--target` too. `--platform` with `--target js` is a tool error, and so is `--platform` in a package whose `targets` leave out `native` (D-2569). A build with `--platform P` writes the executable to `build/P/` in place of `build/native/`, with the names above, and adds `.exe` for a Windows platform, such as `build/windows-x86_64/my_app.exe`. A build without the flag writes to `build/native/`, and `-o` names the file in both (D-2570).

For `js`, the output is the directory `build/js/<package>/`, or `build/js/` followed by the module path with each `::` replaced by `-`, or the directory that `-o` names (D-2255). It holds:

- `main.mjs`, which starts the program when a host loads it, and `program.mjs`, which exports `run(options)`. `run` starts the program and returns a `Promise` of its exit status, and `main.mjs` only calls it with no options. The optional fields of `options` are `stdout`, `stderr`, `stdin`, `args` and `env`: where the program's output goes, where its input comes from, its arguments and its environment variables. A field that is left out keeps the host's own: the process's on Node and Bun, and the model of [§12.3.4](12-targets-and-ffi.md#1234-js-hosts) in a browser. `run` is the only function that a JS build offers to JS code (D-2253, D-2254). `stdout` and `stderr` are functions that get text, `stdin` is text, bytes, an iterable of them, which may be asynchronous, or a stream such as a `ReadableStream`, `args` is an array of strings, and `env` is an object of strings. An option of another type rejects the `Promise`. `run` never ends the host's process: `main.mjs` does that, with the status. `run` may be called again when the last run has ended, and a call while one is under way is rejected (D-2295).
- one `.cheby.mjs` file for each Cheby module of the program that has code in it, the package's, its dependencies' and the standard library's, in a directory per package: module `geo::shapes` is `geo/shapes.cheby.mjs`, and the root module is `geo/main.cheby.mjs` (D-2255, D-2299).
- the JS runtime, which the toolchain carries, so the output needs no other package and no network (D-2255).
- the type declarations `program.d.mts`, beside `program.mjs`, and `ffi.d.mts`, beside the module behind `cheby:ffi` when a foreign file uses it, so that TypeScript checks the code that calls `run` and the foreign files. They are fixed texts of the toolchain (D-2297).
- every foreign file that an `@external(js, "./…", …)` names, at the same place relative to its module, with the relative files it imports ([§12.5](12-targets-and-ffi.md#125-foreign-functions)) (D-208, D-2258). A file of the package outside `src/` goes to the directory `$root/` of its package, and the imports that name it are rewritten. A file that symbolic links reach under several names is copied once, at the place of the file itself (D-2300).
- source maps, as described below (D-2259).

`--bundle` writes one ES module instead, `build/js/<package>.mjs` or the file that `-o` names. It holds the generated code, the standard library, the runtime and the package's foreign files with the files they import. Under `--bundle` a foreign file may use a static `import` from a relative file of its package, from a host module and from `cheby:ffi` ([§12.5.2](12-targets-and-ffi.md#1252-js-abi)), an `export` of a `const`, `function` or `class` declaration, and `export { a as b }`. Every other module form is a tool error that names the file, the line and the form: an import cycle between foreign files, a top-level `await`, `export * from`, `import.meta`, an exported `let` or `var`, and a dynamic `import()` of a relative file. Imports of host modules and of bare specifiers stay imports of the bundle. A file that is neither `.mjs` nor `.js`, such as one of JSON, is a tool error too (D-2300). Without `--bundle` a foreign file is copied as written, and every form works (D-2256, ADR-0092). A bundle exports `run`, and it starts the program only when the host loads it as its entry: as the script that the command names on Node and Bun, and in a page as the `src` of a module script or as a worker. A module that imports it gets `run` and starts nothing (D-2296). `<name>.d.mts` beside the bundle has the types of `run` (D-2297). `--minify` shortens the names and the text of a bundle and changes nothing a program can observe. It needs `--bundle`, and without it is a tool error (D-2257). The licence comments of foreign files stay, at the end of the bundle (D-2298).

A debug JS build writes a source map beside each output file, with the source text in it, and each output file names its map. A `--release` build writes none. With `--source-maps` a release build writes them to a sibling directory, `build/js/<package>.maps/`, or the output path with `.maps` added when `-o` is given, and the output names no map, so publishing a release output never publishes a map. A bundle has one map. Every JS build holds, as a native executable does, the location of each panic and the names of types, constructors and fields that debug printing writes, and readable function names unless `--minify` shortens them (D-2259).

In a library ([§13.3](#133-manifest)), `cheby build` without a module path compiles every module of the package and reports errors as a program's build does, but links nothing and writes no output file (D-1852), so `-o` is a tool error there (D-1875). With a module path it builds that module's `main`, as in a program (D-1855).

_Note:_ the reference implementation links every executable with `lld`, which a released `cheby` holds, with fixed flags, so the environment never changes an executable (D-1112, D-2472, D-3180). A package without native code needs nothing installed (D-2471). On Linux it is linked against stub libraries of glibc 2.28 that `cheby` writes (D-2754, D-2755), and on macOS against text stubs of `libSystem` that `cheby` writes, and the executable carries the ad-hoc signature that macOS on arm64 requires (D-2792, D-2793, D-2795). On Windows every executable is linked against Microsoft's libraries (D-3163). Native code is linked on Linux and macOS with the libraries that the C compiler of the host uses, so such an executable may need the glibc of its host (D-3181). A failed link is a tool error that shows the linker's status and its unparsed output (D-933, D-1114). An executable for another platform is built from the same program with that platform's instruction set, and its constants are evaluated on the platform that `cheby` runs on (D-3183). A released `cheby` downloads the other platform's files from its own release with `curl`, once the program has compiled, and a nightly release keeps them for 30 days. A `cheby` built from source holds no checksums and downloads nothing: the environment variable `CHEBY_PACKS` names a directory with the files (D-3184, D-3192). It builds with the debug profile ([§13.12.5](#13125-build-profiles)) (D-1037).

`cheby check` parses and type-checks the package, including `test` blocks and the cross-target checks of [§12.6](12-targets-and-ffi.md#126-target-specific-code), and reports diagnostics like `cheby build`. Like `cheby build`, it evaluates constants ([§13.9](#139-compile-time-evaluation)) and reports their panics and exceeded limits (D-459). It evaluates every constant of the local package, and none when an earlier check reported an error (D-534). Until the toolchain can evaluate constants, it checks them without evaluating them ([§13.8](#138-diagnostics-and-warnings)) (D-478). It writes no output files, but may use the build cache ([§13.12.4](#13124-build-cache-and-standard-library)) (D-282).

`cheby check --target native` or `cheby check --target js` checks the code as it runs on that target only, so the cross-target check of [§12.6](12-targets-and-ffi.md#126-target-specific-code) reports only uses that would fail there. A target that the manifest's `targets` leaves out is a tool error, such as "the package does not target `js`" (D-550).

`cheby check --fix` applies the sure fixes of the diagnostics to the package's own files and checks again ([§13.8.2](#1382-sure-fixes-and-cheby-check---fix)) (D-1945).

`cheby check`, `cheby run` and `cheby test` take a single file in place of a package: `cheby check FILE`, `cheby run FILE [-- args]` and `cheby test FILE [FILTER]`, where `FILE` is a path that ends in `.cheby` (D-1949). The file is the only module of a package that has no `cheby.toml`. The package and the module are named `script`, the version is `0.0.0`, the targets are the default ones, and there are no dependencies, so the file imports the standard library alone. No `cheby.toml` is read, also when one is above the file. `cheby run FILE` runs the file's `main`, and `cheby test FILE` its `test` blocks, whose full names start with `script`. A diagnostic names the file by the path as it was given, and `cheby check --fix FILE` writes to the file. The warning for an unused package-visible item ([§13.8](#138-diagnostics-and-warnings)) is not reported, since a single file has no other module that could use one. Such a file has every capability ([§7.8](07-modules-and-packages.md#78-capabilities)) (D-2500).

A file under the `src/` directory of a package is a module of that package and is not taken alone, since its imports of the package's modules would not resolve: naming it is a tool error that names the package (D-1949).

`cheby check -` and `cheby run -` read the source from standard input and show it as `<stdin>`. The program then finds its own standard input at its end. `cheby check --fix -` and `cheby test -` are tool errors (D-1949).

`cheby check`, `cheby run` and `cheby test` accept `--watch`: the command runs once, and again after each change of its sources, until Ctrl-C ends it with status `130` (D-3289). Each run is a process of its own with the same arguments. The sources are `cheby.toml`, `cheby.lock`, the `.cheby`, `.c` and `.h` files under `src/`, the C sources that `[native]` names elsewhere, and the same files of the dependencies that are read in place, or the single file that the command was given. Saving a file without an edit counts as a change, and a file that only the program reads does not (D-3290). When a change comes while the program or the tests still run, they are stopped first, as SIGTERM stops a program ([§10.10](10-concurrency.md#1010-program-entry-and-exit)), so a `process::until_interrupted` scope can close what it holds. What still runs after five seconds is killed (D-3291). `--watch` with `-` in place of a file is a tool error, and `cheby check --watch --fix` is a usage error (D-3289). _Note:_ on a terminal the screen is cleared between two runs, and elsewhere a line names the file that changed (D-3293).

`cheby explain` prints the long explanation of a diagnostic code such as `E0012`, with examples and fixes ([§13.8](#138-diagnostics-and-warnings)) (D-420).

`cheby guide` prints the guide for coding agents to standard output: what differs in Cheby from the languages a language model has seen, small programs, one of them with property tests and one whose contracts `cheby verify` proves, and the commands that answer a question, such as `cheby check --fix` and `cheby doc <path>`. `cheby new` writes the same text as `AGENTS.md`. The guide's text is informative, and it changes with the toolchain (D-1952, D-1982, D-2673, D-3080).

`cheby completions <shell>` prints to standard output a script that turns completion of the `cheby` command on in `bash`, `elvish`, `fish`, `powershell` or `zsh`. The script holds no list of commands: it asks `cheby` for the candidates each time. A shell should therefore run the command and source its output when it starts, and keep no copy, since the script and the way it asks are not specified and change with the toolchain (D-1958).

`cheby debugger-script <debugger>` prints to standard output the formatters that show Cheby's values in `gdb` or `lldb`, or the `natvis` file of Windows's debuggers ([§13.12.5](#13125-build-profiles)). They fit executables that the same `cheby` built (D-3221).

Completion offers the commands, their flags and the values a flag lists, and `random` for `cheby test --seed`, but nothing for `--cases` (D-1980). It also offers, from the working directory (D-1959):

- for `cheby explain`, the diagnostic codes;
- for `cheby build`, `cheby run` and `cheby test --module`, the module paths of the package;
- for `cheby check`, `cheby run`, `cheby test` and `cheby fmt`, the `.cheby` files and the directories;
- for `cheby test`, the names of the package's tests, and after a file the names of that file's tests, since a test's name is a filter that selects it ([§13.6](#136-tests));
- for `cheby doc`, the modules and the items its lookup finds ([§13.10](#1310-documentation)).

A completion reports no error. When the package cannot be read, it offers nothing. In bash, a path with `::` and a name with spaces complete as in the other shells (D-1960).

`cheby self update [--stable | --nightly] [--version <version>]` replaces the running `cheby` with a released toolchain: the newest release of its own channel, stable or nightly, the newest release of the channel that `--stable` or `--nightly` names, or the stable release `<version>`. When that release is the one running, it says so and changes nothing. A failed download, a release that does not match its checksum and a binary that cannot be replaced are tool errors, and each leaves the running toolchain in place. Only a released toolchain updates itself: in a toolchain built from source, the command is a tool error (D-2122).

_Note:_ the reference implementation downloads releases from the repository's GitHub Releases with the `curl` found on `PATH`, unpacks them with the `tar` found on `PATH`, and checks them against the release's `SHA256SUMS` (D-2114, D-2122). Windows does not replace a program that runs, so the old binary is renamed there, and a later `cheby` deletes it (D-3243).

Every command takes a global `--color=auto|always|never` flag, which says whether diagnostics and other errors are colored ([§13.8](#138-diagnostics-and-warnings)) (D-467).

Every command also takes a global `--format=text|json` flag. With `json`, diagnostics and other errors are written as JSON, one object per line ([§13.8.1](#1381-json-output)), and `cheby test` writes its results that way too ([§13.6](#136-tests)). `text` is the default (D-1944, D-1946).

`cheby check`, `cheby build`, `cheby run`, `cheby test` and `cheby repl` accept `--deny-warnings`, which turns warnings into errors ([§13.8](#138-diagnostics-and-warnings)) (D-080, D-549, D-937).

`-j N` or `--jobs N` sets the number of worker threads for the build graph and code generation. The default is the available parallelism. Output never depends on it ([§13.12.6](#13126-deterministic-builds)) (D-264, D-551). It is a global option, accepted before or after the subcommand, so scripts may pass it to every command. `cheby check`, `cheby build`, `cheby run`, `cheby test` and `cheby repl` use it, and the other commands ignore it (D-937). `N` must be greater than zero, and `-j 0` is a usage error (D-622).

`cheby run` runs the `main` of the module named by its module path argument, for example `cheby run my_app::tools::migrate`. Without an argument it runs the root module's `main` (D-137), and in a library that is a tool error (D-1855). `main` may have any visibility, including `priv` (D-163). A module path that is malformed, names no module of the package, or names a module without `main` is a tool error (D-464). A `main` that does not exist on the target ([§12.6](12-targets-and-ffi.md#126-target-specific-code)) does not count, so a module whose `main` is `js`'s has no `main` on `native`, and the other way round (D-1333, D-2261). Compile errors are reported first, and then nothing runs. Warnings are printed to standard error before the program starts (D-464).

`cheby run` and `cheby test` take `--target native` or `--target js`. Without the flag the target is `native` when the manifest's `targets` include it, and `js` otherwise, as for `cheby build`, and a target that the manifest leaves out is a tool error (D-2261). For `js` they build into the cache and start a JS host as a child process, which gets the program's arguments, standard streams and environment, and whose exit status is the command's. `--host node` or `--host bun` chooses the host, `node` without the flag, and it is found on `PATH`. A host that is missing, or older than [§12.1](12-targets-and-ffi.md#121-targets) allows, is a tool error that names the host and the version needed. `--host` with the `native` target is a tool error. No command starts a browser, and the REPL runs on `native` only ([§13.5](#135-repl)) (D-2260).

`cheby test` accepts five flags for property tests ([§13.6.1](#1361-property-tests)): `--seed N` and `--seed random` set the seed of the run, `--cases N` sets the default number of cases of a property, `--no-failure-file` leaves `cheby.failures` unread and unwritten, and `--prune-failures` removes its stale entries (D-1831). The `N` of `--seed` is a whole number from 0 to 2⁵³−1, and that of `--cases` one from 1 to 2⁵³−1. Any other value, and `--prune-failures` together with `--no-failure-file`, is a usage error with status 2 (D-1976, D-1980). The message of a bad `--seed` ends with `` expected `random` or a whole number from 0 to 9007199254740991 ``, and a negative number after `--seed` or `--cases` is read as the flag's value, so `--cases -3` reports the range (D-2002). Each `N` is read as a signed decimal number, so a sign and leading zeros are accepted: `--seed +7` and `--seed 007` are seed 7, and `--seed -0` is seed 0 (D-2011). `cheby test FILE` has no failure file, so `--prune-failures` with a file is a tool error (D-1976).

`cheby run` and `cheby test` accept `--reuse-report`, which writes to standard error one line for each place where reuse in place ([§9.3](09-memory-model.md#93-reuse)) was considered, saying whether it happens and, when it does not, why. The lines are sorted by location: file, line, column, then text. A standard-library kernel that updates in place when its argument is unique at run time ([§9.3](09-memory-model.md#93-reuse)) gets a line that states that condition (D-170, D-525, D-717, D-852). The exact text of the lines is informative.

The report is written after the warnings and before anything runs. Its places are the expressions that build a constructor with fields or a tuple in the package's own modules, never in the standard library or a dependency. A line says that the expression reuses a named value when that value is unique, or why it does not: the value is used again later or released elsewhere, it is borrowed from the caller, it is a constant, or no value of the same size is released before the expression. A kernel line is printed for a call that is not a tail call and passes, as the argument the kernel updates, a local at its last use that is not borrowed, not passed twice and not always a constant, when no other live value of the function holds it. Such a line is a claim about one function: a reference that a caller holds, or that a called function makes, such as by returning its argument or a static object, is not seen, so the kernel may still copy at run time, and the line says "when it is unique at run time". The flag never changes the compiled code (D-852). A `cheby test` build may report differently from a `cheby run` build of the same module, because a test build infers borrowing together with the tests ([§9.2](09-memory-model.md#92-reference-counting)) (D-779, D-813). _Note:_ the reference implementation's hidden setting `CHEBY_RC=naive`, which turns borrowing, reuse, fusion and constant propagation off to check them against naive reference counting, makes the report the single line `reuse: reuse is off (CHEBY_RC=naive)` (D-746, D-808, D-850, D-852).

`cheby run` and `cheby repl` produce no output files: they run code in memory with the JIT (D-007, D-019). Like every command, they may read and write the build cache ([§13.12.4](#13124-build-cache-and-standard-library)), and the JIT runs the same compiled code that `cheby build` links into an executable (D-254, D-255, D-914).

`cheby new <name>` creates a directory `<name>` with a `cheby.toml` that has the name, version `0.1.0` and `capabilities = []` ([§7.8](07-modules-and-packages.md#78-capabilities), D-2638), a `src/main.cheby` whose `main` prints a greeting, a `.gitignore` that lists `build/`, and an `AGENTS.md` with the toolchain's guide for coding agents, which `--no-guide` leaves out (D-1952). It also has a directory `docs/` with a first page and a `.nojekyll`, and the manifest names `docs` in `[doc]`, so `cheby doc` writes its pages where GitHub Pages can publish them ([§13.10](#1310-documentation)). `--no-docs` leaves the directory and the table out (D-2443). It prints nothing on success. With `--library`, the manifest also has `kind = "library"`, and `src/main.cheby` has one `pub` function, with an example in its doc comment, and a test instead of `main` (D-1872, D-2443). A name that is not a valid package name, `std` included, which [§7.1](07-modules-and-packages.md#71-packages) reserves, or a path that already exists, is a tool error that writes nothing, and a write that fails removes what the command created (D-1032, D-1214, D-1215).

## 13.2 Project layout

```
my_app/
  cheby.toml      manifest (D-097)
  cheby.lock      lockfile (D-097)
  cheby.failures  failing cases of property tests, kept by cheby test (D-1828)
  cheby.proofs    proved checks, written by cheby verify (D-2537)
  src/            modules (D-162)
    main.cheby    root module, path my_app (D-142)
    web.cheby     my_app::web
    web/
      router.cheby  my_app::web::router
  build/          output of cheby build, not checked in
    native/
      my_app      the executable of the root module's main (D-937)
    js/
      my_app/     the ES modules of a JS build (D-2255)
```

Module paths follow from file paths ([§7.2](07-modules-and-packages.md#72-modules-and-files)). The root module, whose path is just the package name, is `src/main.cheby`, and it cannot also be imported as `my_app::main` (D-142). There are no `internal` directories. Visibility is controlled only by `pub` and `priv` (D-162). Tests live inside the modules they test, so there is no separate test directory (D-055). `cheby.failures` is the one file that `cheby test` writes into a package ([§13.6.1](#1361-property-tests)), and a project may commit it or ignore it (D-1828). `cheby verify` writes `cheby.proofs`, which the package commits, since every build reads it ([§13.14.7](#13147-the-proof-file)) (D-2537).

## 13.3 Manifest

`cheby.toml` describes a package (D-097):

```toml
name = "my_app"
version = "0.3.1"
description = "An example application"
licences = ["MIT", "Apache-2.0"]

kind = "program"
targets = ["native", "js"]
capabilities = ["net-connect", "file-read"]

[dependencies]
json = { git = "https://github.com/example/cheby-json", tag = "v1.2.0" }
json_next = { git = "https://github.com/example/cheby-json", tag = "v2.0.0" }
other_json = { git = "https://github.com/other/cheby-json", tag = "v1.0.0" }
http = { git = "https://github.com/example/cheby-http", rev = "4f2a9c1" }
geometry = { path = "../geometry" }

[grants]
"https://github.com/example/cheby-http" = ["net-connect"]

[const-eval]
time-limit = "10s"
memory-limit = "1GiB"

[doc]
output = "docs"

[runtime]
fiber-stack = "16MiB"
main-stack = "256MiB"

[native]
sources = ["src/sqlite_ffi.c"]
libraries = ["sqlite3"]

[verify]
modules = ["my_app::billing"]
level = "strict"
target = "native"
```

Here `json` and `json_next` are majors 1 and 2 of one repository, which are two different packages, and `other_json` is a different repository and so a different package, whatever its own name is ([§7.1](07-modules-and-packages.md#71-packages), D-238).

- `name` is the package name, a `LOWER` identifier ([§7.1](07-modules-and-packages.md#71-packages)). It must not be `std`.
- `version` is a semantic version (D-097).
- `description` is a string, and `licences` is a list of strings.
- `kind` is optional and is `"program"` or `"library"`. It defaults to `"program"` (D-1851).
- `targets` is optional and lists the targets the package supports, `"native"` and/or `"js"`. It defaults to both. When present it must not be empty or name a target twice. Cross-target checks ([§12.6](12-targets-and-ffi.md#126-target-specific-code)) cover only the declared targets (D-190, D-444).
- `capabilities` is optional and lists the capabilities that the package's own code uses ([§7.8](07-modules-and-packages.md#78-capabilities)): any of `"net-connect"`, `"net-listen"`, `"file-read"`, `"file-write"`, `"process"`, `"env"` and `"foreign"`, none of them twice. It defaults to none, as an empty list does (D-2496, D-2508, D-2634).
- Each dependency is keyed by the name used in import paths: the key is the first segment of the dependency's module paths in this package, as in `import json_next::decode` (D-238). In v1 a dependency is a git URL plus a `tag` or a commit `rev` (D-044, D-097), or a `path`, the directory of another package (D-1856).
- A `path` is relative to the directory of the manifest that names it and uses `/` on every platform. An absolute path, a `path` beside `git`, `tag` or `rev`, and a path that names no directory with a `cheby.toml` are compile errors (D-1862).
- A dependency must be a library (D-1854). Its `targets` must include every target that the package naming it is checked or built for (D-1867). A package fetched from git must not have path dependencies (D-1859), but a local directory that overrides a git package may (D-1866).
- A key must be a `LOWER` identifier, must not be `std` and must differ from the package's own `name`. Keys are local to each manifest: two packages may use different keys for the same dependency, and the same key for different ones. Renaming a dependency is just choosing its key, so the dependency's own `name` does not have to be unique in a build (D-192, D-238), except among path dependencies of one major (D-1857).
- The dependency table is designed so that a later registry form, such as `json = "1.2"`, can be added without changing existing entries (D-044).
- The optional `[const-eval]` table raises or lowers the compile-time evaluation limits of [§13.9](#139-compile-time-evaluation) for the package (D-195). `time-limit` is an integer followed by `ms` or `s`, such as `"10s"`, and `memory-limit` is an integer followed by `KiB`, `MiB` or `GiB`, such as `"1GiB"` (D-536). The integer is written in decimal digits and may have leading zeros. It must be greater than zero, because a zero limit would fail every constant and no value means "no limit", and the limit in milliseconds or bytes must fit in 64 bits (D-616).
- The optional `[runtime]` table sets the stack reservations of fibers on native targets ([§10.1](10-concurrency.md#101-fibers)) (D-125, D-660). `fiber-stack` is the reservation of every fiber that does not set its own, 8 MiB by default. `main-stack` is the reservation of the root fiber running `main`, of each test and of each REPL entry, 64 MiB by default in the reference implementation. A value has the form of `memory-limit`, must be from 1 MiB to 16 GiB, and is rounded up to whole pages. Only the table of the package being run, tested or built applies. In a dependency it is checked and has no effect. It has no effect on JS (D-660). An executable takes the table as it was when the executable was built, and does not read `cheby.toml` when it runs (D-927).
- The optional `[native]` table lists the package's C sources, `sources`, and the system libraries it links, `libraries`, as [§12.5.4](12-targets-and-ffi.md#1254-native-code-in-packages) describes. It is allowed only when `targets` includes `native` (D-940).
- The optional `[doc]` table has `output`, the directory where `cheby doc` writes its pages ([§13.10](#1310-documentation)), such as `"docs"`. It is relative to the package and must be inside it, other than the package's own directory and `src` (D-2441). In a dependency it has no effect.
- The optional `[grants]` table maps a git URL, in a form that a dependency's `git` takes ([§13.4](#134-dependencies-and-lockfile)), to a list of capabilities in the form of `capabilities`. It grants the packages of that URL what they may declare ([§13.4](#134-dependencies-and-lockfile)). Two keys that are one URL are a compile error at the second (D-2634). Only the table of the package being checked, built, run or tested applies. In a dependency it is checked and has no effect (D-2499, D-2508).
- The optional `[verify]` table says what `cheby verify` proves ([§13.14](#1314-verification)) (D-2541). `modules` lists the module paths that must verify (D-2349). It is required, each path is one of the package's own modules, starting with its `name`, and none is listed twice. An empty list verifies nothing (D-2708). `level` is `"first"` or `"strict"`, and defaults to `"first"`. `target` is `"native"` or `"js"`, the target against whose integer range overflow is proved, and is allowed only with the strict level, where it defaults to `native` when `targets` include it and to `js` otherwise (D-2347, D-2571). It must be one of the package's `targets` (D-2708).
- The top-level keys are exactly `name`, `version`, `description`, `licences`, `kind`, `targets`, `capabilities`, `[dependencies]`, `[overrides]`, `[grants]`, `[const-eval]`, `[doc]`, `[runtime]`, `[native]` and `[verify]`, a dependency has only `git`, `tag` and `rev`, or only `path`, an override has only `path`, `[const-eval]` has only `time-limit` and `memory-limit`, `[doc]` has only `output`, `[runtime]` has only `fiber-stack` and `main-stack`, `[native]` has only `sources` and `libraries`, and `[verify]` has only `modules`, `level` and `target`. Any other key is a compile error, so a misspelled key such as `verison` is never ignored silently (D-444, D-536, D-660, D-940, D-1851, D-1856, D-2508, D-2541). A value of the wrong form in `[const-eval]` or `[runtime]`, or a `[runtime]` value outside its range, is a compile error too (D-536, D-660).

## 13.4 Dependencies and lockfile

Git dependencies are fetched directly from their URLs, and path dependencies are read from their directories (D-1856). There is no central registry in v1 (D-044).

- `cheby.lock` records, for every package identity in the build ([§7.1](07-modules-and-packages.md#71-packages)), direct or indirect, its URL, its major version, the chosen version, the exact commit and a checksum of its contents (D-044, D-097, D-238). Builds use the lockfile and fail if a checksum does not match. A path dependency has no entry, and its git dependencies have theirs (D-1870).
- `cheby.lock` is TOML, with a `[[package]]` for each identity that holds `url`, `major`, `version`, `source`, `commit`, `checksum` and `required`, the tags and revs that manifests require of the package (D-1880). The checksum is SHA-256 over the path, the executable bit and the contents of each of the package's files. Every command that loads a package verifies it, and a mismatch is a tool error (D-1878).
- `cheby add <url>` adds a dependency to the manifest and lockfile, at the newest tag that is a release version unless `--tag` or `--rev` names another, under the package's name or `--name`. It looks up only that package: what is locked stays, unless the added package needs a higher version of it (D-1895). `cheby update` re-resolves tags and refreshes the lockfile, and leaves the manifest as it is. `cheby fetch` downloads what the lockfile names (D-1882), and asks for a commit itself when no branch and no tag holds it (D-1887).
- Only these three commands use the network. In any other, a dependency that the lockfile does not name, or that is not downloaded, is a compile error (D-1881).
- A URL is `https://`, `ssh://` or the scp-style `git@host:path`, without a password, a query, a fragment or an escape. The package is at the root of its repository, which holds no submodules, symbolic links or Git LFS files (D-1879).
- _Note:_ the reference implementation runs the `git` found on `PATH` (D-1876) and keeps sources in the cache directory, in `pkg/`, which is never trimmed (D-1877). On Windows, whose files have no executable bit, the store lists the executable files beside the package's directory, and a package with a file name that Windows cannot store is an error (D-3155).
- The identity of a git dependency is its URL together with a major version, so different majors of one URL are different packages and may all be in one build under different keys ([§7.1](07-modules-and-packages.md#71-packages), D-238).
- The major version is the first non-zero part of the version, as in Cargo (D-239). `1.4.2` and `1.9.0` share major `1`, `0.1.3` and `0.1.8` share major `0.1`, while `0.1` and `0.2` are different majors, and every `0.0.z` release is a major of its own. A version whose parts are all zero, `0.0.0`, is its own major too.
- A build contains exactly one version of each package identity. Versions are chosen by minimal version selection, as in Go, so requirements within one major never conflict (D-192, D-238).
- The version of a dependency is the `version` in its `cheby.toml` at the fetched tag or commit, and it is authoritative. A tag should spell the same version, such as `v1.2.0`. For a `rev`, the version at that commit is used for version selection. Two required commits of one identity that claim the same version, or a `rev` chosen by version selection while another `rev` names a different commit, are an error reported by `cheby update` (D-238, D-1885).
- The root manifest's table `[overrides]` maps a git URL to a local directory that replaces that package in the whole build, as in `"https://github.com/example/cheby-json" = { path = "../json" }` (D-1860). The directory's `version` must be in the major it replaces, and its `name` is free. Its locations show the git URL, and the lockfile keeps the git entry unused (D-1865).
- The errors of a dependency's modules are reported and their warnings are not, and `--deny-warnings` is about the package itself (D-1868).
- Every git package of a build whose set of capabilities ([§7.8](07-modules-and-packages.md#78-capabilities)) is not empty must have a grant in the `[grants]` table of the root manifest ([§13.3](#133-manifest)) that covers its set. A missing grant, or one that leaves a declared capability out, is a compile error at the root manifest, which names the package, the chain of dependencies that brings it into the build, and the line to add (D-2499, D-2514).
- The error is reported at the grant when there is one, and otherwise at the key of the root's `[dependencies]` that brings the package in. The chain is the first one in the order of the manifests, and the line to add grants the union of the existing grant and of the sets of every major of the URL in the build (D-2738). The check reads only manifests, and its errors do not stop the check of the package's code (D-2736).
- A grant covers every major of its URL in the build. A directory that overrides a git package takes that package's grant. A path dependency needs no grant (D-2499, D-2509).
- A grant that names a capability its package does not declare, and a grant for a URL that no package of the build has, are warnings (D-2512). A name is wider than the set only when no major of its URL in the build declares it. Both warnings are given only when every dependency of the build loaded with no error and the root manifest has none, since a package that failed to load has no set (D-2739).
- `cheby add` writes a grant, with exactly the declared set, for each git package that it brings into the build for the first time and whose set is not empty, and prints those lines. It writes none for a package that was locked before and that it raises to a higher version. `cheby update` prints each package whose set changed, with the capabilities added and removed, and writes no grant, so a dependency that gains a capability in an update stops the build until the root grants it (D-2510).
- The grant that `cheby add` writes is the union of the sets of every major of the URL in the build, in the place where the error's line would go, and a URL that the root grants already keeps its grant. A `[grants]` written inline or by dotted keys stops `cheby add` before it writes anything (D-2802). `cheby add` prints the changes of sets too, and a package compares its set with the one it had in the lockfile before, or for a new major with that of the last package of its URL (D-2803).
- _Note:_ the reference implementation prints a grant as `granted "https://github.com/example/net" = ["net-connect"]` and a change of a set as `capabilities of github.com/example/net@1.1.0: added ["env"], removed ["file-read"]` (D-2802, D-2803).
- A release that adds a capability need not be a new major (D-2513).
- `cheby capabilities` lists every package of the build, the root, the path dependencies and the git packages, each with its version and its set, and for a git package whether its grant covers the set, is missing, or is wider. It uses no network, and `--format json` writes the list as JSON. It is a listing and not a check, so its status is 0 whatever the grants are (D-2511). It lists the root first, then the path dependencies, then the git packages, each group sorted, and reads manifests alone, so a package that is not downloaded is an error (D-2804).
- _Note:_ the reference implementation writes a line such as `github.com/example/net@1.1.0 (git): ["net-connect", "env"], the grant leaves out ["env"]`, and one JSON object of type `package` per package, with the fields that D-2804 lists.
- Applications should commit `cheby.lock`.
- The standard library is not a dependency. It is part of the toolchain and versioned with it (D-058).
- A package's URL has a canonical form: without the scheme or a user name, with the host in lower case, without a trailing `.git` or `/`, and with an scp-style `git@host:path` written as `host/path`, as in `github.com/example/cheby-json`. Two URLs are one URL exactly when their canonical forms are equal ([§7.1](07-modules-and-packages.md#71-packages)), and a package identity is displayed, for example in diagnostics, by its canonical URL (D-468).

A central registry may be added later. Its introduction must not break git dependencies (D-044).

## 13.5 REPL

`cheby repl` is an interactive session backed by the Cranelift JIT (D-008, D-019). It checks contracts, invariants and refined aliases as every build does ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2531). A session has every capability, inside a package too, where the package's own modules are checked with every capability and its dependencies with their own sets ([§7.8](07-modules-and-packages.md#78-capabilities)) (D-2500, D-2689). The package's `[grants]` apply to its git packages, so a missing grant stops the session from starting, and the warnings on grants are not given ([§13.4](#134-dependencies-and-lockfile)) (D-2740).

### 13.5.1 Inputs

The REPL accepts (D-098):

- expressions, whose value is printed with its type,
- `let` and `let assert` statements, which are evaluated once and whose bindings stay available as session values for the rest of the session (D-547),
- declarations: `fn`, `type`, type aliases, `interface` and `const`,
- `import` statements.

Top-level `fn` declarations in the REPL need full signatures, as in a module (D-011). Declarations are type-checked one by one, which the signature rule makes possible (D-011).

The REPL reads one entry at a time (D-605):

- An entry goes on to the next line while a bracket, a block, a string, a raw string or an interpolation is open, or while its last non-blank line starts with `@` or `///`, which an item must follow. What the parser skips does not count: text inside `//` comments and strings, the brackets inside an interpolation, and text from a `/*` to the next `*/`, which is an error since there are no block comments (D-078, D-1541). So `/* ( */ 3` is one entry. An interpolation ends where the lexer ends it ([§2.5.4](02-lexical-structure.md#254-string-interpolation)), so a string inside it, such as the `")"` of `f("{g(")")}")`, ends nothing (D-1656). A `/*` with no `*/` on its line skips only the rest of that line, and counting goes on on the next one, where a later `*/` is plain text (D-1543). So `{`, `/* note`, `}` ends at the `}`, and an unclosed `/*` never keeps the session waiting for a `*/`. The parser still reads such a `/*` to the next `*/` or the end of the entry, so the entry also reports the bracket it hid.
- A `)`, `]` or `}` closes the innermost open bracket of its own kind, and so ends any bracket opened inside that one, as the parser's recovery does (D-1532). A closing bracket that matches nothing ends the entry, and the checker reports it. At the end of input, an unfinished entry is still checked, so its error is reported.
- A function's contract goes between its signature and its body, so an entry that declares a function with no `@external` attribute goes on until its body's `{` opens, and its clause lines are part of it. A type's invariant goes after the type's `}`, which ends the entry, so an entry whose first line of code starts with `invariant` continues the declaration of a type that the entry just before it made: the REPL enters that declaration again with the invariant, which redefines the type ([§13.5.2](#1352-redefinition)) (D-2629). In the same way, an entry whose first line of code starts with `where` continues the alias that the entry just before it declared, which gives a refined alias its condition on the next line ([§4.4.1](04-declarations.md#441-refined-aliases)) (D-2677).
- Text of only blanks and comments is not an entry and takes no number.
- An entry is declarations and imports when its first line that is neither blank nor a `//` comment starts with `@`, `///` or `//!`, or with one of the words `fn` not followed by `(`, `pub`, `priv`, `type`, `interface`, `const`, `import` or `test`. It is checked as a module.
- Any other entry is statements, checked as the body of a block that ends with them (D-1535). When its last statement is an expression whose type is not `Never`, its value is shown ([§13.5.5](#1355-prompt-output-and-standard-streams)). A `use` at the top level ends its entry, and its block's value is shown in the same way (D-1535). The names bound by its top-level `let` and `let assert` statements become session values. A `let guard` binds its names only in the rest of the entry, as a `use` binder does, so they do not (D-1341).
- A shown `Result` is not a discarded result, and a session value is not an unused binding ([§13.8](#138-diagnostics-and-warnings)).
- An entry with an error binds nothing, and its unused-binding warnings are not shown.

Inside a package directory, the REPL loads all of the package's modules and dependencies, and they can be imported (D-098). Each entry is checked as a module `<repl:N>` of the local package, so the package's package-visible items are usable at the prompt after an import, without `:module` (D-606). Outside a package, the session's package is `repl`, version `0.0.0`, with no modules. Every shipped standard-library module can be imported. A `priv` item of an entry is visible only inside that entry, because it never becomes a session name. Types and diagnostics write session items without a `<repl:N>::` qualifier, as in `Point`, while locations keep `<repl:N>:line:col` (D-606). Diagnostics call a statements entry "the entry", and an entry module named on its own "the session", as in "the session has no function `show(Cat) -> String`", because users never write the wrapper of an entry or a module `<repl:N>`, and the entries count as one module for satisfaction (D-629).

Entries are checked for the `native` target only, because the session runs on the native JIT. So a native-only item of the package and an `@external(native, …)` entered at the prompt are usable (D-606). This holds whatever targets the package declares, also when they lack `native`. A package's targets narrow where its code is checked, not whether its items exist (D-190), so in a package for `js` only, its portable items, the standard library and the session's own definitions are usable, while an item that exists only on `js`, such as a function with only an `@external(js, …)`, is E0067 at the prompt: "`alert` exists only on `js`, but the entry runs on `native`" (D-628).

In a session, `env::program_name()` returns the package's name, or `repl` outside a package, and `env::args()` is empty, so transcripts are deterministic (D-612).

### 13.5.2 Redefinition

In a module, names cannot be redefined. The REPL is the one exception, because it is a session rather than a scope:

- **Functions** are late-bound (D-043). Redefining a function with an equal type signature replaces it for every existing caller, through a JIT indirection table. Signatures are equal when they have the same generics, parameter types, clamped parameters and result, whatever the parameter names (D-607). A function with `requires` clauses, or with refined aliases among its parameter types, before or after the redefinition counts as one whose signature changes, since its callers and its values check the clauses that they were compiled with (D-2955). If the signature changes, the new function replaces the old one for later entries, and the REPL re-checks every definition that depends on it and reports each one that no longer type-checks. Until a caller is checked and compiled again, it keeps calling the old function, never code of another signature (D-456, D-607).
- **Foreign functions** follow the same rule. The rule that every `@external(native, …)` naming one symbol gives it the same C signature ([§12.5](12-targets-and-ffi.md#125-foreign-functions)) applies to the session's current definitions only. Replaced definitions and entries that failed to compile do not count, so a redefinition may change a foreign symbol's C signature, while two live definitions with different C signatures are still an error (D-475).
- **Types** can be redefined. Existing values keep the old type, which is now a different type from the new one, and the REPL marks it as stale when printing (D-043).
- **Interfaces** are redefined like types. The old interface and its implementations stay with the old values, and the new interface is a different interface (D-547).
- **Constants** are redefined like functions without parameters. With the same type, readers see the new value. With another type, the definitions that depend on the constant are checked again (D-547, D-607). A context key follows this rule ([§10.11](10-concurrency.md#1011-context-values)): redefined with the same type, its constant is the same key with a new default, and redefined with another type it is a new key, for which no fiber has a value (D-1564). A key constant entered at the prompt has its bare name as its path, so `k` prints as `Key(k)`, and a key of a module that `:reload` replaced keeps the path that diagnostics show, as in `Key(app::db::pool)`. A key's type is compared by identity, so a key whose value type is declared in a reloaded module, or is a session type that was redefined, is a new key after the reload or the redefinition (D-1580).
- **Type aliases** are replaced for later entries. Definitions already checked keep what they were checked against (D-547).
- **`let` bindings** at the REPL prompt may be rebound with the same name, an explicit REPL exception to the no-shadowing rule, since forbidding it would make the REPL unusable (D-193). The no-shadowing rule ([§5.2.3](05-expressions.md#523-no-shadowing)) still applies inside every expression and declaration, but not between prompt entries.

A prompt-level `let` rebinding shadows. Each `let` or `let assert` creates a new session value, whatever its type, and later entries read the new one. Functions, closures and constants checked or evaluated before the rebinding keep reading the binding they were checked against, so a value never changes once it is shown. A `let` rebinding never checks other definitions again (D-608):

```
> let x = 1
> let f = fn() -> Int { x }
> fn read_x() -> Int { x }
> let x = 2
> f()
1 : Int
> read_x()
1 : Int
> x
2 : Int
```

When a function or constant is redefined with another signature or type, every current function and constant whose signature or body names it is checked again from its own text, in the order the definitions entered the session. That includes those that named an earlier definition of the name, and those that relied on the function for interface satisfaction. Each one that checks is compiled again and replaces itself. Each one that fails keeps its old definition, and each of its errors gets the note "`f` was checked again because a definition it uses changed its signature; it keeps its old definition". A definition checked again takes its signature from its own text, so it may get another signature, because a type its text names has changed. That is a redefinition with another signature: the definitions that use it are checked again in turn, in the same order, and a definition already waiting is checked once. Their errors get the same note. A definition gets another signature at most once this way, so the checks end (D-1330). A redefinition with the same signature or type checks nothing again, and neither does a `let` rebinding or a redefined type, interface or alias. Definitions already checked keep the old type, interface or alias, and their values of an old type are stale (D-609). `:reload` checks definitions again in the same way when it replaces a module they use ([§13.5.3](#1353-commands)) (D-625). _Note:_ definitions that call each other may be reported and then check once the other has its new signature (D-1330).

An entry that is rejected, because evaluating one of its constants failed or its body panicked, changes nothing in the session: the definitions it replaced are restored (D-607).

_Note:_ a detached fiber ([§13.5.4](#1354-fibers-in-the-repl)) may call a function at any time, also while an entry redefines it (D-194). An existing caller reaches a redefinition with the same signature only once every constant that the new code reads, through its body and the functions it reaches, has been evaluated, so, except in the case below where neither can go on, it calls either the old code or the complete new code (D-712, D-832). A new constant is evaluated only once every redefinition its initializer may call, also through the initializers it forces, has replaced the old code. The entry therefore alternates rounds: the constants that are ready, then the redefinitions that are ready. If neither can go on, every remaining redefinition replaces the old code first and the remaining constants are evaluated after. A caller may then reach new code before a constant that it reads has been evaluated. So within such an entry, constants that do not depend on each other may be evaluated in another order than [§13.9](#139-compile-time-evaluation) gives. The first round whose constants fail rejects the entry with their diagnostics, and constants of later rounds are not evaluated, so their failures are not reported with it (D-535, D-832).

For interface satisfaction ([§8.2](08-interfaces.md#82-satisfaction)), the prompt entries of a session count as one module (D-610):

- A type entered at the prompt satisfies an interface through the session's current functions, whichever entries declared them. After `type Cat { Cat(Int) }` and, in a later entry, `fn show(c: Cat) -> String`, `Cat` satisfies `Show` in every entry after the one with `show`. Definitions checked before keep what they were checked against.
- The visibility rule of [§8.2](08-interfaces.md#82-satisfaction) applies unchanged, and a `priv` function counts only in its own entry.
- Redefining `show` with the same signature replaces the implementation for code checked earlier too. With another signature, the new function counts for later entries, and the definitions that relied on the old one are checked again.
- A session name means one function, so the session satisfies an interface for one type at a time, as a module does (D-045). Entering `fn show(d: Dog) -> String` after `Cat`'s `show` replaces it: later entries see `Dog` satisfy `Show`, and `Cat` no longer.
- A redefined type is a new type. A function that names the old type satisfies the interface for the old type only, and the new type satisfies it once a function that names the new type is entered.
- For types of the package and of the standard library, the rule of [§8.2](08-interfaces.md#82-satisfaction) is unchanged, and functions entered at the prompt never count for them.

### 13.5.3 Commands

| Command        | Meaning                                                                                     |
| -------------- | ------------------------------------------------------------------------------------------- |
| `:type expr`   | show the type of an expression without evaluating it (D-098, D-624)                         |
| `:reload`      | recompile changed modules of the package (D-098, D-625)                                     |
| `:module path` | enter a module, so its `priv` items are visible and its imports are in scope (D-098, D-624) |
| `:module`      | leave the entered module (D-624)                                                            |
| `:help`        | list the commands (D-624)                                                                   |
| `:quit`        | end the session, as the end of input does (D-624)                                           |

A command that succeeds prints nothing, except `:type`, `:help` and the report of `:reload`. An unknown command is the tool error "there is no command `:name`; `:help` lists the commands", and an argument given to `:quit`, `:help` or `:reload` is the tool error "`:name` takes no argument" (D-464, D-624).

`:type expr` checks `expr` as the next entry `<repl:N>`, so it uses up an entry number and its diagnostics have a location of their own. It runs nothing, keeps nothing and shows only errors. On success it prints `<expr text> : <type>`, the type of the final expression written as in diagnostics, also when it is `Never`. Since nothing runs, `:type 1 / 0` prints `1 / 0 : Int` (D-546, D-624). Empty text or a declaration is the tool error "`:type` needs an expression, as in `:type 1 + 2`", and statements whose last one is not an expression, such as `:type let y = 1`, are the tool error "`:type` needs an expression, and the last statement here is not one" (D-624).

`:module path` enters a module of the package or of the standard library, written as in an import, such as `bakery::oven`, `bakery` or `std::list`, and `:module` alone leaves it. A path that names no module is the tool error "there is no module `path`". The prompt stays `> ` (D-624).

Entering a module with `:module` makes the REPL behave as if the input were written at the end of that module: its `priv` items are accessible, package-visible items of its package are accessible (D-162), and the package boundary for `exposed` is that module's package (D-098). For a module of the standard library, every package-visible item of the standard library is visible and every type of it is `exposed`. Only checking changes. Later entries are still modules of the local package ([§13.5.1](#1351-inputs)), but they see the entered module's items, `priv` ones included, and its imports. These names rank as if the session had defined them when the module was entered, so a name the session defines later wins. A definition entered inside a module is checked again inside it ([§13.5.2](#1352-redefinition)) (D-624). _Note:_ the reference implementation checks entries against interfaces in which the entered module's `priv` items are package-visible, and generates code from the real interfaces (D-624).

`:reload` runs package discovery again and compares the text of each module file with the loaded version (D-098, D-625):

- Each module whose text changed, each new module, and each module of the package that imports one of them, transitively, is checked again as a new version, in import order, all or nothing. A module that imports one that failed is not checked, since its errors would only repeat.
- The reload is rejected when a module has a syntax or type error, when the reloaded modules import each other in a cycle (E0040), when package discovery reports an error, or when there is any warning under `--deny-warnings` (D-549). A rejected reload reports its diagnostics and changes no definition or module, not even how values print. Its detached fibers have already been stopped ([§13.5.4](#1354-fibers-in-the-repl)) (D-827).
- When it succeeds, the REPL prints "reloaded `path`" for each new version, in check order. Imports then reach the new versions, including the session's earlier imports and the module entered with `:module`. A session import stays when the new version no longer has one of its items, or has made it `priv`. Each use of that name is then reported as an unknown name, where the use is written, and the name goes on hiding what it hid. An upper-case name lives in two namespaces, and the import binds only those in which the new version still has it, as a fresh `import` would. So when one namespace stays, the name in the other means what it would mean without the import, which may be the prelude's item. A later `:reload` that brings the item back makes the import work again (D-1329). The types of the old versions are stale ([§13.5.5](#1355-prompt-output-and-standard-streams)), and E0054 is checked again over the current modules (D-475).
- Every current session definition that refers to any earlier version of a reloaded module is checked again from its text, in the order the definitions entered the session, as after a redefinition ([§13.5.2](#1352-redefinition)) (D-609). This includes a definition that an earlier `:reload` broke, which still runs code compiled against an older version. Each one that checks is compiled again. Each error of the others gets the note "`f` was checked again because `:reload` changed a module it uses; it keeps its old definition", so a definition that stays broken is reported again at every later `:reload` of the module it uses.
- Package-discovery diagnostics, such as E0037 for a bad file name, are shown even when no module text changed, and an error among them rejects the reload. When no text changed and nothing rejected the reload, `:reload` prints "no module changed".
- Outside a package, `:reload` is the tool error "`:reload` reloads the modules of the package, and this session has no package". A module file that cannot be read is a tool error that changes no definition or module. Both stop the detached fibers first, as every `:reload` does (D-827).

The old versions stay loaded, because session values and compiled code still refer to their items (D-547). In the same way, when a C source of the package's `[native]` table changed, `:reload` loads the package's native code again beside the old: code compiled after the reload calls the new native code, and code compiled before keeps the old ([§12.5.4](12-targets-and-ffi.md#1254-native-code-in-packages)) (D-712, D-941). Two limits hold in M1: a module whose file was deleted stays loaded, and `cheby.toml` is not read again (D-625). _Note:_ the reference implementation gives a new version an internal module path whose last segment carries the reload's generation, as in `store::prices<r1>`. No import can name it, so the new version's symbols never collide with the old version's. The generation counts the `:reload` commands that found a change, and diagnostics show the original path (D-547, D-625).

### 13.5.4 Fibers in the REPL

Each REPL entry runs in its own root scope, as if it were the body of `main` ([§10.10](10-concurrency.md#1010-program-entry-and-exit)). A panic in an entry is printed and does not end the session. The entry unwinds, so the memory it held is released (D-712). A deadlock in an entry ([§10.4](10-concurrency.md#104-detached-fibers)) is judged over the entry's fibers and the session's detached fibers together (D-857). It is reported as `cheby run` reports it, after standard output is flushed, and only the entry's root scope is cancelled: the entry's fibers unwind, the entry changes nothing in the session, as one whose body panicked ([§13.5.2](#1352-redefinition)), and the session continues. The session's detached fibers keep waiting and are listed in the report (D-724, D-859). The session reads the manifest's `[runtime]` table ([§13.3](#133-manifest)) once, when it starts: `:reload` does not apply a changed table, and says nothing about it (D-830). _Note:_ the reference implementation runs the body of each entry on a 64 MiB stack, as it runs `main` and tests, unless the manifest's `main-stack` sets another size ([§13.3](#133-manifest)), and evaluates constants entered at the prompt on the 8 MiB stack of other entries (D-613, D-660).

Detached fibers ([§10.4](10-concurrency.md#104-detached-fibers)) started from the REPL keep running after their entry finishes, until the session ends or `:reload` is used, so servers and background work can be tried interactively (D-194). At `:reload` and at the end of the session, they are cancelled and unwind, in every build, before any session value is released. No user code runs while they unwind (D-712). Every `:reload` stops them first, also outside a package, when no module changed and when the reload is rejected, and detached fibers that later entries start run as usual. A fiber that a `:reload` cannot stop, for the reasons of [§10.10](10-concurrency.md#1010-program-entry-and-exit), is left as it is and stopped again at the end of the session (D-827). Deadlock detection leaves such fibers out: they are not listed in a report and do not count as running, and their pending work on the blocking pool ([§10.9](10-concurrency.md#109-blocking-io)), such as a read of standard input or a `@blocking` call, does not count as pending, so an entry that deadlocks later is reported while they stay blocked (D-857).

A termination while no entry runs, such as a failed write of a detached fiber ([§10.10](10-concurrency.md#1010-program-entry-and-exit)), ends the session before the next prompt, with the exit status it fixed, and nothing more is printed. A termination while `:reload` or the end of the session stops the detached fibers ends the session the same way (D-306, D-709, D-828). A call of `process::exit` is a termination too, so it ends the session with the status it gives, whether an entry or a detached fiber calls it (D-1022, D-1023).

No signal reaches a `process::until_interrupted` scope in the REPL: Ctrl-C keeps the REPL's own behavior, and the scope's body runs as in any scope ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-1073).

A child of `std::process` that an entry starts inherits the real standard streams, as under `cheby run` (D-1918). One that a detached fiber of the session still holds when the session ends is killed with SIGKILL, as at every end of a program ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-1917).

### 13.5.5 Prompt, output and standard streams

The REPL shows its session as follows (D-546):

- The prompt is `> `, and `. ` while an entry goes on to the next line ([§13.5.1](#1351-inputs)) (D-605).
- An expression's value prints as `<debug text> : <type>`, with the type written as in diagnostics ([§13.8](#138-diagnostics-and-warnings)). A `Nil` value prints nothing. A value whose type is stale prints its type followed by ` (stale)`, as described below.
- Declarations and imports print nothing when they succeed.
- A location in an entry is shown as `<repl:N>:line:col` in diagnostics and panic reports, with entries counted from 1.
- On a terminal the REPL has line editing. When standard input is not a terminal, there is no line editing, and each input line is echoed after its prompt, so the output of a session reads as a transcript.
- There is no leak check ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-458).

A type is stale when a later entry redefined it, when it is a `dyn` type whose interface a later entry redefined, or when it belongs to a module of the package that `:reload` replaced ([§13.5.3](#1353-commands)). Wherever a stale type is written, in a value's type, in the output of `:type` and in diagnostics, ` (stale)` follows it, after its type arguments: `Shape (stale)`, `prices::Item<Int> (stale)`, `dyn Named (stale)`. A type that holds a stale type is not stale itself, as in `Holder<Shape (stale)>` and `List<prices::Item (stale)>`. Old and new types share a name, so the marker is what tells them apart. Mixing an old type with its new version is an ordinary type error, such as "expected `List<prices::Item>`, found `List<prices::Item (stale)>`" (D-626).

_Example:_

```
> import std::list
> list::length([1, 2, 3])
3 : Int
> :type list::reverse([1, 2])
list::reverse([1, 2]) : List<Int>
```

The REPL reads its input lines through the same buffered reader of standard input as `io::read_line`. An entry that reads standard input therefore consumes the next lines of a piped session in order, and those lines are not echoed as input. On a terminal, the line editor reads the prompt lines and an entry reads the terminal directly. The REPL flushes standard output before it writes a diagnostic or a panic report to standard error, so earlier output stays ahead of the report (D-548).

_Note:_ a detached fiber of the session reads the same standard input as the prompt, and they take lines in the order they ask for them. A fiber that `:reload` or the end of the session cannot stop because its read waits on the blocking pool ([§10.9](10-concurrency.md#109-blocking-io)) still takes one more line when the read returns, and drops it as it unwinds (D-829).

Before it reads an input line, the REPL flushes standard output, and a failed flush ends it with exit status 1 (D-306). It removes the line's final `\n` or `\r\n` (D-305) and replaces invalid UTF-8 with U+FFFD, as `env::args` does (D-311), because it has no `Result` to report it through. A standard input that cannot be read ends the session as the end of input does (D-575).

_Note:_ the reference implementation tests the REPL with transcripts in `tests/repl/`, in which lines that start with `> ` or `. ` are input and every other line is expected output, with standard output and standard error merged in the order of writes (D-546, D-548). A line that starts with `< ` is a line of standard input that an entry reads. It is fed right after the input line before it and is not echoed, so it is not expected output (D-614).

## 13.6 Tests

`cheby test` compiles the package with its `test` blocks and runs them (D-055):

- Every test runs as a root fiber, like `main`, in its own root scope ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-040, D-723). A test body has type `Nil` or `Result<Nil, E>`. A test passes if its body finishes without panicking and, for a `Result` body, returns `Ok` ([§4.7](04-declarations.md#47-tests)) (D-140).
- The examples in doc comments are compiled and run as tests of the module they are in, with names such as `doc total` ([§13.10.1](#13101-examples-in-doc-comments)) (D-197, D-2438).
- Tests run in parallel, at most as many at once as the scheduler has threads ([§10.2](10-concurrency.md#102-scheduling)), so `CHEBY_THREADS` bounds them as it bounds `cheby run` (D-658, D-723). They cannot interfere through shared data, because all data is immutable (D-004). Tests that run at once still share the process's state: standard input, whose lines they take in an unspecified order, and the scheduler's thread count. So one test's `runtime::set_thread_count` changes what the tests beside it observe and the bound of the tests started after it, which is read when each test starts (D-835).
- Detached fibers that a test, or a fiber the test started, spawns end when the test ends: they are cancelled and unwind, in every build, and no user code runs while they do ([§10.4](10-concurrency.md#104-detached-fibers)) (D-723, D-782, D-799).
- A deadlock in a test ([§10.4](10-concurrency.md#104-detached-fibers)) fails the test, whose failure block holds the deadlock report. The test's root scope is cancelled, so its fibers unwind, its detached fibers are then torn down as at the end of every test, and the other tests go on (D-724, D-859). A deadlock inside a case of a property fails that case instead ([§13.6.1](#1361-property-tests)) (D-1838).
- A call of `process::exit(n)` in a test fails that test with the message `process::exit called with status n`. The test's fibers stop as when a test ends, and the other tests go on (D-1023). Inside a case of a property the call fails the case (D-1841).
- A child that a test starts with `std::process` ends with the test's fibers, which unwind, so its `process::with_child` stops it ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-1294, D-1917). An inherited standard output or standard error of such a child goes to a temporary file, whose bytes join the test's captured output when the child is reaped, so they stay with their test in source order (D-723). The order between the child's output and the test's own writes while the child runs is not kept, nor the order between the child's two streams. When an unwinding body kills such a child and leaves it to the reaper, the test's capture keeps the file and joins its bytes when the test ends, after the test's other output (D-1922). An inherited standard input is the process's, as `io::read_line` has it in a test (D-1918).
- No signal reaches a `process::until_interrupted` scope in a test: Ctrl-C keeps the host's behavior, and the scope's body runs as in any scope ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-1073).
- `cheby test` creates one directory per run under the host's temporary directory and removes it, with everything in it, when the run ends, after failed tests too. Every `file::with_temp_dir` of the run creates its directory under it, so a test that panics or is cancelled, which leaves its own directory in place, leaves nothing behind once the run ends. The paths under it differ from run to run, so they are never part of a golden (D-1066, D-1067). If the directory cannot be created, the run's directories go under the host's temporary directory, where a failing test's directory stays (D-1206). Inside a case of a property, `file::with_temp_dir` creates its directory under a directory of the case, which is removed when the case ends (D-1841).
- A test run checks contracts, invariants and refined aliases as every other build does ([§11.9](11-errors-and-panics.md#119-contracts)), so the standard library and dependencies are compiled the same for `cheby test` and `cheby run` (D-2531, D-2532).
- Test output reports each failure with its panic message, which for `assert` includes both sides of a failing comparison (D-096). A test whose body returns `Err(e)` shows `e` as `main` prints it ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-529).
- Tests can be filtered by name and by module: `cheby test [FILTER] [--module PATH]`. A test's full name is `<module path> "<test name>"`. `FILTER` selects the tests whose full name contains it, and `--module` selects the tests of that module and its submodules (D-541). `PATH` must be a well-formed module path that is a module of the package or the prefix of one. Otherwise the command stops with status 1 before any test is compiled, with the tool error "`x` is not a module path" or "there is no module `x` in this package", as `cheby run` does ([§13.1](#131-the-cheby-command)) (D-464, D-597).
- `cheby test` selects only the tests that exist on its target ([§13.1](#131-the-cheby-command)): a test's targets, including its module's `@!target`, and for a local test the package's `targets` too, must contain that target. A test that exists only on the other target is neither run nor counted as filtered out ([§12.6](12-targets-and-ffi.md#126-target-specific-code)) (D-597, D-2261).
- On `js` the `cheby` process selects the tests, owns the flags, each test's session, `cheby.failures`, `--format json` and the report, which is the same as on `native`. It starts up to `-j N` host processes and gives each whole modules. A host process runs its tests one at a time, and the results are printed in the order `native` prints them. When a host process ends early, the test it was running fails, and a new process takes the tests it had left. A deadlocked test is found when its host has nothing left to do ([§12.3.4](12-targets-and-ffi.md#1234-js-hosts)), and then fails as a deadlocked test does on `native`. A test that never suspends holds its process, since nothing preempts a fiber on JS (D-185, D-2262). The tests of a module are in a file of their own beside the module's, so the program's own files are the same with and without tests (D-2315).
- Test blocks are not compiled into any other build (D-055). They and doc examples are compiled as separate units per module, outside the module's interface artifact and normal cached code, so editing a test never rebuilds other modules for `cheby run` ([§13.12.3](#13123-interface-artifacts-and-recompilation)) (D-265). In a `cheby test` build, a test that tail-calls a package-visible function of another module can change how that function borrows, so editing the test can rebuild the package's modules that use the function, in test builds only (D-813).

A deadlock is detected per test, also while other tests run or wait to start. A test is deadlocked when none of its own fibers, those of its accounting domain, is running or runnable, none of their timers, IO operations or `@blocking` calls is pending, and its root has not finished ([§10.4](10-concurrency.md#104-detached-fibers)) (D-857). Only that test fails, and tests still running or not yet started go on (D-857, D-859). A test's fibers can be woken only by fibers of the same test, because tests share no data (D-004), so one test's deadlock does not depend on the others.

Test blocks are type-checked by `cheby build` as well, so a broken test is caught even when tests are not run. Those of a dependency are neither checked nor compiled in a build of its user (D-1894).

`cheby test` writes to standard output one line per test, `test <module path> "<name>" ... ok` or `... FAILED`. For each failure, a block follows that starts with `---- <module path> "<name>" ----` and holds the panic report, the `Err` text or, for a property that failed, the property's report ([§13.6.1](#1361-property-tests)) (D-1825). A summary ends the output, such as `test result: ok. 3 passed; 0 failed; 1 filtered out`, with `FAILED` in place of `ok` when a test failed. A test's own output on standard output and standard error, including that of the fibers it spawns and what foreign code writes through `cheby.h` ([§12.5.1](12-targets-and-ffi.md#1251-native-abi)), is captured (D-951). Once the test has finished and every test before it has been written, its output is written to the same streams, followed by its line. Tests are written in order, by module path and then in source order, so the output is the same as if the tests ran one after another, whatever order they finish in (D-541, D-598, D-723). The failure blocks follow all the lines, each preceded by an empty line. The summary is preceded by an empty line when a test line was written, and when no test is selected it is the only output (D-598). A test's panic report appears only in its failure block, never on standard error, and standard output is flushed before it is taken (D-595). The exit status is 0 when every selected test passes, also when none is selected, and 1 when one fails. A compile error stops the command with status 1 before any test runs (D-541). A write or flush that ends the program ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) also ends the test run at once: nothing more is printed, and the exit status is 1 (D-306, D-783). A test's own writes go to its capture and never fail, so such a failure comes from `cheby test` itself, when it writes a test's captured output, a test line, a failure block or the summary (D-834).

With `--format json` ([§13.1](#131-the-cheby-command)), `cheby test` writes its results to standard output as JSON, one object per line, in place of the lines, the failure blocks and the summary (D-1946). Each test has a line `{"type":"test","module":…,"name":…,"outcome":…}`, in the order of the text form, with the outcome `"passed"` or `"failed"`. `stdout` and `stderr` follow with what the test wrote to each stream, and a key is left out when the test wrote nothing there. Bytes that are not UTF-8 become U+FFFD, and the output is not written to the streams themselves. A failed test's line ends with `failure`, the text of its failure block without the block's first line. The last line is `{"type":"summary","passed":…,"failed":…,"filtered_out":…}`. No line holds a time, so a run's output is the same every time. Diagnostics and other errors are JSON on standard error ([§13.8.1](#1381-json-output)).

`cheby test --report-failures-only` writes no line for a test that passes and drops what that test wrote, in both formats. The failure blocks and the summary are as without it, and the summary counts every selected test (D-1946).

_Note:_ the reference implementation runs each test on a 64 MiB stack like `main`, unless the manifest's `main-stack` sets another size ([§13.3](#133-manifest)) (D-596, D-660). In M1 it ran tests one after another. A test whose start is refused a stack waits for a running test to end and is started again, and fails only when no other test runs (D-836). A toolchain with debug assertions counts the live objects of each test separately, after the test's detached fibers have ended, and objects still live fail that test with the message of the leak check ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-458, D-541, D-723). Each test counts in an accounting domain of its own, which the fibers it starts inherit (D-691, D-833). A test's check is skipped and counted only when one of its detached fibers cannot be stopped, for the reasons given there (D-710, D-786, D-804), or when a request for memory that the system refused ended in `out of memory` (D-771, D-907). The checks of later tests still run: a skipped fiber that goes on when its call returns releases what it holds into its own test's count, which no other test's check reads (D-833). A deadlocked test fails, so it is not checked, as no failing test is (D-541, D-859).

_Note:_ a test's writes to standard output and standard error go to its capture, with two exceptions that go straight to standard error: a fatal runtime error, and the report that precedes one when a fiber cannot unwind because its code was compiled without unwind edges (D-770). The process ends right after these writes, before any captured output could be written, so captured they would be lost (D-820).

The standard library's `test` blocks sit next to the code they test, in its source files. A build of a user package neither checks them nor compiles them, and the warnings of [§13.8](#138-diagnostics-and-warnings) ignore them. They are checked and run when the standard library itself is tested (D-479). `cheby` has no flag for this. _Note:_ the reference implementation tests the standard library with `cargo xtask test-std`, one module at a time, so a module that does not build does not hide the results of the others (D-542). It checks the standard library through an in-memory package `std_self_test` whose root module imports every shipped std module, and while its tests run `env::program_name()` returns `std_self_test` (D-599). It runs those tests one at a time, without capturing their output, each in an accounting domain of its own, through the runner of `cheby test` with a bound of one test, so their leak checks are those of `cheby test` (D-837). Its deadlock reports locate the calls in std's `test` blocks and their closures as they locate user code, so a deadlocking std test names the line of its wait, while std's other functions stay `std` ([§10.4](10-concurrency.md#104-detached-fibers)) (D-870). Where its std tests live and how their helper items count as used is in the [stdlib README](../stdlib/README.md) (D-630, D-631).

### 13.6.1 Property tests

A **property test** is a test that runs a property of the standard library's [`std::property`](../stdlib/property.md). A property runs its body on many drawn inputs, one **case** per run, and reports the smallest failing case it finds (D-1800). That module's page specifies properties, generators and what a case may do. This section specifies what `cheby test` adds:

- **Seed.** A run of `cheby test` has one seed, a whole number from 0 to 2⁵³−1, which is 0 by default. `--seed N` sets it. `--seed random` takes it from the host and writes `note: seed N` to standard error after the warnings and the reuse report and before the first test, also when no test is selected. A compile error stops the command before the note. A property's cases follow from the seed, the test's full name and the property's number, counted from 1 among the properties its test has started, on any of its fibers. A property that starts while another of the test runs panics and is not counted. So two runs with the same seed test the same cases (D-1807, D-1964, D-1980).
- **Cases.** A property runs 100 cases. `--cases N` sets another default, with `N` at least 1, and `--cases 0` is a usage error. `property::with_cases` in the code wins over the flag (D-1809).
- **Contracts.** A violated `requires` in a case fails the case, as any panic of its body does (D-2342).
- **The failure block.** When a property fails, the failure block of its test holds the property's report alone, with no `panicked at` line of the library: a first line such as `property failed after 10 cases, shrunk in 24 runs`, whose counts take the singular for one, as in `1 case` and `1 run` (D-2025, D-2026), one line for each value the case drew, one for each choice of the case's world that was not its first option, then what ended the case, and last the line `seed: <seed>  replay: <token>`. Every number in it is a count, so the block is the same on every run (D-1805, D-1825). With `CHEBY_BACKTRACE=1` the backtrace of the panic that ended the reported run follows that line ([§11.6](11-errors-and-panics.md#116-panic-and-todo)), with the frames of the property's body only (D-1979, D-1999, D-2009). The [page](../stdlib/property.md#the-report) has the layout.
- **Output.** Each case writes into a capture of its own. What a case writes to standard output and standard error is kept only for the run that the report shows, and a passing property shows nothing of its cases. A table of labels, which a property writes when it ends, is kept, and stands above the test's line with the test's other output. The table of a test's first property has no heading, and that of each later property starts with `property <n>:`. A table counts the generated cases that ran and nothing else: not the entries of `cheby.failures`, the runs of shrinking or the reruns. Under `property::with_replay` it counts the token's one case. A property none of whose counted cases carried a label writes no table and no heading (D-1816, D-1817, D-1962, D-1967, D-1991, D-2001).
- **Inside a case.** A case is a closed world with a schedule, a clock and a network of its own ([§10.12](10-concurrency.md#1012-cases-of-a-property)). A deadlock, a call of `process::exit` and a panic of a detached fiber inside a case fail that case, which the property then makes smaller and reports, where in a plain test the first two fail the test at once and the third is only printed (D-1838, D-1839, D-1841).
- **The failure file.** `cheby test` keeps the failing cases of properties in the file `cheby.failures` next to `cheby.toml` ([§13.2](#132-project-layout)). The file is text. A line that starts with `#` is a comment. An entry is a header line, a `replay:` line and any number of `draw:` lines:

  ```
  # Failing cases of property tests. cheby test runs them first.

  [my_app "an index within the list reads Some" 1]
  replay: AQAG77C__a7K5Ar0irHb0pqACgAAAAEA
  draw: [0]
  draw: 1
  ```

  The header holds the module path, the test's name as debug text ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) and the property's number. The word `native` or `js` follows the number when the entry's run recorded a choice of its case's world, such as a scheduling choice, also when every such choice was the first option and the token holds none, because such an entry is valid only on the target that wrote it (D-1835, D-2047). The `replay:` line holds the token of the case, and each `draw:` line the debug text of one value the case drew, in order. Blank lines are ignored, CRLF line ends are read, and spaces or tabs at the end of a line are dropped. Otherwise each header, `replay:` and `draw:` line must have its written form, and a line that starts with a space or a tab, a line of any other kind and a byte order mark at the start of the file do not parse. Entries may come in any order, with or without a blank line before them, and comment lines may stand anywhere (D-2003). Entries are sorted by module path, then test name, the path and the name's debug text compared as UTF-8 bytes, then property number as a number, then target, none first, then `js`, then `native`, and then by token (D-1975).

  `cheby test` adds an entry when a property fails with a case that the file does not hold, and replaces an entry whose case it made smaller, both only for a test that failed. A property that failed inside a test that caught its panic and passed writes no entry (D-1973), and neither does one that failed on its `property::with_replay` token (D-2004). A property that fails as not deterministic adds no entry, and the entry whose replay gave that failure stays as it was (D-1995). The command reads the file again before it writes, merges, writes a temporary file and renames it. Two entries with the same header and token merge into one. The writer writes a blank line before each entry and LF line ends, and it writes the comment line above first only when the file has no leading comments: a file's own leading comments take that line's place (D-2021). A rewrite keeps the comment paragraphs before the first header at the start of the file, except a run directly above that header that follows an earlier paragraph. So a comment run that starts the file stays at the start also when it is directly above the first header and that entry moves or is pruned. A comment run directly above the first header after an earlier paragraph, and one directly above any later header, moves with its entry. Other comments are dropped (D-2003). Pruning the last entry leaves the file with its leading comments. No file is created when nothing is added, and none is rewritten when nothing changed. A write that fails, or a re-read before the write that does not parse, gives `note: cannot write cheby.failures: <error>` on standard error, writes nothing and does not change the exit status. The `<error>` is the I/O error's text, or `line <N>: <message>` when the re-read does not parse (D-2004). Two runs at once in one package can lose an entry, because the last rename wins (D-1975). A run that a termination ends ([§13.6](#136-tests), D-783) writes no failure file and no notes (D-1985).

  A file that does not parse is a tool error `cheby.failures:<line>: <message>` with status 1 before any test is compiled, and a file that exists but cannot be read, such as a directory of that name, is the tool error `cannot read cheby.failures: <error>`, with the system's error text, in the same way (D-2004). A `draw:` line before the `replay:` line, a second `replay:` line, a property number of 0 and a target word other than `native` and `js` do not parse. With `--no-failure-file` the command neither reads nor writes the file. Only the root package's file is read: a dependency's is never opened (D-1828, D-1975, D-1976, [ADR-0084](../adr/0084-a-failure-file-next-to-the-manifest.md)).
- **Entries run first.** A property runs its entries before its generated cases. An entry that fails is made smaller and reported, with the first line `property failed on a case of cheby.failures, shrunk in M runs`. An entry that passes stays in the file (D-1829).
- **Stale entries.** An entry is **stale** when no test of its name exists on any target, when its test passed without starting a property of its number, when its token cannot be decoded or followed exactly, or when its replay passed and drew values whose debug text differs from its `draw:` lines. A choice above its bound, a choice past the end of the token and choices left over all mean that the token cannot be followed (D-1963), and so does a replay whose case is skipped (D-1994). A read past the end of the token is followed in one case: when it is the first read of a step of a machine of `std::property`, it reads a stop, which ends the commands of that call (D-2206, D-2212). An entry whose replay fails is never stale: it is made smaller, reported and replaced. A test that failed judges only the entries of the properties it ran. An entry of a property that started but gave it no verdict, because the property ran under `property::with_replay`, stopped at an earlier failing entry, or was cut off by a cancellation or `process::exit`, is not judged (D-1989). An entry without `draw:` lines, such as one written by hand from a token, is not stale by its text and gets its lines when it first runs. `cheby test` itself compares the text that a replay drew with the entry's lines (D-1974). An entry outside the filter and `--module`, by the full name of its header, or of a test that the target left out, is not judged. After the summary, `cheby test` writes one line `note: stale entry in cheby.failures: <header> replay: <token>` per stale entry to standard error, in the file's order (D-2004). With `--prune-failures` it runs the selected tests as usual and then removes the stale entries, and the exit status is what it would be without the flag (D-1829).
- **JSON.** With `--format json`, a failed property's report is its test's `failure` text, and a label table and the output of the reported run are in the test's `stdout` and `stderr`. The seed note, the stale notes and the note of a failed write are `{"type":"note"}` lines, and a failure file that does not parse or cannot be read is an `{"type":"error"}` line, on standard error (D-2004). No key holds the seed, the token or the draws. `--report-failures-only` drops a passing test's label table with the rest of its output (D-1981).
- **A single file.** `cheby test FILE` ([§13.1](#131-the-cheby-command)) gives its tests the seed, the number of cases and their full names, and has no failure file: it reads and writes none, and `--prune-failures` is a tool error (D-1976).
- **Other hosts.** Under `cheby run`, in the REPL and in an executable a property runs with seed 0 and 100 cases, uses no failure file, keeps all output and ends, when a case fails, as a panic whose message is the report, located at the call of the property (D-1965). Numbers count per program under `cheby run` and in an executable, and per entry in the REPL (D-1964, D-1996). `cheby run --target js`, a JS build run by hand and a browser are such hosts too. Under `cheby test --target js` a property has the session, the flags and the failure file that it has on `native`, and its entries carry the word `js` (D-1813, D-2262, D-2263).

_Note:_ a passing entry cannot tell a fixed bug from a test that changed, and an entry is valid for one toolchain version (D-1808). A bug that was fixed is pinned best by a plain test written from the values that the report printed.

_Note:_ the reference implementation gives each test a session record with the run's seed, the default number of cases, the test's full name and the test's entries, which private kernels of `std::property` read and write (D-1964). A property that finds no record follows the rule for other hosts. The standard library's own tests get one from `cargo xtask test-std`, whose `--seed` sets its seed, with no failure file (D-1830, D-1983).

## 13.7 Formatter

`cheby fmt` rewrites source files into the one canonical style. It has no configuration options (D-079).

- The output does not depend on the input's layout beyond what the style keeps (such as blank lines between statements and comments).
- Formatting never changes the meaning of a program.
- The clauses of a function's contract ([§4.2.2](04-declarations.md#422-contracts)) are each on a line of their own after the signature, indented by two spaces, and the body's `{` is then on a line of its own (D-2343, D-2549). A comment among them stays at the end of its line or on a line of its own at the clauses' indentation, a single blank line between two clauses is kept, and a blank line before the first clause or before the body is removed (D-2585).
- An invariant ([§4.3.5](04-declarations.md#435-invariants)) is on the line after the type body's `}`, indented by two spaces. A refined alias ([§4.4.1](04-declarations.md#441-refined-aliases)) stays on one line when it fits in 100 columns, and otherwise `where` starts the next line, indented by two spaces (D-2549). Its condition after `=>` is laid out as a contract clause's, and a comment before `where` keeps its place and puts `where` on the next line (D-2676).
- Without arguments, `cheby fmt` formats every `.cheby` file under the package's `src/`. It follows symbolic links but visits each directory and file once (D-1151). With paths, it formats those files, and `-` reads a source from standard input and writes it formatted to standard output. A file with a syntax error is reported and left as it is, and the command then exits with status 1 (D-1031). So is a read-only file, and a symbolic link stays a link while its target is formatted (D-1154).
- `cheby fmt --check` writes nothing. It lists each file that would change on standard output, one per line, and exits with status 1 if any would, for CI (D-1031). A file named on the command line is listed as given, in command-line order. Without arguments, files are listed relative to the package root, in sorted order, and standard input is listed as `-` (D-1146).
- The formatter is part of the compatibility promise: after 1.0, rule changes to the canonical style are allowed, but `cheby fmt` must be able to migrate code when a language change needs it (D-075).

The style itself is defined by the formatter, not by this specification. Examples in this specification use it: two-space indentation, one statement per line (D-1155), trailing commas in multi-line lists (D-1152), a type definition's variants or fields one per line (D-1274), every pipeline broken with `|>` at the start of each line (D-1275), an arm's body starting on the arm's line, with one space before `=>` (D-1276), the `else` block of a guard always broken over lines (D-1343), and `_` between groups of three digits in a decimal number of five or more digits (D-1345).

One part of the style is specified here, because the compiler warns about a file that does not follow it ([§13.8](#138-diagnostics-and-warnings)): the order of a file's imports (D-1953).

- The imports before the first item come in at most three blocks, with one blank line between two blocks and none inside a block: the modules of the standard library, then the modules of other packages, then the modules of the file's own package.
- Inside a block the imports are sorted by module path in byte order, and imports of one path by their whole text.
- A file belongs to the package whose `cheby.toml` is the nearest above it, and standard input to the package around the working directory. A file of no package has no third block.
- A comment on the lines above an import, or at the end of its line, moves with the import. Above the first import, only the comment lines that touch it move, so a file's header stays where it is.
- A comment after the last import is not moved. Nor is an import that follows an item, which is an error ([§7.5](07-modules-and-packages.md#75-imports)).

```cheby
import std::io
import std::list

import json::decode

// The routes of this application.
import my_app::web::router
```

_Note:_ the reference formatter is a pretty printer driven by one line width, 100 columns (D-1252). It writes the imports in their blocks, as above (D-1953). It collapses runs of blank lines into one, keeps comments and single blank lines in their places (D-1149, D-1160, D-1161, ADR-0074), writes files with LF line endings that end with one newline, and never splits a string literal (D-1030). A file of only whitespace formats to the empty file (D-1147). It breaks a type definition's body, a pipeline and a block that is an arm's body over lines even when they fit (D-1274, D-1275, D-1276). It writes a decimal integer literal of five or more digits, or the integer part of such a float literal, with `_` between groups of three digits from the right, so `1000000` becomes `1_000_000` and `10000.5` becomes `10_000.5`. It keeps every literal that already holds a `_`, such as `10_00`, and leaves a shorter literal, a fraction, an exponent and a literal with a base prefix as written (D-1345).

## 13.8 Diagnostics and warnings

Compile errors stop compilation. Warnings do not, unless `--deny-warnings` is passed, which is intended for CI (D-080). With it, each warning is rendered as an error with its own code, as in `error[W0002]: unused binding …`, and the first one has the note "warnings are denied by `--deny-warnings`". The command then fails with exit status 1, and `cheby run` and `cheby test` run nothing (D-549). An error found while reading the manifest, discovering modules, lexing, parsing or checking syntax stops the later checks, such as name resolution and type checking, for what it reaches, so their diagnostics never come from a broken file (D-452). An error in the manifest, in the discovery of modules or in a dependency reaches the whole package. An error in a module of the package reaches that module and every module that imports it, directly or through others: for the later checks the module counts as empty, so an importer's diagnostics would come from what is missing, and they are not reported. Every other module of the package is checked in full, without the warning for an unused package-visible item, which needs every module. After the diagnostics, the command names the modules that were not checked in a line `note: 2 modules were not checked, because they import a module with syntax errors: app, app::server`, with at most six names (D-1951). The command fails as for any error. If these later checks end in an internal compiler error, the diagnostics found before them are still printed, and the internal error's line follows them (D-464, D-1951). A denied warning of those phases, such as one about the manifest, is rendered as an error but does not stop the later checks, because a warning never comes from a broken file. The command still fails with status 1 after them, `cheby check` evaluates no constants, and `cheby run` and `cheby test` compile and run nothing (D-621).

_Note:_ in the language server, the rule that diagnostics never come from a broken file holds through a file's last good text. While a file has such an error, the other files are checked against that text, so their diagnostics do not come from a broken file either ([§13.11](#1311-language-server)) (D-1347).

The following are warnings (D-080 and the cited decisions):

| Warning                                                                                                | Decision             |
| ------------------------------------------------------------------------------------------------------ | -------------------- |
| unused local binding, parameter or import                                                              | D-080, D-515         |
| unused `priv` item                                                                                     | D-080, D-152, D-516  |
| unused package-visible item, when nothing in the package uses it                                       | D-080, D-152, D-516  |
| discarding a `Result` in statement position (silenced with `let _ = …`)                                | D-153                |
| a local declaration or import that hides a prelude name                                                | D-146, D-487         |
| `let assert` or `let guard` with an irrefutable pattern                                                | D-159, D-509, D-1341 |
| `todo` in compiled code                                                                                | D-068                |
| unreachable `case` arm                                                                                 | D-022                |
| `==` on a type statically known to contain a function or handle type                                   | D-070, D-233, D-518  |
| use of a `@deprecated` item                                                                            | D-200, D-517         |
| a written tuple type with a tuple element or with four or more elements                                | D-243, D-440         |
| a negative integer literal passed as a standard-library count argument                                 | D-298, D-303, D-518  |
| imports out of the order of [§13.7](#137-formatter)                                                    | D-1953               |
| function calls nested more than three deep                                                             | D-1954               |
| a declared capability that the package never uses ([§7.8](07-modules-and-packages.md#78-capabilities)) | D-2512, D-2688       |
| a grant wider than its package's capabilities, or for a package that is not in the build               | D-2512, D-2739       |

Function calls may nest three deep, as in `f(g(h(x)))`. The depth of a function call is one more than the depth of the deepest function call in its arguments. A constructor call adds no level, though the calls in its arguments count. A block, a closure, a local function and a `case` expression start the count again, and the stages of a pipeline are not nested in each other. A call of the fourth level is a warning, one for each outermost call, with no sure fix: moving a call out of an argument can change the order in which calls run (D-1954).

Unused `pub` items are never reported (D-152). What counts as a use is fixed as follows (D-515, D-516):

- An import is used only through names written in the module ([§7.5](07-modules-and-packages.md#75-imports)) (D-515), except that in a standard-library module an import of a built-in type's home module is also used when satisfaction takes a function from it (D-762).
- A type is used when its name or any of its constructors is used, in an expression or a pattern, and an interface when its name or any of its functions is used. A call `I::f` uses `I` also when `f` comes from an interface that `I` embeds, and a use of an interface's dictionary for a type also uses the type's satisfying functions for every interface it embeds, transitively, so with `interface Labeled: Show`, a call `Labeled::label(b)` uses the `show` of `b`'s type (D-1552). Constructors and interface functions are never reported on their own. A standard-library type uses the functions that its `@std_hooks` names ([§4.8](04-declarations.md#48-attributes)).
- An item's uses of itself, as in recursion or a recursive type, and a local function's calls in its own body, do not make it used. An item that only another unused item uses is not reported, because there is no transitive dead-code analysis.
- Bindings whose names start with `_` are not reported as unused ([§2.3](02-lexical-structure.md#23-identifiers)). The exemption covers bindings only, so an unused item named `_helper` is reported.
- The parameters of a function, a local function or a closure whose body is one `todo` expression, with or without `as`, are not reported as unused. The body is not written yet, so nothing can use them, and the `todo` has its own warning (D-2190).
- Unused items and imports are reported only when every body of the module type-checked, or of the package for package-visible items, since the uses inside a body with an error are not known. Unused bindings need only name resolution.

Warnings that need the whole package, such as unused package-visible items, are computed in a separate pass (D-266). It runs once per `cheby check`, after every module of the package is checked, and never in `cheby run` (D-516).

The compiler should report errors with the source span, a short explanation, and a suggested fix where one exists, for example a new name for a shadowing binding (D-062) or `{x:?}` for a type without `Show` (D-086).

Every diagnostic has a code: `E` and four digits for an error, `W` and four digits for a warning. Codes are assigned in order and never reused, and a code whose check is removed stays reserved (D-419). `cheby explain <code>` prints a code's long explanation (D-420). The first codes, `E0001` to `E0037` and `W0001`, cover the lexer, the parser, the syntax checks and the reading of the manifest and module files. A rule with its own decision gets its own code, and other syntax errors share `E0013` (D-442). The codes `E0038` to `E0055` cover imports and names, attributes, types, `main` and native symbols (D-466), and `E0056` whitespace or a comment between the `-` and the digits of a negative literal (D-470). The codes `E0057` to `E0074` and `W0002` to `W0013` cover type checking, patterns, interfaces, targets and constants, and the warnings of this section (D-486). The codes `E0075` to `E0078` cover the evaluation of constants (D-533), `E0079` an external type below the top level of a native foreign result type (D-948, D-1270), and `E0080` and `E0081` context keys: a mention of `context::key` or `context::key_without_default` that is not a constant's whole initializer, and a key whose default value holds a function or a handle (D-1589). Naming and reserved-word errors (`E0006`, `E0007`) are reported once, where a name is bound or declared (D-469).

While the toolchain is being built, `E0038` reports a valid construct that it cannot check or run yet (D-451). From the end of M1, the front end supports every construct, and reports `E0038` only for an import of a standard-library module that is specified or planned but not shipped, such as `std::http` before M3. Paths through such an import report nothing more (D-480). M2 ships the modules of tier 2 and the collections of tier 1 that M1 left out ([§3.8](03-types.md#38-list-map-and-set)), so only the modules of tier 3 are left (D-645, D-664). M3 ships tier 3, and tier 4's `std::context` and `std::log` ship on native before M4's JS runtime, so for a time no module was planned and no toolchain emitted the code. The rule stayed for the modules that later tiers plan. D-1846 planned `std::gen` and `std::property`, and the first wave of property testing ships both, so again no module is planned (D-989, D-1049, D-1563, D-1614, D-1633, D-1846, D-1847, D-1988). The back end reports `E0038` for each construct it cannot compile yet. It compiles only what the `main` being run reaches, so code that `main` never reaches reports nothing, and it reports all its `E0038`s before compiling anything, after the front end's diagnostics (D-510). From the end of M1, the back end reports no `E0038`, and a construct it cannot compile is an internal compiler error (D-554). Until constants are evaluated at compile time, `cheby check` checks a constant's type, its restrictions and cycles of direct references between constants, but not its value, and `cheby run` reports `E0038` at each constant that `main` reaches (D-478). The code is retired when the toolchain ships every planned module and compiles every construct, and its explanation then says it is no longer emitted (D-480).

Errors that are not about the program, such as an unreadable file, a missing `cheby.toml`, a misused command line or an unknown code given to `cheby explain`, have no code. They are printed as a plain `error: …` line (D-442). A broken invariant of the compiler itself is such an error too, printed as `error: internal compiler error: …` with exit status 1 (D-464).

A diagnostic is rendered as plain text: a header with its kind, code and message, a location, a snippet of the source lines it is about, with `^` under the primary span and `-` under secondary spans, and then `note` and `help` lines. A suggested fix is a `help` line (D-418).

Diagnostics and other errors written to a terminal are colored, unless the user turns color off. Color never changes the text: removing the escape sequences gives the plain rendering exactly, and that plain form is what tests compare. Control characters quoted from the source, in messages as in snippets, are shown as their Unicode control pictures, so a diagnostic never writes a terminal escape of its own. Panic reports ([§11.6](11-errors-and-panics.md#116-panic-and-todo)) and program output are never colored (D-467). _Note:_ the reference implementation colors when standard error is a terminal. It follows the `NO_COLOR`, `CLICOLOR_FORCE`, `CLICOLOR=0` and `TERM=dumb` conventions, in that order of precedence, and the global `--color` flag overrides them.

A location is `path:line:column`. Lines and columns are counted from 1, and columns count Unicode code points. A byte-order mark is not counted. The path of a file in the package is relative to the package root and uses `/` on every platform (D-421, D-443). A file of the standard library is shown as `std/` followed by its module path, such as `std/io.cheby` (D-450). A file of a dependency is shown as its package's URL in the canonical form of [§13.4](#134-dependencies-and-lockfile), then `@` and the package's version, then the file's path relative to that package's root, such as `github.com/example/cheby-json@1.2.0/src/decode.cheby:4:7`. The version is the `version` in the dependency's own `cheby.toml` (D-468). For a path dependency, its package name stands in place of the URL, as in `geometry@0.1.0/src/shape.cheby:4:7` (D-1858).

A type in a diagnostic is written as users write it at that place: prelude types and the current module's own types by their bare names, such as `Option<Int>`, other types qualified with the last segment of their module path, such as `map::Map<String, Int>`, and type parameters by their names (D-463). In the REPL, a stale type is followed by ` (stale)` ([§13.5.5](#1355-prompt-output-and-standard-streams)) (D-626).

The layout follows rustc in its details (D-443):

- Line numbers are left-aligned in the gutter.
- Several labels on one line share one row of markers. The label that ends last is written inline, and the others hang below it.
- A span over several lines is drawn with a rail to the left of the text, from `_…^` on its first line to `|_…^` on its last.
- A gap of one line between shown lines is printed, and a longer gap becomes `...`.
- A tab shows as four spaces, other control characters as their Unicode control pictures, and markers follow the display width of the text.
- Labels in another file get their own `::: path:line:col` section.
- Notes come before helps.
- An empty span at the end of a file that ends with a newline points at the empty last line.

Diagnostics are separated by an empty line, and no summary line, such as a count of errors, follows them (D-443).

_Example:_

```
error[E0029]: comparison operators cannot be chained
 --> src/main.cheby:7:16
  |
7 |   assert 1 < x < 3
  |            -   ^
  |            |
  |            first comparison here
  |
  = help: combine the comparisons with `&&`, such as `a < b && b < c`
```

Codes are listed with their explanations in [`docs/diagnostics/`](../diagnostics/README.md).

### 13.8.1 JSON output

With the global flag `--format json` ([§13.1](#131-the-cheby-command)), a command writes its diagnostics to standard error as JSON, one object per line, in place of the text form (D-1944). A diagnostic is an object with these keys, in this order:

| Key                                                                | Value                                                                                             |
| ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------- |
| `type`                                                             | `"diagnostic"`                                                                                    |
| `severity`                                                         | `"error"` or `"warning"`; a warning that `--deny-warnings` denies is an `"error"` with its code   |
| `code`                                                             | the code, such as `"E0042"`                                                                       |
| `message`                                                          | the message of the header                                                                         |
| `file`, `line`, `column`, `end_line`, `end_column`, `start`, `end` | the place of the first primary label; left out when the diagnostic has none                       |
| `labels`                                                           | an array with each label: the keys of a place, `message`, which may be empty, and `primary`       |
| `notes`                                                            | an array with the text of each note                                                               |
| `helps`                                                            | an array with each help: `message`, `fix` and `edits`                                             |

A place gives a span. `file`, `line` and `column` are the location of its start as the text form writes it, and `end_line` and `end_column` are that of its end. `start` and `end` are the byte offsets of both in the file's text. `primary` is `true` for a label that the text form marks with `^`. A help's `edits` are the replacements that apply it, each with the keys of a place and `replacement`, the text that replaces the span, and the array is empty for a help that is words only. `fix` says whether the help is a sure fix ([§13.8.2](#1382-sure-fixes-and-cheby-check---fix)).

An error that has no code is `{"type":"error","message":…}`. A `help:` line that follows such an error is the same object with the type `"help"`, and a note of the toolchain with the type `"note"`. Later versions may add keys and values of `type`, so a consumer skips what it does not know. The lines are never colored, and a string holds its text in UTF-8 with control characters escaped.

The flag changes only what the toolchain itself reports. A program's own output, a panic report ([§11.6](11-errors-and-panics.md#116-panic-and-todo)) and the lines of `--reuse-report` are written as without it, and so is an error in the command line, which is found before the flag is read. `cheby repl` and `cheby lsp` ignore the flag. `cheby test` also writes its results as JSON ([§13.6](#136-tests)).

_Example:_ one line, broken here to fit the page.

```
{"type":"diagnostic","severity":"error","code":"E0003","message":"unexpected character `;`",
 "file":"src/main.cheby","line":6,"column":8,"end_line":6,"end_column":9,"start":62,"end":63,
 "labels":[{"file":"src/main.cheby","line":6,"column":8,"end_line":6,"end_column":9,
            "start":62,"end":63,"message":"","primary":true}],
 "notes":[],
 "helps":[{"message":"statements are separated by line breaks, not `;`","fix":true,
           "edits":[{"file":"src/main.cheby","line":6,"column":8,"end_line":6,"end_column":9,
                     "start":62,"end":63,"replacement":""}]}]}
```

### 13.8.2 Sure fixes and `cheby check --fix`

A help may carry edits, which an editor offers as a quick fix ([§13.11](#1311-language-server)). Some helps are also marked as sure fixes: the edits do the one thing the message names, no other reading fits the code as written, and they are whole on their own. Removing a `;` after a statement and writing `True` for `true` are sure fixes. A guess among similar names, a help that names one of two possible fixes, the rename of a declaration without its uses, and a help that only silences a warning are not (D-1945).

`cheby check --fix` applies the sure fixes to the source files of the package itself and checks the package again. Of a diagnostic's helps it applies the first sure fix, when each of its edits lies in such a file and none overlaps an edit that it has applied in this round. A file that changed after the check read it is left alone. The second check can report diagnostics of a later phase, which the errors of the first one held back, so the command applies their sure fixes too, and so on, for at most four rounds of fixes. It never writes to the standard library or to a dependency, and it does not ask whether the files are under version control (D-1945).

For each fix it applies, the command writes a line `fixed: path:line:column: message` to standard error, with the location of the fix's first edit and the help's message. With `--format json` the line is `{"type":"fix","code":…,"message":…,"file":…,"line":…,"column":…}`. The diagnostics of the last check follow, and the exit status is the one they give (D-1945).

## 13.9 Compile-time evaluation

Constant initializers ([§4.5](04-declarations.md#45-constants)) are run by the compiler with the JIT (D-090). Because the language server evaluates constants without being asked, evaluation must be bounded (ADR-0027):

- Each constant's evaluation is limited to 10 seconds and 1 GiB by default. The limits can be adjusted for a package in `cheby.toml` ([§13.3](#133-manifest)), and a dependency's constants are evaluated under its own limits (D-1869). Exceeding a limit is a compile error on that constant (D-195).
- The time limit is wall-clock time for one evaluation of a constant at the top level, including the constants it forces. It stops a loop at its next function entry or tail call, so a single long call into a standard-library kernel cannot be interrupted. The memory limit is the peak number of heap bytes that the evaluation keeps live at once, including the constants it forces and what kernels allocate, so a constant that builds and drops large temporaries can finish (D-536). Every command evaluates constants with the same code, which infers no borrowing ([§9.2](09-memory-model.md#92-reference-counting)), so the peak, and with it the verdict, is the same under `cheby check`, `cheby run`, `cheby test` and `cheby build` (D-978). Constants evaluated earlier and REPL session values do not count, so a constant's verdict never depends on what was evaluated before it. Every allocation is checked against the limit before memory is requested, so a single request over the limit exceeds it too (D-617), and so does a request whose size overflows. A standard-library list update that takes its arguments over checks the limit first against an upper bound of what it allocates, so the limit may stop it up to that bound before the peak would reach the limit (D-738). A request under the limit that the system refuses is not over the limit: it panics with `out of memory`, which is E0075 ([§11.8.2](11-errors-and-panics.md#1182-out-of-memory), D-642).
- An exceeded limit is reported at the constant whose evaluation started at the top level, also when the limit ran out in a constant that it forced, which a note then names. The message names the limit and its value as `[const-eval]` spells it (D-618).
- Evaluation is deterministic: it must not depend on the time, the environment, the file system or randomness, and any attempt to use them is an error (D-090).
- The hash seed used during evaluation is not random. It is derived from the constant's identity (package, module path and name) and the content hash of what it depends on, so a constant that depends on `Map` or `Set` iteration order gets the same value on every build of the same inputs, but may get a different one when the code it depends on changes (D-269, [§13.12.6](#13126-deterministic-builds)).
- Results are cached, so a constant is re-evaluated only when something it depends on changes. Each constant's result is a cache entry of its own, keyed by the toolchain, the settings of its evaluation, the package's `[const-eval]` limits and checked targets (D-1260), and the inputs of its hash seed below. A failure is cached with its diagnostics, except one that ran out of time, which depends on the machine (D-964, D-977). In debug builds, code reads a constant's value at run time, never as a value folded into the code, so a changed value recompiles no other module ([§13.12.3](#13123-interface-artifacts-and-recompilation)) (D-257, D-977). The one exception changes no interface: a constant whose initializer is an integer or float literal, or one of the builtin `Nil`, `True`, `False`, `None`, `Less`, `Equal` and `Greater`, is read as that literal by the code of its own module, and its result is stored without an evaluation unless an evaluated constant reads it (D-1764).

Each command evaluates the constants it needs: `cheby run` those that `main` reaches, `cheby test` those that the selected tests reach, and `cheby check` every constant of the local package. Constants of the standard library are evaluated when they are reached (D-534).

Constants are evaluated in the dependency order of their initializers, with ties broken by module order and then by name. The module order is the build order of modules, dependencies first. When only constants in cycles remain, the smallest by the same key is evaluated next, and its evaluation reports the cycle (D-594). An initializer that reads a constant not yet evaluated evaluates that constant first, under that constant's own hash seed, and then goes on under its own seed. A constant that needs its own value while it is computed is a cycle ([§4.5](04-declarations.md#45-constants)). Each constant is therefore evaluated exactly once, and its value never depends on which constant reached it first (D-535). In a REPL entry that redefines a function with the same signature, the entry's constants are instead evaluated in rounds, so constants that do not depend on each other may come in another order, and the first round whose constants fail ends the entry ([§13.5.2](#1352-redefinition)) (D-832).

The seed of a constant is SipHash-1-3 with a zero key over the package name, the module path and the constant's name, followed by, for each module that the initializer reaches, sorted by module path and including standard-library modules, the module path and a hash of its source files. The package name is the first segment of the constant's module path, `std` for a constant of the standard library. The modules that the initializer reaches are the constant's own module and the modules of every function and constant that it reaches, transitively and through the initializers of the constants it reads, dictionary functions included, together with the modules of every constructor that any of them mentions. The builtin module of the prelude types is left out, and a module without a source file hashes as 0 (D-593). A map or set keeps the seed it was built with, so a constant may read and extend another constant's map. A constructor value hashes its type key and its tag, never a number internal to the compiler. The type key is SipHash-1-3 with a zero key over the type's module path written with `::`, empty for builtin types, then one `0xff` byte, then the type's name without type arguments (D-538, D-559). A constant therefore gets the same value under `cheby check`, `cheby run`, `cheby test`, the REPL and any number of threads (D-538). The build cache keeps the hash of the source files in the seed (D-977).

A constant that fails to evaluate is a compile error at the constant's name. When an initializer panics, the error shows the panic's message and location in a note, and evaluation never prints a panic report of its own (D-533). The error goes to the innermost constant in progress, whose own initializer panicked, which may be a constant that the top-level one forced. A cycle is reported at the constant that a read found in progress. Every constant then in progress fails with it, and an initializer that later reads a failed constant stops without an error of its own, so each failure is reported once (D-592).

Hash-based collections (`Map`, `Set`) may appear in constants, even though the hash seed is random per process (D-093) and the constant is built with its own seed. Before a program, a test or a REPL entry runs, every `Map` and `Set` in the values of the constants is rebuilt with the per-process seed, so their iteration order is still randomized per run (D-196). The rebuild is one pass over all constants together, so a collection that two constants share stays one collection. `cheby check` runs no program, so it skips the rebuild (D-539). _Note:_ the reference implementation stores each result as an image that describes values, and builds every constant from its image before the program starts, fresh results included. That step builds maps and sets with the per-process seed, so it is the rebuild. Executables run the same step (D-979).

## 13.10 Documentation

`cheby doc`, without an argument, generates HTML documentation for a package from its `pub` items and their `///` and `//!` doc comments (D-078):

- Doc comments are Markdown. HTML in them is shown as text (D-2442).
- The pages show each item's signature with its contract ([§13.10.2](#13102-looking-an-api-up)), the variants and fields of `exposed` types, and the interfaces each type satisfies structurally ([chapter 8](08-interfaces.md)).
- Code blocks in doc comments are highlighted as Cheby, unless their tag names another language.
- Code examples in doc comments are compiled and run as tests by `cheby test`, so they cannot go stale ([§13.10.1](#13101-examples-in-doc-comments)) (D-197).
- Only `pub` items are shown, for a program as for a library, and only those of the package itself. The root module has a page, and so has each other module with a `pub` item (D-2440).
- The pages are written to the directory that `-o DIR` names, else to `output` in the manifest's `[doc]` table ([§13.3](#133-manifest)), else to `build/doc`. The command prints the path of the first page, `index.html`, and `--open` also opens it in the browser (D-2441).
- A later run replaces the files that `cheby doc` wrote and removes the pages of modules that are gone. A file that it did not write is never changed, and one that is in the way is a tool error (D-2441).
- The same package gives the same files. They need no network and no server (D-2442).
- A package with a compile error gets its diagnostics and status 1, and no page is written (D-2440).

### 13.10.1 Examples in doc comments

A fenced code block in a doc comment is an example when it has no tag, or when its tag starts with `cheby` or with one of the first four words below. `cheby test` compiles and runs it (D-197, D-2438). These words may follow `cheby`, with spaces or commas between them:

| Word           | Meaning                                          |
| -------------- | ------------------------------------------------ |
| `no_run`       | check the example, and do not run it             |
| `should_panic` | the example passes when it panics                |
| `compile_fail` | the example passes when it has a compile error   |
| `ignore`       | do nothing with the example                      |
| `native`, `js` | the example exists only on the targets it names |

Another word after `cheby` is a compile error, and so are two of the first four words together. A block with any other tag, such as `text` or `json`, is no example.

Each example is compiled as a module of its own (D-2437):

- It starts with an import of the documented module, unless it has one itself or imports another module under the same name.
- Its imports and items come first. The rest is the body of a test ([§4.7](04-declarations.md#47-tests)), so its last expression has type `Nil` or `Result<Nil, E>`. The rest starts at the first line that is no import and no item, or at the first function that leaves out its result's type or a parameter's, which makes it a local function ([§5.8](05-expressions.md#58-local-named-functions)).
- It sees what another module of the package sees, so a `priv` item is out of its reach.
- It exists on the targets that its tag, the documented item and the module have in common.

_Example:_

```cheby
/// The sum of `prices`.
///
/// ```
/// assert prices::total([1, 2]) == 3
/// ```
///
/// ```cheby should_panic
/// import std::int
///
/// let _ = prices::total([int::max_value, 1])
/// ```
pub fn total(prices: List<Int>) -> Int {
  list::fold(prices, 0, fn(sum, price) { sum + price })
}
```

An example is a test of the documented module. Its name is `doc` and the documented item, such as `doc total`, `doc Shape::Circle` for a variant and `doc` for the module's own comment. Further examples of the same item are `doc total 2`, `doc total 3` and so on, counted with those that do not run. A `test` block inside an example is named after it, as `doc total: rounds down`. Filters, the report and `--format json` treat an example as any test ([§13.6](#136-tests)), and a diagnostic or panic names its line in the doc comment. Warnings in examples are not reported. Only `cheby test` reads examples: `cheby check`, `cheby build` and `cheby run` do not report what is wrong in one (D-2438).

### 13.10.2 Looking an API up

`cheby doc <path>` looks an API up and writes it to standard output as text (D-1947). It looks in the standard library and, inside a package, in the modules of the package and of the dependencies that its manifest names, each under the path that an import in the package writes for it. A module of the package shows every item. A module of the standard library or of a dependency shows the items that the package may name, and the constructors and fields of a type only when the package may see them ([§4.3](04-declarations.md#43-type-declarations)).

The path is read by the first of these rules that finds something:

1. A module, such as `std::list`. A standard-library module may be written without `std::`, as `list`. The output is the module's doc comment, then each function, type, alias, constant and interface of the module, with its declaration without a body and the first sentence of its doc comment.
2. An item, such as `list::map` or `std::option::Some`. The output is its declaration without a body and its whole doc comment, then the message of its `@deprecated`, its targets when it does not exist on every target, and the capability it needs when it is gated. A name that another language uses for a standard-library function, such as `list::reduce`, gives the function it means, after a line that says so.
3. A path with modules below it, such as `std`: those modules, each with the first sentence of its doc comment.
4. A name that items of any module have, such as `parse` or `Option`: one item is written as in rule 2, and several as in rule 1, each under its path.
5. A text that item names contain, ignoring case: those items, as in rule 4.

A declaration ends with the item's contract, as the interface holds it ([§13.12.3](#13123-interface-artifacts-and-recompilation)): a function's `requires` clauses, then its `ensures` clauses, each kind in written order, then its `decreases` clause, each on a line of its own two spaces in; a type's invariant after its body, when the body is shown; and a refined alias's condition after its definition (D-2789).

A path that names nothing is an error without a code ([§13.8](#138-diagnostics-and-warnings)). When the package cannot be read, the command says so in a note on standard error and looks in the standard library alone. Outside a package it looks there too. With `--format json` ([§13.8.1](#1381-json-output)) the output is JSON, one object per line: a module is `{"type":"module","path":…,"origin":…,"doc":…}`, with the origin `"package"`, `"dependency"` or `"std"`, and an item is `{"type":"item","module":…,"name":…,"kind":…,"signature":…,"doc":…,"deprecated":…,"targets":[…],"capability":…}`, with its whole doc comment, and with `doc`, `deprecated` and `capability` left out when it has none. The kind is `"fn"`, `"type"`, `"alias"`, `"const"`, `"interface"`, `"interface_fn"` or `"constructor"`.

_Example:_

```
$ cheby doc list::map
std::list::map

pub fn map<T, U>(xs: List<T>, f: fn(T) -> U) -> List<U>

  Returns the results of calling `f` on each element, in order.

  ```cheby
  import std::string

  assert list::map([1, 2, 3], fn(n) { n * 10 }) == [10, 20, 30]
  assert list::map(["a", "bc"], string::length) == [1, 2]
  ```
```

The entry of a gated function of the standard library names the capability that it needs ([§7.8](07-modules-and-packages.md#78-capabilities)), in a line `capability: file-read` in the text and as `"capability"` in JSON (D-2503, D-2635).

## 13.11 Language server

`cheby lsp` implements the Language Server Protocol over standard input and output (D-031). It provides at least diagnostics, hover with types, go to definition, find references, rename, completion and formatting through `cheby fmt`. A hover on an item shows its declaration as `cheby doc <path>` does, with its contract ([§13.10.2](#13102-looking-an-api-up)) (D-2789).

The server's diagnostics follow `cheby check`, not `cheby build` ([§13.1](#131-the-cheby-command)). When no module file of a package has an error found while lexing, parsing or checking syntax, the server must publish the diagnostics that `cheby check` reports for the text the editor holds, and those of evaluating constants once they arrive (D-1348).

A module file with such an error must show only what those phases report. The server checks the other files against that file's last good text, so their diagnostics stay real and none comes from a broken file. The last good text is the newest text of the file seen in the session without such an error, or else its text on disk if that has none (D-1347, D-1355, D-1356). A file with no last good text counts as empty, and the files that import it, directly or not, keep the diagnostics they last showed, and warnings about unused package-visible items are held back for that run (D-1357). The server still answers requests such as hover from the text the editor holds, and must not publish what the later phases of that analysis report (D-1347). This binds the server only: `cheby check` stops as [§13.8](#138-diagnostics-and-warnings) says (D-452).

The language server evaluates constants under the limits of [§13.9](#139-compile-time-evaluation), and never runs `main` or tests on its own. The server process itself must not run generated code, so a separate process evaluates the constants, away from the requests (D-1349). That process runs at the first report of a session in which no file has an error, and then at each save whose report has none (D-1411). The diagnostics of evaluating constants join the published ones when it finishes, and show only while a file's text is the text it read (D-1348, D-1412). A run that a new save or one of the server's own limits cuts short reports nothing, so these diagnostics may be missing until the next run ends (D-1348, D-1411).

The server reports the root manifest's grant errors and warnings of [§13.4](#134-dependencies-and-lockfile) at `cheby.toml`, as `cheby check` does (D-2806). It offers the help of a missing capability as a code action that writes the line of `capabilities` into `cheby.toml`, and in the root manifest the help of a missing grant as one that writes the line of the grant. Neither is a sure fix, so neither is preferred (D-2514, D-2805, D-2807).

### 13.11.1 Generating JSON code

Cheby has no derive (D-057, ADR-0022). Instead, the language server offers a code action on a type declaration that writes a `to_json` function and a decoder for the type against `std::json` (D-210, D-215). The generated functions are ordinary source code in the type's module. They are meant to be read and edited by hand, and nothing regenerates or checks them afterwards: there is no CLI generator and no staleness check (D-215). The action is offered for a type only while neither of its functions exists, so to generate them again a user deletes them first (D-1402).

The generated code follows these conventions:

- Each field becomes a JSON key with the field's name unchanged, such as `first_name` (D-225). Renaming a key is a hand edit.
- A variant without fields is encoded as a JSON string of its name in snake_case, such as `"paperback"`.
- A variant with named fields is encoded as an internally tagged object: a `"type"` key with the variant's name in snake_case, followed by its fields, such as `{"type":"circle","radius":1.0}` (D-224).
- A variant with positional fields is encoded the same way, with each field's position as its key, such as `{"type":"pair","0":1,"1":"x"}` (D-1403).
- A field whose type is declared in another module is encoded and decoded through that module's own `to_json` and decoder.
- The decoder of a type or a variant with fields is an object decoder that lists them in order, `decode::object1` to `decode::object8`. More than eight fields are split into groups of eight, joined with `decode::map2` (D-2878).
- A field of type `json::Value` is written with `json::from_value`, and read as it is with `json::value`. A field whose type has no JSON form becomes `todo` with a comment, so the rest of the code stays useful and the warning for `todo` keeps the gap visible ([§13.8](#138-diagnostics-and-warnings)). Sized integers, `Map`, `Set`, tuples, functions, `dyn` types, `Bytes` and `Nil` have no JSON form here (D-1407). Neither does an `Option` of an `Option` or of a `json::Value`, since `null` cannot tell `None` from `Some(None)` or `Some(json::Null)` (D-2395).
- The encoding function has the signature that `std::json`'s encoding interface requires, and the visibility of the type, so that the type satisfies the interface ([§8.2](08-interfaces.md#82-satisfaction)). The note below gives the one exception.
- For a generic type, the encoding function has a bound `T: json::ToJson` on each type parameter, so the type satisfies the interface for the type arguments that do ([§8.2.2](08-interfaces.md#822-conditional-conformance), D-064). The decoder takes one decoder parameter per type parameter. `Box<Int>` does not satisfy the interface, since `Int` has no `to_json`, so a field of that type becomes `todo` (D-1406).

_Note:_ a module can satisfy an interface for only one type ([§8.2.1](08-interfaces.md#821-one-type-per-interface-per-module), D-045). So a second type in a module, one whose module already has these functions for another type, gets functions named `<type>_to_json` and `<type>_decoder`, with `<type>` in snake_case (`Odd` gives `odd_to_json`), and a comment that says they do not satisfy `json::ToJson`. A field whose type is declared in the same module and has no functions yet gets them in the same edit (D-1404, D-1429).

The code action is part of the language server, not of the language. Its exact output is informative, and it may improve between toolchain versions without affecting existing code.

## 13.12 Build model

This section describes how the toolchain compiles packages. [§13.12.1](#13121-the-locality-rule) and [§13.12.6](#13126-deterministic-builds) are normative. The rest is informative and describes the reference implementation.

### 13.12.1 The locality rule

Type-checking a module needs only the interfaces of the modules it depends on, never their function bodies (D-246, ADR-0043). An interface consists of the module's items as seen from outside: function signatures, types, interfaces, aliases and the declared types of constants. Every language feature must keep this rule. The current language meets it because top-level signatures are required (D-011), inference is local to one top-level body (D-234), there is no metaprogramming (D-057) and imports are acyclic (D-145).

### 13.12.2 Units of compilation

The module, one source file, is the unit of compilation, caching and parallelism (D-248). Modules are compiled in the order of the import graph, and independent modules in parallel. Within a module, type-checking and code generation run per function, in parallel, apart from a few per-module steps such as per-type layout tables (D-263). Borrowing inference is not one of them: it runs once over the units of a build, after they are lowered and before references are counted (D-779, D-812). For the local package and its dependencies, these are the modules that the program loads and, in a test build, the tests of the local modules that have a selected test (D-1897). The standard library is inferred over all its modules, whatever the program imports, so how its functions borrow never depends on the program (D-968). Results are taken in a fixed order, so diagnostics and generated code are the same for any number of threads (D-264). _Note:_ in M1 the reference implementation lowers each module to MIR in parallel and then compiles the functions of each batch in parallel, taking the results in build order and declaration order. When several fail, it reports the error of the first one in that order (D-632).

### 13.12.3 Interface artifacts and recompilation

Compiling a module produces an **interface artifact** with its signatures, types, interfaces, constant types and, in release builds, small inlinable bodies, together with its compiled code (D-249, ADR-0044). A module is recompiled when its source changes or when the hash of an interface it uses changes. Editing a function body leaves the interface unchanged, so only that module is recompiled, together with the modules of its package that call a package-visible function whose borrow mask the edit changed (D-787, D-812). In release builds, a module is also recompiled when a body that it copied from another module of its package changes, or the value of a constant that it reads as a value (D-2590, D-2591).

Nothing that depends on function bodies is part of an interface in debug builds, apart from the reach of foreign functions described below:

- Borrow masks are not part of an interface. Borrowing is inferred over the units of a build that [§13.12.2](#13122-units-of-compilation) names (D-779, D-968). A `pub` function, and so every call across a package boundary, uses a fixed owned convention (D-250, ADR-0045, D-812). Inside a package, a package-visible function may be borrowed (D-787). The package's modules that call it are compiled against its mask and depend on it, so they are recompiled when a body edit changes it (D-812).
- Constant values are linked in as data. Only their declared types are in the interface. Release builds may also export the values of small scalar constants (D-257).
- Whether a function suspends on JS, which of its two variants a call takes and whether a call goes through a trampoline is computed at link time from small per-module summaries, not stored in interfaces. A module's compiled JS leaves those places open, so it does not depend on them ([§12.3.1](12-targets-and-ffi.md#1231-fibers-on-js)) (D-258, D-2281, D-2288, ADR-0048, ADR-0096).

A function's contract, a type's invariant and the condition of a refined alias are part of the interface, since they are written outside the body. Changing one recompiles the modules that use the item (D-2340, D-2528). The interface holds each clause as its source text from its keyword, with each line trimmed and the lines joined by one space, so re-indenting a clause changes no interface (D-2630). The interface also records, for each function, whether it can reach a foreign function other than those a constant may use, directly or through the functions it calls, and which of the bounds and the function values it is given it calls. The check that a contract reaches none reads this fact, so it needs only interfaces ([§11.9](11-errors-and-panics.md#119-contracts)) (D-246, D-2534, D-2780). The fact comes from the module's bodies, so a module's interface is complete once its bodies are checked. A body edit that changes the fact changes the interface, and a body with an error records no fact (D-2784).

When a module needs a fact about a type from a module it does not import, for example whether a `geometry::Point` received through another module's signature satisfies `Show`, it reads that module's interface directly, and the dependency is recorded for recompilation (D-260). Such reads are recorded in every per-module phase that makes them, checking, code generation and borrowing inference alike, and a cached result is used only while every interface it read is unchanged (D-955). The passes over a whole build that read interfaces, such as the package-wide warnings, record nothing, because each is replayed from or keyed by cache entries of its own (D-1123). Interface artifacts do not copy facts about other modules' types.

Test blocks and doc examples are compiled as separate units, outside interface artifacts and normal cached code (D-265).

An interface's hash covers only what other modules can see: the items that are not `priv` and not tests. It refers to other definitions by module path and name, never by numbering internal to the compiler, so adding a private helper or a test changes no dependent's input (D-460). The interface artifact holds exactly the bytes that the hash covers, which dependents are checked against, and keeps the source positions of its items apart from them, so moving an item changes no hash (D-953, D-954).

### 13.12.4 Build cache and standard library

Compiled artifacts are stored in one cache per machine, shared by all projects and addressed by the content hash of their inputs, the compiler version and the build flags (D-255). The toolchain carries the sources of `std` and ships no compiled code of it: the first build that needs `std` compiles it into the cache, through the same path as any package, for the platform that `cheby` runs on and for a build for another platform alike (D-980, D-2478). Later builds read `std`'s artifacts from the cache instead of checking it. The first build that misses them, whatever its command, checks and compiles every `std` module and stores them all, so the next `cheby check`, `cheby run`, `cheby test` or `cheby build` under the same settings parses no `std` module (D-980, D-1262, D-1266, D-1267, D-1285). A build that reads no `std` front record, such as one without a cache or the REPL's, checks only the `std` modules its imports reach (D-450).

The cache is the directory that the environment variable `CHEBY_CACHE` names, which must be an absolute path. Without it, the cache is in the operating system's cache directory: `$XDG_CACHE_HOME/cheby`, or `~/.cache/cheby`, on Linux, `~/Library/Caches/cheby` on macOS and `%LocalAppData%\cheby` on Windows. An empty `CHEBY_CACHE`, `XDG_CACHE_HOME`, `HOME` or `LocalAppData` counts as unset, and a relative `XDG_CACHE_HOME` is ignored (D-1117). The toolchain creates it readable only by its owner, and a relative `CHEBY_CACHE`, or a cache directory that other users can write or that another user owns, is a tool error (D-959). On Windows the system and the administrators may write it too, as they may write everything (D-3171). When the cache cannot be created or written, or no `CHEBY_CACHE` is set and the operating system's directory cannot be formed (D-1117), a command uses a temporary cache that it deletes when it ends, and says so in one note on standard error that names `CHEBY_CACHE`, before anything else it prints (D-959, D-1126). A temporary cache that a killed command left behind is deleted by a later command that falls back, once its process is gone (D-1127, D-3172). Entries that no command used for five days are removed from time to time, by commands other than `cheby run` and the REPL (D-961).

What a command prints never depends on the state of the cache. Diagnostics and reuse reports of a module read from the cache are printed as if the module had been compiled again, and `--deny-warnings` and color apply to them the same way (D-268, D-965). A module whose checks report an error caches nothing (D-964).

A module that holds anything the program reaches is compiled whole: every function, constant initializer and layout, so its code does not depend on the program and serves every program that uses it (D-966). So is a module that the program uses only for constructors, and every module that the code of a compiled module mentions, transitively (D-1176, D-1177). The compiled code of a module is a **code record**: its machine code, data and symbolic relocations, which do not depend on the object file format. `cheby run`, `cheby test` and the REPL load records into the JIT. `cheby build` replays each module's record into an object file for each link, adds one object generated for the program, and links them, so an executable runs the same code as `cheby run` (D-914, D-915, ADR-0047, ADR-0064). Calls between Cheby functions go through indirection slots in executables too, as in the JIT (D-916), except a function's tail call of itself, which is a jump inside the function (D-1761). In release code they are direct calls (D-1768). Executables and the object files of a link are not cached (D-915, D-934).

`cheby run` loads cached code for every unchanged module, and compiles each changed module whole, before `main` starts, into a record that it then loads in the same way (D-254, D-923, ADR-0047). A warm `cheby run`, `cheby test` or `cheby build` checks only the modules whose records miss and reads what it needs of the others from the cache, and `cheby build` replays the very records that `cheby run` loads (D-1250, D-1256, D-1285). Compiling each function of a changed module on its first call is a fallback that is built only if the budget of [§13.12.8](#13128-compile-speed-budgets) needs it (D-923, D-974).

### 13.12.5 Build profiles

There are two build profiles (D-251, D-252, D-259, ADR-0046):

| Profile         | Optimization               | Across modules                                   | Equality, hashing, debug printing                    | Debug info                               |
| --------------- | -------------------------- | ------------------------------------------------ | ---------------------------------------------------- | ---------------------------------------- |
| debug (default) | Cranelift optimization off | no specialization, no inlining                   | one runtime routine driven by per-type layout tables | line tables only, full debug info opt-in |
| release         | Cranelift optimization on  | specialization and inlining within a size budget | may be generated per type                            | line tables only, full debug info opt-in |

Both profiles insert and optimize reference counting and unwind cleanup on the mid-level IR, before Cranelift, with cleanup blocks shared between calls (D-262). Whole-program, LTO-style optimization is not used. The flag that selects the release profile is informative.

On the JS target the two profiles differ in the same passes over the mid-level IR, and in their source maps ([§13.1](#131-the-cheby-command)). A program behaves alike in both (D-2259, D-2284).

Full debug info adds to the line tables the inlined calls of a function, in both profiles, and the parameters and local bindings of a function with their types, in debug builds. A debugger finds a binding's value from its `let` to its last use, and a constant's as long as the binding is in scope (D-2646, D-3227). The toolchain ships formatters for lldb, gdb and Visual Studio, which print Cheby values such as lists, strings, records and variants (D-2481). They write a value as debug printing does, but show the fields of a type with a debug text of its own, never the content of a `Secret`, and cut long, deep and large values (D-3218, D-3225). In Windows's debuggers a list, a map, a set, a record or a variant with fields shows its name or size and unfolds to the rest (D-3219), and an integer is in base 10 (D-3262). An executable with full debug info brings them with it, in its own file on Linux, in the `.dSYM` on macOS and in the `.pdb` on Windows (D-3220). The debug info of a macOS executable is in a `.dSYM` directory beside it, and that of a Windows executable in a `.pdb` file beside it ([§12.1](12-targets-and-ffi.md#121-targets)) (D-2480, D-2482).

Every build of an executable for macOS writes its `.dSYM`, in both profiles, with line tables, or with full debug info when the build asks for it (D-2920). Its name is the executable's with `.dSYM` added. It replaces whatever an earlier build left under that name. A build that cannot write it fails and changes neither the executable nor the `.dSYM` that were there, and an executable never stands beside the `.dSYM` of another build (D-2921). It describes the Cheby code of the program that is in the executable, at the executable's addresses. Functions that the linker dropped are not in it, and code of the runtime and of a package's C sources has its names there and no lines (D-2923, D-2924).

Every build of an executable for Windows writes its `.pdb` in the same way (D-3211). Its name is the executable's with `.pdb` in place of `.exe`, or added to a name without `.exe`. It is replaced with the executable, as a `.dSYM` is, and holds as much: the Cheby code's lines, or full debug info when the build asks for it, and the names of the runtime's functions without lines (D-3212, D-3213).

_Note:_ the reference implementation selects the release profile with `--release` on `cheby build`, `cheby run` and `cheby test`. `cheby check`, the REPL and the language server always use the debug profile, and a release build writes to the same output path as a debug build (D-1766). Its release profile is built in parts. So far release code calls Cheby functions directly instead of through their slots, is compiled with Cranelift's optimization on, has the calls of small functions replaced by their bodies, those of the package's other modules and of the standard library included, gets its own copies of generic functions for the dictionaries and callbacks it passes them, and reads constants of scalar types as their values (D-1768, D-1769, D-1770, D-1776, D-1780, D-1782). A yield, a cancellation or a deadline in release code is noticed at the next function entry that is left, while panic messages, their locations, backtraces, deadlock reports, output and exit status are those of the debug profile: a backtrace shows the frame of every inlined call, from the call-site map (D-1771, D-2606). Constants are evaluated on debug code in both profiles, so a constant has the same result in both (D-1767). A release build keeps records of the package's own modules apart from debug's, keyed by the bodies each copied from the package's other modules and the constant values it reads, so after a body edit it checks the package and compiles the edited module and the modules that copied the body (D-2590, D-2591, D-2594). Its line tables are written into the object files of every link from the source positions that each code record keeps. `cheby build --debug-info` writes full debug info in both profiles: the inlined calls as inlined subroutines, and in debug builds the parameters and local bindings with their Cheby types and their locations while they are live (D-2644, D-2646, D-2647). gdb loads the formatters of an executable in a directory that its `auto-load safe-path` has, and lldb those of a `.dSYM` when its setting `target.load-script-from-symbol-file` allows it. Linux executables keep them, and for a macOS executable `cheby` writes them into the `.dSYM` itself, at the addresses that the linker's map file gives ([§12.1](12-targets-and-ffi.md#121-targets)) (D-938, D-2482, D-2922). `cdb` and WinDbg call a breakpoint by line ambiguous when the line has code in several places, as most lines have. After `dx @$debuggerRootNamespace.Debugger.Settings.EngineInitialization.ResolveAmbiguousBreakpoints = true` they set it at the first place in each function (D-3260). In a Linux executable the rows of a function that the linker drops stay in the line tables, at the address the linker gives dropped code, which debuggers skip (D-1289).

### 13.12.6 Deterministic builds

The toolchain must be deterministic: the same inputs, compiler version and flags produce bit-identical artifacts, including interface artifacts, object code and JS output (D-264). Compile-time evaluation of constants uses a hash seed derived from the constant's inputs ([§13.9](#139-compile-time-evaluation)) (D-269). Output must not depend on the order of file-system listings, on absolute paths, on the time or on the number of threads used. An executable of a package without native code is the same bytes whichever platform `cheby` runs on to build it ([§13.1](#131-the-cheby-command)) (D-2491). This holds for a released toolchain, which has its own linker (D-3273).

Executables are artifacts too. For an executable, the C compiler, the linker and the name of the output file are inputs as well, so the same inputs, toolchain, C compiler and linker produce a bit-identical executable (D-934). So are the `.dSYM` of a macOS executable and the `.pdb` of a Windows one, and they hold no path of the machine that built them (D-2482, D-2925, D-3213). An executable for Windows holds the name of its `.pdb`, by which debuggers look for the file, so it differs under another name (D-3255). What the build cache stores, its interface artifacts, compiled code, constant results and compiled C sources, are artifacts as well, so building a package from two different absolute paths into two empty caches stores the same bytes. The cache's indexes, which name paths only to find entries faster, are not artifacts and never reach output (D-962, D-972). A build that reads its artifacts from the cache gives the same exit status, outputs and constant values as one that compiles them (D-268, D-972).

_Note:_ in the reference implementation, `CHEBY_LLD` names another linker, and a `cheby` built from source links with one that it finds on the machine. Such a linker is an input, and its executables may differ from those of a released toolchain and between hosts (D-3273).

_Note:_ until M6, the reference toolchain's executables hold the absolute paths of the Rust toolchain's and the cargo registry's sources, from the runtime's panic locations. Linux executables also hold the runtime's own debug information, with the absolute paths of the directory the toolchain was built in and of the places where Rust, its libraries and the C library were built. These paths are part of the toolchain, an input, and no path of the package, of the build cache or of a temporary directory reaches an executable (D-1162, D-1174). A released toolchain maps them to fixed names, such as `/cheby`, `/cargo` and `/rustc/<hash>`, and strips the runtime's debug information, so its executables hold no path of the machine that built it (D-2118).

### 13.12.7 Process model

Every `cheby` command runs as its own process, and the build cache is the only state shared between commands. The language server keeps its own state in memory. A persistent build server may be added later, but only as an accelerator whose results are bit-identical to those of a fresh process. Correctness never depends on it (D-268, ADR-0049).

### 13.12.8 Compile-speed budgets

The reference compiler tracks these budgets in CI from its first milestone (D-247, D-267):

- On GitHub's `ubuntu-24.04` runner, `cargo xtask bench-compile`'s in-memory path checks and generates code for at least 20,000 lines per second per core, and scales with the number of cores (D-1316).
- After an edit to one function body in a project of one million lines, `cheby run` starts running the program within 0.65 s when `main` reaches about ten modules, and within 6.5 s when it reaches all 4,000, read as D-974 says. It is read on GitHub's `ubuntu-24.04` runner (D-1035), and the number must cover the slowest CPU seen on that label (D-1314, D-1315).
- A clean release build takes at most three times as long as a clean debug build of the same project.

The budgets are estimates and will be revised against measurements.

_Note:_ the throughput budget is a bound on `xtask`'s path, not on `cheby`: that path does not run the allocator `cheby` ships (D-1316). On the slowest CPU seen on the label, the AMD EPYC 7763, M3's exit reads 24,200 to 25,800 lines per second per core on projects of 100,000 lines or more, and the edit reads 0.582 s when `main` reaches about ten modules and 5.691 s when it reaches all 4,000. The budgets are reported, not enforced, until M6 (D-644). From M6 a nightly job reads them as time on the runner, each as the median of five rounds, and fails when one is missed (D-2483).

Unused imports remain warnings ([§13.8](#138-diagnostics-and-warnings)) (D-253), and AOT builds use the system linker, then a bundled lld before 1.0, which is an executable embedded in the `cheby` binary (D-088, D-261, D-2472).

## 13.13 Build order (informative)

All tools ship in v1, but the reference implementation is built in this order (D-099):

1. parser, type checker, IR, JIT and REPL for the single-fiber core,
2. Perceus and the runtime, including the M:N scheduler and channels,
3. AOT object output and linking,
4. the JS backend,
5. formatter, language server, documentation and package manager, grown alongside the others.

## 13.14 Verification

`cheby verify` proves properties of a package's code (D-2344). It is a command of its own: `cheby check`, `cheby build`, `cheby run` and `cheby test` prove nothing and never run the solver. Every build reads the proof file that `cheby verify` writes, and leaves out each check that the file lists as proved, of a contract, a refined alias or a wrapper ([§13.14.7](#13147-the-proof-file)) (D-2536, ADR-0106). A build needs no proof: without one, it makes every check ([§11.9](11-errors-and-panics.md#119-contracts)). `cheby test` and the REPL leave proved checks out too, so a test run checks what the program checks (D-2551).

### 13.14.1 What is proved

For every function of a verified module ([§13.14.2](#13142-verified-modules-and-assumptions)), `cheby verify` proves (D-2345):

- that no panic of [§11.8](11-errors-and-panics.md#118-runtime-panics) that a value causes is reachable, which includes that every `assert` and `let assert` holds and that no `panic` or `todo` is reached,
- that every `requires` clause holds at every call that names a function,
- that every `ensures` clause holds wherever the function returns, also on a return through a tail call that builds do not check ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)) (D-2533),
- that every invariant holds at every construction of a value of its type,
- that every check that a refined alias adds holds, as the clause, invariant, assertion or wrapper it stands for ([§4.4.2](04-declarations.md#442-where-a-refined-alias-is-checked)) (D-2528).

It proves nothing about stack overflow, running out of memory, termination, deadlock or what foreign code does. [`docs/guide/trust.md`](../guide/trust.md) lists what a verified build guarantees and what each proof rests on (D-2673, D-2968).

The panics that a value causes are these (D-2548):

- integer overflow and an `Int` leaving the safe-integer range on JS, at the strict level only ([§13.14.3](#13143-integers)),
- integer division or remainder by zero, and a shift out of range,
- `==` or hashing that reaches a function value or a handle,
- a failed `assert` or `let assert`, and reaching `panic` or `todo`,
- an index out of range,
- a failed contract or refinement check.

The panics about scopes, joined fibers and foreign functions are not among them.

A proof reads a call as an unknown value that meets the callee's `ensures` clauses. Where the callee has no effects and is shown to terminate, the proof reads its body as well, as in a contract ([§13.14.4](#13144-functions-in-contracts)) (D-2845). A call cannot change a value that its caller holds (D-017), so this holds whether or not the callee has effects, and code that reads files or talks to fibers is verified like any other (D-2346).

### 13.14.2 Verified modules and assumptions

The key `modules` of the manifest's table `[verify]` names the modules that must verify ([§13.3](#133-manifest)) (D-2349, D-2541). A function outside them, and every `@external` function, is **assumed** to keep its contract. The report of `cheby verify` lists each assumed contract that a proof used. A verified function whose body an `@external` replaces on one target is proved from its body, and its contract is assumed on that target: the build for it keeps the check of the `ensures` clauses, and the report names the target, as in `app::parse` on js (D-3059).

There is no statement that states a fact without proof. A fact that the prover cannot derive is the contract of a function in a module that is not verified, where the report shows it (D-2353).

In a verified module:

- The body of a closure is proved for every argument of its parameter types, together with what it captured (D-2350). A closure that crosses a written function type with a refined alias among its parameter types is proved for the arguments that meet the alias (D-2546).
- A call through a function value whose written type has a refined alias among its parameter types must prove that its arguments meet the alias. The prover follows a value to the types it was made or written with, through bindings, patterns, fields, `case`, calls and results. A call through a value that it cannot follow is not proved when the value may have refined parameters, and any other call through a function value has nothing to prove (D-2350, D-2546, D-2888). A function value that goes to a place with another function type must accept all that the place may call it with. That holds for each parameter on its own, and for the functions that a parameter's function gets in turn, as in `fn(fn(Natural) -> Int) -> Int` (D-3021, D-3023). A handle, such as a channel, a fiber or a context key, is read by code that knows only its type, so a function value that goes into one must accept every argument of its type, and one that comes out does (D-3093).
- Where a type is used for a bound, or a value of it becomes a `dyn` value, the type's functions must keep the interface's contract. For every argument that the interface's `requires` clauses and the refined aliases of its parameters allow, the type's function must accept the arguments, by its own `requires` clauses and refined parameters, and its result must meet the interface's `ensures` clauses and the refined alias of its return type. A clause's call on `Self` is a call of the type's function. One proof holds for every type argument and every caller. Where the type's function calls that of another type through a package, as the `compare` of a type with a `List<Cell>` does, the proof may use the interface's `ensures` clauses for the other type only when that pair is proved too (D-3044, D-3046). Of a call of the function itself, and of another pair, the proof knows what the interface promises only where the arguments meet the interface's `requires` clauses and the refined aliases of its parameters (D-3090). A pair that is proved has a line in the proof file ([§13.14.7](#13147-the-proof-file)) (D-2576, D-2577, D-2990, D-2994). A pair that breaks the contract is an error at the type's function, or at the use where another package declares the type (D-2997).
- A pair keeps its checks, and the report says so, where the prover cannot state its contract: the interface wraps function values, a clause that calls on `Self` may reach foreign code, a clause hands the package of `Self` on, or evaluating a clause may panic or not end, or needs the pair itself. The use is then not proved when the type's function has a `requires` clause, a refined parameter or a parameter that takes functions with refined parameters, since the calls through the package check it on arguments that the prover does not know (D-2956, D-2994, D-2996, D-3021).
- A call through a bound or a `dyn` value must prove the interface's `requires` clauses and the refined aliases of its parameters. After it, the interface's `ensures` clauses and the refined alias of its return type are known, since the pair is proved or the build checks them. A clause that calls on `Self` cannot be stated where the type is unknown, so it is not proved before the call and says nothing after it. A tail call says nothing of its result, since nothing checks it on that return (D-2995). An interface whose package a clause hands on says nothing either (D-2999).
- What a call in a condition promises is known only when it is proved. A condition here is a `requires`, `ensures` or `decreases` clause, an invariant or the condition of a refined alias, and a promise is an `ensures` clause, a refined result, or the invariant and the refined fields of a value. A check inside another check checks none of these for the calls that it makes ([§11.9](11-errors-and-panics.md#119-contracts)), so the condition may go on with a value that breaks one. They are known when each function that evaluating the condition can reach promises nothing or is verified with everything it states proved. One function without that takes away the promises of every call in the condition, and so does a call through a bound or a function value, in the condition or in a function that it reaches. The bodies of the functions are read as before ([§13.14.4](#13144-functions-in-contracts)). So with `requires double(x) > 0` the prover knows the `ensures` clause of a verified `double`, and with `requires rate(x) > 0` only the body of a `rate` outside the verified modules. In a function's body, and in the condition of an `assert`, the promises are known, since what a body returns inside a check of a check decides that check alone (D-3050).
- A closure that a `let` names returns what its body says, as one that is called in place does (D-3052).
- A function with a `requires` clause that is named as a value must have its clauses proved for every argument of its parameter types, or, where it crosses a written function type with refined aliases among its parameter types, for the arguments that meet them. So `half`, with `requires n >= 0`, is a value where a `fn(Natural) -> Int` is expected and is not proved where a `fn(Int) -> Int` is. Where it is passed to a function of std whose model says what it is called with, such as `list::map`, the clauses are proved for those arguments (D-2958). The value checks its clauses in every build, and no line of the proof file leaves that check out (D-2950, D-2956). A local function with a `requires` clause cannot be used as a value (D-2350). A function whose only `requires` clauses come from refined aliases of its parameters may be used as a value where it crosses a written function type with the same refined aliases, or where it is passed to a function of std whose model proves its arguments ([§13.14.5](#13145-the-standard-library)) (D-2553).

The prover knows which values the higher-order functions of `std::list`, `std::map`, `std::set`, `std::option` and `std::result` pass to their closures ([§13.14.5](#13145-the-standard-library)). So the check of a closure's refined parameter can be proved where the closure is passed to one of them, as in `list::map(ports, fn(port: Port) { … })` (D-2545). The refined alias of a fold's accumulator is the fold's invariant: it is proved of the first accumulator and of what each call returns, and holds of the result (D-2937). No run checks the last accumulator, so a function in which one of these is not proved gets no line in the proof file (D-3004):

```cheby
import std::list

type Port = Int where n => n >= 1 && n <= 65_535

type Natural = Int where n => n >= 0

fn total(ports: List<Port>) -> Int
  ensures sum => sum >= 0
{
  list::fold(ports, 0, fn(sum: Natural, port: Port) { sum + port })
}
```

A proof that needs a fact about the arguments that another library function passes to a closure cannot be made. Such code is written as a recursive function, whose contract says what holds at every step ([§5.8](05-expressions.md#58-local-named-functions)).

A contract that cannot hold is an error of `cheby verify`, since everything would be proved of the code that takes it for granted. Nothing of that code is proved, and it gets no line in the proof file (D-2671):

- The `requires` clauses of a function, together with the refined aliases and the types of its parameters, when no arguments meet all of them. It makes no difference whether the function is called, nor whether the clause is written as `False`. For a local function it counts what is known where the function is declared, and a function that no run gets to has no error (D-3060).
- The `requires` clauses of an interface's function, once, at the interface (D-3063).
- An invariant or the condition of a refined alias that no value meets. That is the only error: a function that takes such a value has none of its own (D-3062).
- What a function outside the verified modules, an `@external` function or, at a call through a bound or a `dyn` value, an interface promises, where no arguments let the function keep the promise. The error is at the call (D-3064). When only the arguments of this call make the promise false, the contract is right and the call cannot return: it is not proved, and what follows it is not either (D-3095).

A contract is in error only when it is shown that nothing can meet it. The report names the contracts for which the solver finds neither, and their proofs count (D-3061).

`cheby verify` exits with status 0 when every obligation is proved, and with 1 otherwise: when an obligation is disproved or not proved within the limit, on a compile error and on a tool error alike. The report tells a disproof from a reached limit (D-2542).

`cheby verify [module_path…] [--check] [--mutate] [--format json] [--jobs N]` proves the verified modules that the paths name, or all of them without one, and keeps the lines of `cheby.proofs` that belong to the others. Without a `[verify]` table it is a tool error that names the table. A path of `modules` that names no module of the package is a tool error, and so is a path of the command line that is not one of `modules` (D-2708). `--check` writes nothing, and exits with status 1 when the proof file would change. It proves every line it would keep without reading the results of earlier runs, so its verdict rests on none of them (D-2669). `--mutate` changes each proved function's body in small ways, one at a time, writes nothing, and exits with status 1 when a changed body still proves, since such a contract says less than the function means (D-2672, [below](#planted-faults)). `--format json` and `--jobs` are as in the other commands. The level and the target come only from the manifest, since a line of the proof file belongs to one level ([§13.14.7](#13147-the-proof-file)) (D-2571).

#### Planted faults

`cheby verify --mutate` first proves the modules as without the option. Then it changes the body of each function that is proved and promises something of its result: by an `ensures` clause, a refined result or an interface that a proved pair makes it meet. It leaves `main` out. Each change puts another expression of the same type in the place of one, so every changed body type-checks (D-3065):

- a comparison becomes its neighbour at the boundary, and its opposite: `a < b` becomes `a <= b` and `a >= b`,
- `&&` and `||` change places, and a `!` goes,
- a built-in arithmetic or bit operation becomes another, such as `+` for `-`,
- a number moves by one, in a pattern too, and a constructor without fields becomes the next one of its type,
- the bodies of two neighbouring arms of a `case` that bind nothing change places, and so do two neighbouring arguments of the same type,
- a result becomes another: `e + 1` for an `Int`, `!e` for a `Bool`, `""` for a `String`, `[]` for a `List`, and a constructor without fields for another type that has one.

A clause, a measure, an `assert` and a message are never changed. Each changed body that is still proved is an error at the place of the change, which shows the line before and after it, and values for which the results differ when the solver finds them. A change that is proved to give the same function is only counted (D-3066). A recursive function without a `decreases` clause is proved also when a change makes its recursion endless, and the error says so. With the clause, such a change is not proved (D-3067).

Standard output then has the number of changes, of those that are not proved, still proved and the same function, and it names the functions that are not changed because no contract promises anything of their results (D-3067). A function gets at most 64 changes, spread evenly over its body, and the report says how many were not tried (D-3068). No answer about a changed body is kept (D-3069).

### 13.14.3 Integers

`cheby verify` has two levels, which the key `level` of `[verify]` chooses (D-2347, D-2541, ADR-0098):

- At the first level, `"first"`, `Int` is the mathematical integers, and integer overflow is not something a proof must rule out, but for the sized integers of a condition.
- At the strict level, `"strict"`, overflow is proved impossible against the range of the target that the key `target` names, `"native"` or `"js"` ([§3.3](03-types.md#33-numeric-types), [§12.4](12-targets-and-ffi.md#124-semantic-differences-between-targets)).

A report names the level of its proofs. A function proved at the first level can still panic with `integer overflow`. In a clause, an invariant and the condition of a refined alias, and in the functions that these call, arithmetic on a sized integer must be proved to stay in range at the first level too, since a build that leaves the condition out makes no check of it (D-3000). An `Int` has no bounds there either, so a clause that is left out holds of the numbers, also where computing it would have passed the end of `Int` (D-3001). At the strict level the prover knows where the arithmetic of the standard library overflows ([§13.14.5](#13145-the-standard-library)) (D-2544). On JS, `int::checked_add`, `int::wrapping_add` and their siblings work on 64 bits and panic for a result outside the safe-integer range, which the prover must then rule out (D-2938).

### 13.14.4 Functions in contracts

A function that a contract, an invariant or the condition of a refined alias calls is a definition in the prover's logic. It must be free of effects, and it must be shown to terminate (D-2351, D-2528):

- A function that calls only itself is accepted as it is when its recursive calls take smaller parts of its parameters: in some order of the parameters, the same for every call, each call takes a part of a list or of a constructor's fields for one of them, and gives those before it back whole (D-2889). A part is what a pattern takes out, a field such as `tree.next`, and an element that a function of `std::list` passes to a closure written as its argument, as in `list::all(tree.kids, fn(kid) { fits(kid) })` (D-3032). A call through an operator of a user-defined type is a call too.
- Any other recursive function needs a `decreases` clause ([§4.2.2](04-declarations.md#422-contracts)).
- The same holds of a recursive local function ([§5.8](05-expressions.md#58-local-named-functions)) that stands in such a condition or in a function that one calls, and of one whose call a condition of the same function makes, a `decreases` clause included. A local function that calls the function around it is part of that function's recursion (D-3057).

No other function needs to terminate, so a server's loop is verified without a measure.

A recursive function with a `decreases` clause is a definition only once its recursion is proved to end, and that proof must not read the function itself, whatever would bring it in: a clause, an invariant, a refined alias, a constant or the measure. Until then the function is an unknown function of its arguments. Where a definition gives no value, as in an arm that panics, its value is unknown (D-3031). The measure must decrease by what the definition says: its branches and its `requires` clauses. When it decreases only by an `assert`, a refinement or a callee's contract, the function is a definition if it and every function that it calls are verified, everything they state is proved, their arithmetic on sized integers included, and none calls a function value, an interface or a function with effects (D-2961, D-3000).

Every call of the recursion must decrease the measure, a call through an operator and a call of a local function with a `decreases` clause included. The recursion is not proved to end when a closure, a local function or a clause makes such a call, or when a function of the recursion is used as a value (D-2962). A recursion may go through a type's own function that another function is given, as `list::sort` is given `compare`, or through the `show` that an interpolation calls, which must decrease the measure as any call (D-3006). A `decreases` clause says nothing of the functions outside the recursion, nor of what is called through a bound, a `dyn` value or a function value that the function is given (D-3007).

The measure of a `decreases` clause is an expression of type `Int`, or a tuple of them, which compare lexicographically ([§3.14](03-types.md#314-ordering)). Each `Int` must be at least 0 where the measure is compared. In a group of mutually recursive functions, each function writes a measure, and each call inside the group must decrease it (D-2543). A tuple serves a function whose arguments do not all shrink at each call, as Ackermann's function shows. Its `ensures` clause is what the outer call needs: a proof knows of the inner call's result only what the clause says, and the outer call's second argument must be at least 0 (D-2346, D-2849):

```cheby
fn ackermann(m: Int, n: Int) -> Int
  requires m >= 0 && n >= 0
  ensures result => result > 0
  decreases (m, n)
{
  case {
    m == 0 => n + 1
    n == 0 => ackermann(m - 1, 1)
    _ => ackermann(m - 1, ackermann(m, n - 1))
  }
}
```

### 13.14.5 The standard library

The prover knows the meaning of numbers, `Bool`, user-defined types, tuples, `Option`, `Result`, `List`, `Map`, `Set`, `Bytes` and `String` (D-2352, D-2936). The order in which a `Map` or a `Set` gives its entries is not part of what the prover knows. A constant whose value depends on that order is an unknown value, since the compiler computed it with another order than the program has (D-3005). The text that `:?` writes of a value with a `Map` or a `Set` inside depends on it too (D-3058). A type may hold a `List` of itself, as a tree does, directly or through other types. What a type's refinements and invariants say holds of the values of the type inside a value too, at every depth (D-3030, D-3033). Nothing is proved about a type that has no finite value, such as `type Endless { next: Endless }`.

Functions of the standard library have models in the prover's logic. A differential test keeps each model equal to the function on every target (D-2544, D-2545, D-2940, ADR-0107):

- The arithmetic, comparison and conversion functions of `std::int` and of the modules of the sized integers. At the strict level they carry the points where they overflow (D-2544, D-2935).
- The higher-order functions of `std::list`, `std::map`, `std::set`, `std::option` and `std::result`, and the folds of `std::bytes`. They carry which values they pass to their closures, the elements of their collection or their contents (D-2545), and most say what their result holds. `list::all` and its siblings may stand in a contract, as a condition over every element (D-2939).
- The functions that build, change and read a `List`, a `Map`, a `Set` or `Bytes`, such as `list::push`, `map::insert` and `map::get`, the length, comparison and concatenation of a `String`, and the tests of what it starts with, ends with and contains (D-2936).
- `bigint::compare` (D-3047).

Every other function of the standard library, such as `int::pow`, `list::sum` and `string::split`, is unknown to the prover and keeps its contract (D-2946). At the strict level it is assumed not to overflow, and the report lists each such function that the proofs called and whose arithmetic may overflow (D-2544, D-2944). The standard library writes no condition on overflow in its contracts (D-2544).

The standard library ships a proof file of its own, which is part of the toolchain and holds in every build, that of a package without a `[verify]` table, of the REPL and of `cheby test` included (D-3042). It has the pairs of the library's types with the interfaces of the library that state a clause, `ops::Compare` and `io::Source`, such as those of `Int`, `Float`, `String` and `file::File`. So a call through a bound to one of them checks nothing but what `io::Source` requires of its caller ([§8.5](08-interfaces.md#85-calling-interface-functions)). A pair that does not prove keeps its check. A `read_bytes` that reads through an `@external` function is proved from that function's contract, which is assumed ([§13.14.2](#13142-verified-modules-and-assumptions)) (D-2579, D-3045). `cheby verify` takes these pairs as proved, also with `--check`, and writes no line for one. Its report names those that the package's modules use (D-3042).

_Note:_ in the reference implementation, the pairs are proved when the toolchain is built and tested, at the first level: no clause of them speaks of arithmetic that the strict level treats otherwise (D-3042, D-3043).

### 13.14.6 The prover and its results

`cheby verify` proves with the SMT solver Z3, at a version that the toolchain pins (D-2348, D-2539, ADR-0099). The solver is not part of the `cheby` binary and is fetched on first use. The release workflow builds Z3 from its source for each of the five platforms of [§13.1](#131-the-cheby-command), attests it and publishes it with the toolchain's releases, as a release of its own for each build of a version of Z3 (D-2704, D-2705, D-3195). `cheby` holds the SHA-256 sum of each, fetches it with the `curl` on `PATH`, as `cheby self update` does, and checks the sum before it runs the solver (D-2540). It keeps the solver in the build cache ([§13.12.4](#13124-build-cache-and-standard-library)), and before it proves anything it checks that the solver is the pinned version and answers a fixed query (D-2707). The solver runs with a fixed seed and a limit on steps, not on time, so a proof passes or fails the same on every machine (D-2348).

_Note:_ in the reference implementation, `CHEBY_Z3` names a `z3` executable of the pinned version by an absolute path, which is used as it is, and `CHEBY_RELEASES_URL` moves the releases the solver is fetched from, as for `cheby self update` (D-2707). Each obligation is a query of its own, run with a seed of 0 and a limit of 10,000,000 steps. Z3's procedure for nonlinear arithmetic that does not count its steps, nlsat, is turned off, and a limit of 60 seconds guards against a solver that does not end: an obligation that reaches it is not proved, and no proof rests on it (D-2879). A query needs far less, but a busy machine can bring one to that limit, and the report then says to run `cheby verify` again (D-3075). Before its query, an obligation is asked in a form without quantifiers, with a limit of 1,000,000 steps: what the query says of every element of a list is stated for the elements that its values and its lists name, and a recursive function for the calls that it writes. Only a proof counts there, and nothing else is reported of it (D-3085). An obligation whose query reaches the limit of steps is asked once more in both forms, with the same limits and without the facts that say nothing of its values or of what they are made from, and only a proof counts there (D-3034). A function in the prover's logic is defined by its body only when it terminates, and only within its precondition (D-2844, D-2845).

- A proof that fails reports the values that break it when the solver gives them (D-2354). When Cheby literals can write those values, the report also prints a `test` block that calls the function with them and fails the same way, so a counterexample becomes a regression test (D-2547). Values that break a proof only through a value the prover does not model, such as a result that only a contract describes, are no disproof: the obligation is not proved (D-2852). Nor are values with which the run may end earlier, inside a function that is passed to one of the functions of §13.14.5 (D-3098). A value that some target cannot write as a literal, such as an integer past JS's safe range, gives no test, and nor does a measure that does not decrease, whose call would not end (D-2850). A type that holds a list of itself has one more value in the solver than in Cheby, and no counterexample holds it (D-3035).
- The report gives each obligation that is not proved as an error at its check, which tells a disproof from a reached limit, and then on standard output the number of obligations proved, disproved and not proved, the assumed contracts that the proofs used, the contracts of which it is not known whether they can hold (D-3061), at the strict level the functions of the standard library that are assumed not to overflow, the functions that keep a proved check in the build, since the check's condition calls them and they may panic, the pairs of a type and an interface that keep their checks, each with the reason, and the pairs of the standard library that the modules use, whose proofs came with the toolchain (D-2841, D-2944, D-2963, D-2997, D-3042).
- "Not proved within the limit" is a result of its own. It does not say that the code is wrong.
- Results are cached. A function is proved again when its body, a contract it relies on, the level or the solver's version changes (D-2354). An answer that the time limit ended is not kept (D-2885).
- A value that the prover does not know equals no other unknown value. A condition that rests on one cannot be stated, so its obligation is not proved (D-2887). The text of an interpolation is such a value when the `show` that it calls can reach a foreign function that a constant may not use, or is that of a type parameter or a `dyn` value (D-3091). Two equal values of a type of the standard library that has an equality of its own, such as `heap::Heap`, are not known to be the same (D-3092). A value of a type that holds itself with larger type arguments, as in `type Nest<T> { Flat(T), Deep(Nest<(T, T)>) }`, cannot be stated (D-3094). A string literal with a character above U+2FA1F is such a value: the solver's last character is U+2FFFF, and a claim about every string needs characters above those of the literals (D-2942, D-2964).
- What is known of a value holds where the value exists. That a closure's parameter meets its type's invariant is known in the closure's body only, since no value may meet it (D-2960).

### 13.14.7 The proof file

`cheby verify` writes `cheby.proofs` at the package root, beside `cheby.toml` (D-2537):

- It is plain text, with one line for each proved check, sorted by place. A line holds a readable place, such as `geometry::area requires #1`, or a type and an interface, such as `geometry::Square meets geometry::Shape` (D-2577, D-2990), and then a hash of the obligation. The lines of pairs come after the others. The number counts the function's checks of that word in the order of evaluation (D-2880).
- A check has a line only when evaluating its condition cannot panic. A division, an `assert` or a precondition inside the condition must be proved too, and so must what the functions that it calls state. Arithmetic on sized integers must stay in range, at both levels (D-3000). A condition that calls a function outside the verified modules has a line only when nothing in that function can panic (D-2963). A function there that states an `ensures` clause or a refined result can, since the check of it can fail, and so can one that makes any other check of a contract (D-3051). So can one that compares or hashes values that may hold a function value or a handle, itself or in a function of the standard library such as `map::from_list` (D-3058), and one whose recursion does not end by the shape of its arguments, also when it goes through other functions (D-3057). `function::fixpoint` counts as one that may not end. The functions of `std` are no exception, and a function of `std` that compares or shows values of a program's own type can where the pair of that type is not proved (D-3049).
- The hash covers the function's body, the contracts it relies on, the bodies that the proof reads as definitions ([§13.14.4](#13144-functions-in-contracts)), the level and an encoding version, but not the solver's version. It also covers the constants, types and aliases that these name, the contracts of the interfaces that the code calls through, and the body of each function of the standard library that takes a function (D-2966). It is a SHA-256 of the checked code, the same on every platform, so a comment or a moved line changes no line (D-2881). A proof that one version of the solver found stays a proof under the next. The toolchain bumps the encoding version only when a change to how `cheby verify` states obligations changes what a proof means, such as the fix of a soundness bug (D-2558).
- A line whose hash matches no obligation is stale and is ignored. So an edit, or a new encoding version, brings its checks back until the package is verified again. A build of a package warns when its own proof file has stale lines, with their number and `cheby verify` as the fix (D-2558, D-2886).
- A run writes the lines of what it proved, also when something else is not proved, and removes the file when it has no line left (D-2892). A function gets no line when its precondition cannot hold or a contract that it takes for granted cannot (D-3060, D-3064), when its proof reads a definition that is not shown to terminate (D-2893), when a fold in it has an accumulator that is not proved (D-3004), or when one of its clauses needs a precondition, an invariant or a refinement that is not proved there (D-3053). The precondition of a function of the standard library is an exception, since such a function panics on its own.
- The file is committed with the package. A reviewer sees the proofs change with the code.

Every build reads the proof file and leaves out the checks it lists, and never runs the solver. So builds stay the same on every machine ([§13.12.6](#13126-deterministic-builds)), work offline and stay fast (D-264, D-2536, D-2537). A build reads the proof file of each dependency as it reads the package's own. A line of a dependency's file can leave out only checks in the dependency's own code, since the checks of `requires` clauses at a call belong to the caller. The line of a pair counts in every package only when the dependency declares both the type and the interface, and else only in the dependency's own modules (D-2993). A wrong line does no more than an edit of the dependency's source, which a build trusts already (D-2538).

What a build leaves out:

- The checks of `requires` and `ensures` clauses, of refined aliases and of invariants whose lines hold. An `assert` and the other panics of [§11.8](11-errors-and-panics.md#118-runtime-panics) stay, proved or not (D-2536).
- The checks in the package of a proved pair that the proof covers: the interface's `ensures` clauses and refined return types, and all that the type's own functions check of their arguments. The interface's `requires` clauses and refined parameters stay, since code that nothing proved may call through the package (D-2992).
- The wrapper of a function value with refined parameters, when the parameter or the `let` that holds the value has a line. It gets one when the value is only called, or passed to a function whose parameter has the same refined type, and each such call is proved. The wrapper of a function type that takes functions with refined parameters in turn has no line, since it also checks what the value calls those functions with, which no call of the value shows (D-3020). A wrapper inside data stays (D-2882), and so do those that an `@external` function makes of its parameters and those that a call through an interface makes, since code that nothing proved may call the value (D-2904).
- Lines of the strict level count only in a build for their target. In a build for the other target they are not stale (D-2883).
- An `ensures` clause that is not proved is not checked when its function returns through a tail call to another function ([§11.9](11-errors-and-panics.md#119-contracts)). A proof that may assume such a clause leaves nothing out until the clause is proved (D-2884). Such a tail call also leaves out the wrapper of the result. Where the return type takes functions with refined parameters, a proof that may rest on it leaves nothing out as long as the function can return so (D-3022).
- The proof of a function may assume what its call of itself ensures. Where such a call is in tail position or modulo cons, no build checks that, since the clauses are checked for the outermost call alone ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)). So the lines of such a function hold only when all its `ensures` clauses and its refined return type are proved. The same goes for a function with a local function that calls itself so or that returns through a tail call, and for the pair of a type whose function does (D-3070).
