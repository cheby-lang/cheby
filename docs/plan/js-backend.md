# The JavaScript backend

How `cheby build --target js`, `cheby run --target js` and `cheby test --target js` are built: the contract between the lowering, the emitter, the linker, the JS runtime, std's kernels and the driver. It describes the reference implementation and is no specification. The decisions are D-2252 to D-2315, with ADRs 0091 to 0096, the workstreams are in [m4-js.md](m4-js.md), and the rules a program can see are in spec [§12.3 to §12.5](../spec/12-targets-and-ffi.md#123-javascript-target).

## 1. Pipeline

```
THIR ─► MIR for js ─► counting, unwind ─► emit ─► JS records per module (cached)
                                                        │
        constants, evaluated on native ─► JS text ──────┤
                                                        ▼
                link: reach, suspension and tail-call analysis, rendering
                                                        │
                          directory of ES modules, or the joiner (--bundle)
```

- **MIR is the same IR**, lowered with a target. For `js` an `@external(js, …)` is a `Rvalue::CallJs`, and the lowerings that exist only to reach raw addresses are off: `lookup`, `hoist`, `split_fold`, the stepped bodies of sorts and heaps, and `map::upsert`'s slot address. Reuse, fusion and borrow inference are off too. Every parameter is owned, so a unit's code depends on no other unit, and an edit changes one record.
- **The emitter** (`cheby_js::emit`) turns one MIR unit into one **JS record**: for each item its text in pieces, its source positions and its summary. What depends on the rest of the program stays open in the text: how a call is made, whether a function is a generator, and what a name resolves to. An item whose code counts handles has two bodies, with the counts and without.
- **The linker** (`cheby_js::link`) finds what `main` or the selected tests reach, decides what is open and writes files. Its analyses see the whole program, so every module is rendered again, which is cheap (D-2288).
- **The driver** (`cheby_driver::js`) makes the records, in parallel, and writes or starts the result. Constants are evaluated on native, as for an executable, and turned into JS text in a record of their own per module (D-2284).

The emitter's control flow comes from MIR's dominator tree, so a loop, a branch and a join become `for (;;)`, `if` or `switch`, and a labelled block only where several paths meet. A tail call of a function to itself is a jump, and a function that builds a list or another value around its own recursive call, MIR's modulo-cons clone, is a loop too (D-2312).

### Records in the cache

- A module's record is named by the module's source, the interfaces of all modules that it imports, directly or not, and the settings. The record of its constants is named by their values too. A warm build reads the records of unchanged modules and needs no checked body of them. If one is missing, it starts again with every module checked.
- Std's records are stored together on their first use. A release build inlines across modules, so it keeps std's records only.
- `cheby run --target js` writes its directory into the cache, under `js/`, and runs it from there. On Unix the host then replaces the `cheby` process.

## 2. Names and files

- A generated item is named by its path with `$`: `geo$shapes$area`, and its rendering as a generator `geo$shapes$area$s`. What the compiler makes itself, such as a dictionary, has `$$` after the module. The names are unique in a program, so a bundle needs no renaming. A name that starts with `$` belongs to the runtime or is a temporary.

| File                                 | Contents                                                                                   |
| ------------------------------------ | ------------------------------------------------------------------------------------------ |
| `main.mjs`                           | starts the program: it calls `run` and ends with its status                                |
| `program.mjs`, `program.d.mts`       | exports `run`, with its TypeScript declaration (D-2254, D-2297)                            |
| `runtime-js/`                        | the files of the JS runtime that the program uses; `ffi.d.mts` comes with `ffi.mjs`        |
| `geo/shapes.cheby.mjs`               | the code of module `geo::shapes`, with its source map; the root module is `main.cheby.mjs` |
| `geo/shapes.test.cheby.mjs`          | its tests, in the program of `cheby test` only                                             |
| `geo/shapes.mjs`                     | a foreign file next to `shapes.cheby`, as it is in the package                             |
| `geo/$root/`                         | foreign files of the package from outside `src/` (D-2300)                                  |
| `std/list.cheby.mjs`, `std/list.mjs` | std's code, and its kernels, which are foreign files of std                                |

- `runtime-js/` is next to `std/` in the output as in the repository, so a kernel file imports `../runtime-js/rt.mjs` and runs under `node` straight from the checkout.
- A bundle is `<name>.mjs` with `<name>.d.mts`. `cheby_js::bundle` joins the files itself: it drops the top-level statements that nothing reaches, the runtime's included, and `oxc` minifies when asked (D-2256). The bundle exports `run`, and its last statement starts the program only when the file is what the host started, or what a page loads with `<script>` (`runtime-js/entry.mjs`, D-2296).
- Every hand-written file keeps to the module forms of D-2256. A host module is never imported statically by the runtime or by std: `host.mjs` gets it with `process.getBuiltinModule`, so one file works in Node, Bun and a browser.

## 3. Values

| Cheby                                | JS                                                                                                   |
| ------------------------------------ | ---------------------------------------------------------------------------------------------------- |
| `Int`, `I8` … `I32`, `U8` … `U32`    | number, never `-0`                                                                                   |
| `I64`, `U64`                         | `BigInt`                                                                                             |
| `Float`, `F32` in a typed position   | number                                                                                               |
| `Float`, `F32` in a generic position | `new $Float(x)`, `new $F32(x)`, with the number in `.v`                                              |
| `Bool`, `String`                     | boolean, string without lone surrogates                                                              |
| `Nil`                                | `undefined`                                                                                          |
| a value of a declared type           | an object of the type's class: tag `t`, fields `f0`, `f1`, …                                         |
| `Option`, `Result`, `Order`          | runtime classes of the same form, `None` and the three orders as shared objects                      |
| a tuple                              | `$T2` … `$T8` with `f0` …, and above 8 elements `$TN` with an array `a`                              |
| a function value                     | a JS function taking uniform arguments; one that may wait is a generator with itself in `.g`         |
| a dictionary                         | an object `{ d, f0, f1, …, e0, … }`: descriptor, functions, embedded dictionaries                    |
| a `dyn` value, a type descriptor     | `$Dyn { d, v }`, `$Desc { n, a }`                                                                    |
| `List`, `Map`, `Set`, `Bytes`        | classes of `list.mjs`, `map.mjs` and `bytes.mjs` in `runtime-js/`                                    |
| a handle of std                      | an object of its module's class, over `$Handle`                                                      |
| a handle of another package          | `$Ext { v, n, drop }`: the foreign value, its type's name and its drop function, unwrapped in a call |

- **One class per type.** Every constructor of a type builds the same class, with the missing fields `undefined`, so that a match and a field read see one hidden class. It matches about twice as fast in V8 as a class per constructor. Above 6 fields each constructor has a class of its own. A constructor without fields is one shared object, and a type with one constructor has its tag on the prototype. The prototype's `$l` is the type's layout: module, name, constructors with their names, field names and field kinds, and hooks. Equality, hashing and debug text read it.
- A field has its MIR representation: a `Float` field is a number, a field whose type is a parameter is uniform.
- **A list** is a view, an offset and a length, of an array that several lists share. A push or a prepend at the end of the array changes it in place, and older lists do not see the new element. A copy of many elements is put off: the new list is a rope of two parts until something reads into it. `list::set` changes the array in place for its newest owner, and an older list keeps what it needs to undo the change (D-2291).
- **A map or set** is a hash trie with 32 branches per node. A node is an array that its owner edits in place. An older version of the collection keeps the changes to undo when it is read again (D-2292).
- **`Bytes`** is a view of a `Uint8Array`. Slices share it, and an append to its end is in place when there is room.

## 4. Arithmetic

`+` and `-` on `Int` are `($r = a + b) === ($r | 0) ? $r : $ck($r, loc)`, the fastest of the forms measured on both engines. `*` adds `+ 0`, which turns `-0` into `0`, and so does every other operation that can make a `-0`. Division, remainders, shifts and bit operations have a 32-bit path in line and a helper for the rest. `I64` and `U64` check with `BigInt.asIntN` and `BigInt.asUintN`.

## 5. Calls, suspension and tail calls

A fiber is a chain of generators joined by `yield*`. Measured against a stack of generators kept by the runtime, `yield*` is faster at every depth where calls outnumber suspensions, and equal elsewhere.

- **Pending.** A kernel that may wait is a plain function. It returns its result, or registers the running fiber and returns the marker `$P`. The call is `($r = k(x)) === $P ? yield : $r`, and the driver resumes the fiber with the result or throws into it. A wait that need not wait costs no generator. In std, `@async` on an `@external(js, …)` marks such a kernel (D-2289). A package's `@async` function returns a `Promise`, which `$await` turns into a pending wait.
- **Renderings.** The analysis (`link/analysis.rs`) gives each function up to two renderings (D-2281, D-2309). The *closed* one serves calls whose arguments are all known not to wait. The *open* one, `f$s`, is a generator that asks each function value whether it waits. A function that waits on its own account is a generator in both, so it has one.
- **The analysis** follows function values through parameters, dictionaries and partial calls. A function value that goes anywhere else *escapes*, and a call of a value out of data may reach every escaped function with that number of parameters. A kernel that calls its argument has a twin `…$s`.
- **Kinds of call.** A plain call is `f(x)`, one of a generator `yield* f$s(x)`, and one of a function value in an open rendering `f.g === undefined ? f(x) : yield* f.g(x)`.
- **Bounces.** `link/tails.rs` builds the graph of the program's tail calls, with what a parameter, a dictionary or data may stand for. Only a call in a cycle can bounce, and one per cycle is enough: the others are plain calls and cost one frame each (D-2282, D-2294). A bounced call stores the function and its arguments in the fields of one constant object, `$tail1(f, x)`, and returns the marker `$T`. A caller that is not in tail position itself checks for `$T` and runs `$bounce()`, or `yield* $bounceS()` in a generator. Up to four arguments, nothing is allocated.
- A call takes over one reference to the function value and to each argument, as in MIR. Runtime code that only borrows a function value calls it with `$call0` … `$call3` or `$callS`, which count it first and handle `$T`.

## 6. Counts

- Only values that may hold a handle are counted (D-100, D-172). An object that holds one, itself or in a part, has an own property `h`, its count. Every other object has none, and `$dup` and `$drop` do nothing for it. A flag may be set too often and never too seldom.
- The emitter leaves out the counts of a local whose type cannot hold a handle: scalars, strings, `Bytes`, and types built of them. Type parameters, functions and `dyn` values may hold one. The linker takes the bodies without counts for a program that reaches nothing that makes a handle.
- `$f(o)` around an allocation flags the object when a part is flagged, `$f1` to `$f4` when the parts to ask are known, and `$fc(f, captures)` a closure. They look only once a first handle was made, which a field of a constant object says.
- A kernel borrows its arguments and returns an owned result, as native's do: a result that shares a flagged part takes a count on it. A list, map or set that is flagged owns one count of each flagged element. It is changed in place when its own count is 1 and copied otherwise.
- A release works through a queue, so a long chain of values needs no stack. A drop function runs on the fiber that released the last reference, and one that throws ends the program with status 134 (D-2307).
- A fiber holds its function until it ends, and a scope takes its body over, so what only the body captures is released when the body has ended, as on native.

## 7. Panics

- A panic is `throw` of a `$Panic`, a cancellation of `$Cancel`, neither an `Error`. A function has one `try` around its body, and only when an unwind releases something. A number in the local `$s` says what is held.
- The catch points are a scope's close, a fiber's driver and the wrapper of a foreign call. They turn the engine's stack error into the panic `stack overflow`. Its location is found only then: each file that has functions which can recur gives the runtime a table of them with `$positions`, and `report.mjs` compares it with the text of the engine's stack (D-2308).
- A foreign function's throw becomes a panic at the call with `$foreign`. What throws while its arguments are evaluated is not the function's.

## 8. Kernels

- `std/<module>.mjs` exports one function per `@external(js, "./<module>.mjs", "<name>")`, with the declared parameters in order, represented as in section 3. Values shared by modules, such as lists and `Option`, come from `runtime-js/`.
- Results, error texts and panics are native's, to the byte. The tests are std's `test` blocks, the UI tests and the examples, with one set of goldens.
- A kernel changes nothing the caller can see before it can no longer fail, because a stack overflow may strike inside it (D-2277). `$room()` asks for stack before a change of several steps.
- **Located kernels.** An `Int` is smaller than on native, so a kernel such as `int::parse` or `float::round` can panic on JS alone. The kernels of `LOCATED` in `emit/js_call.rs` take the location of the call as one more argument. A kernel that calls one of them adds itself there.
- A call that may appear in a deadlock's report or a case's lines first stores its location in `$at.l` (`TELLERS`). A kernel that keeps a function for later, such as a spawn, is in `KEEPERS`: it does not wait when the function does.

## 9. The scheduler

- `sched.mjs` runs one fiber at a time and returns to the host after a slice of 4 ms, so timers and events go on (D-2270). A kernel that waits takes the running fiber with `current()`, stores it, returns `$P` with `park`, and later calls `wake`. Only the driver changes the state of fibers.
- A deadlock is found when the host has nothing left to wait for, in Node's and Bun's event `beforeExit` (D-2272).
- `host.mjs` hides what differs between Node, Bun and a browser: output, input, the clock, the environment and the built-in modules. `disk.mjs`, `stdin.mjs`, `stream.mjs` and `ioerror.mjs` serve the IO modules of std.

## 10. Tests and cases

- `cheby test --target js` builds one program with the selected tests and starts test hosts, one per core at most, each running `testhost.mjs` (D-2261, `cheby_driver::js::test`). A host claims a module by creating a file, runs its tests one at a time and reports with lines of JSON. After a test that leaves something of the host open, such as a timer, the host ends and the driver starts another. A thread of the host, `testwatch.mjs`, ends it when the `cheby` that started it is gone, also while a test computes. Selection, the report and the failure file are the driver's, as on native.
- A **case** of a property is an object of `case.mjs` in `$world.current`: its record of choices, its clock and its fibers. Only `std/property.mjs` imports that file, so a program without properties does not hold it. A kernel that is a decision point asks `decide`. One that cannot switch, such as `channel::send_now`, calls `glance`, which counts and delivers a cancellation (D-2313). `casenet.mjs` is the network of a case (D-2263).
