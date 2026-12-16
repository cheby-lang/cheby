# The JavaScript backend

How `cheby build --target js`, `cheby run --target js` and `cheby test --target js` are built: the contract between the lowering, the emitter, the linker, the JS runtime, std's kernels and the driver. It is a plan, not a specification. The decisions are D-2252 to D-2286 and the session "Building the JavaScript target" of the log; the workstreams are in [m4-js.md](m4-js.md).

## 1. Pipeline

```
THIR ─► MIR for js ─► borrow inference, counting, unwind ─► emit ─► JS record per module (cached)
                                                                        │
                    constants, evaluated on native ─► JS text ──────────┤
                                                                        ▼
                         link: suspension and tail-call analysis, reach, rendering
                                                                        │
                                          directory of ES modules, or the joiner (--bundle)
```

- **MIR is the same IR**, lowered with a target. For `js` an `@external(js, …)` is a `Rvalue::CallJs`, and the lowerings that exist only to reach raw addresses are off: `lookup`, `hoist`, `split_fold`, the stepped bodies of sorts and heaps, and `map::upsert`'s slot address. Reuse and fusion are off. Borrow inference, counting and the unwind pass run, so `dup`s, `drop`s and pads are where native has them.
- **The emitter** (`cheby_js::emit`) turns one MIR unit into one **JS record**: for each item its text in pieces, its source positions and its summary. A record depends only on the unit, never on the rest of the program. What depends on the program stays open in the text: how a call is made (plain, suspending, bounced), and whether counts are emitted.
- **The linker** (`cheby_js::link`) reads the records of the program, decides what is open, keeps the items that `main` or the selected tests reach, and writes files. An edit emits one module again. Every other module is only rendered again.

## 2. Names and files

- A generated item is named by its path with `$`: `geo$shapes$area`, its suspending variant `geo$shapes$area$s`, closure 2 of it `geo$shapes$area$c2`. The names are unique in a program, so a bundle needs no renaming. A name that starts with `$` belongs to the runtime or is a temporary.
- The output directory holds `main.mjs`, `program.mjs`, `runtime-js/`, and a directory per package. Module `geo::shapes` is `geo/shapes.cheby.mjs`, the root module `geo/main.cheby.mjs`. The extension keeps it apart from a foreign file `shapes.mjs` next to `shapes.cheby`, which is copied to `geo/shapes.mjs`. Std's kernels are such foreign files: `std/list.mjs` next to `std/list.cheby`.
- `runtime-js/` is next to `std/` in the output as in the repository, so a kernel file imports `../runtime-js/rt.mjs` and runs under `node` straight from the checkout.
- Every hand-written file keeps to the module forms of D-2256. A host module is never imported statically by the runtime or by std: `host.mjs` gets it with `process.getBuiltinModule`, so one file works in Node, Bun and a browser.

## 3. Values

| Cheby                                    | JS                                                                                       |
| ---------------------------------------- | ---------------------------------------------------------------------------------------- |
| `Int`, `I8` … `I32`, `U8` … `U32`        | number, never `-0`                                                                       |
| `I64`, `U64`                             | `BigInt`                                                                                 |
| `Float`, `F32` in a typed position       | number                                                                                   |
| `Float`, `F32` in a generic position     | `new $Float(x)`, `new $F32(x)`, with the number in `.v`                                  |
| `Bool`, `String`                         | boolean, string without lone surrogates                                                  |
| `Nil`                                    | `undefined`                                                                              |
| a value of a declared type               | an object of the type's class: tag `t`, fields `f0`, `f1`, …                             |
| `Option`, `Result`, `Order`              | runtime classes of the same form, `None` and the three orders as shared objects          |
| a tuple                                  | `$T2` … `$T8` with `f0` …, and above 8 elements `$TN` with an array `a`                  |
| a function value                         | a JS function taking uniform arguments; a suspending one has the generator in `.g`       |
| a dictionary                             | an object `{ d, f0, f1, …, e0, … }`: descriptor, functions, embedded dictionaries        |
| a `dyn` value, a type descriptor         | `$Dyn { d, v }`, `$Desc { n, a }`                                                        |
| `List`, `Map`, `Set`, `Bytes`            | classes of `list.mjs`, `map.mjs` and `bytes.mjs` in `runtime-js/`                        |
| a handle of std                          | an object of its module's class                                                          |
| a handle of another package              | `$Ext { v, d }`: the foreign value and its type's descriptor, unwrapped at the boundary  |

- **One class per type.** Every constructor of a type builds the same class, with the missing fields `undefined`, so that a match and a field read see one hidden class: it matches about twice as fast in V8 as a class per constructor. Above 6 fields each constructor has a class of its own. A constructor without fields is one shared object. The prototype's `$l` is the type's layout: module, name, constructors with their names, field names and field kinds, and hooks. Equality, hashing and debug text read it.
- A field has its MIR representation: a `Float` field is a number, a field whose type is a parameter is uniform.

## 4. Arithmetic

`+` and `-` on `Int` are `(t = a + b) === (t | 0) ? t : $ck(t, loc)`, the fastest of the forms measured on both engines. `*` adds `+ 0`, which turns `-0` into `0`, and so does every other operation that can make a `-0`. Division, remainders, shifts and bit operations have a 32-bit path in line and a helper for the rest. `I64` and `U64` check with `BigInt.asIntN` and `BigInt.asUintN`.

## 5. Calls, suspension and tail calls

A fiber is a chain of generators joined by `yield*`. Measured against a stack of generators kept by the runtime, `yield*` is faster at every depth where calls outnumber suspensions, and equal elsewhere.

- **Pending.** A kernel that may wait is a plain function. It returns its result, or registers the running fiber and returns the marker `$P`. The call is `(r = k(x)) === $P ? yield : r`, and the driver resumes the fiber with the result or throws into it. A wait that need not wait costs no generator, which is five times faster than a kernel that is one. In std, `@async` on an `@external(js, …)` marks such a kernel. A package's `@async` function returns a `Promise`, which `$await` turns into a pending wait.
- **Kinds of call.** The record marks each call site with the callee and what is known of its function arguments and dictionaries. The linker renders a plain call `f(x)`, a suspending one `yield* f$s(x)`, and for a function value in a suspending function `f.g === undefined ? f(x) : yield* f.g(x)`.
- **The analysis** is a fixpoint over summaries. For each function: whether it waits itself, which parameters it calls, which parameters escape into data, and its calls with an abstract value per argument: closures written there, parameters, static dictionaries, data. A function that only its parameters can suspend has both variants (D-2281). A call of a function value that comes out of data suspends only if some suspending function value of the program with that number of parameters escapes into data.
- **Bounces.** A tail call that D-2282 puts on the trampoline stores the function and its arguments in `$t` and returns the marker `$T`. A caller that is not in tail position itself and whose callee may bounce checks for `$T` and runs `$bounce()`. Nothing is allocated, and the check costs about 2 ns. A call in tail position passes the marker on.
- A call takes over one reference to the function value and to each argument, as in MIR. Runtime code that only borrows a function value calls it with `$call0` … `$call3` or `$callS`, which count it first and handle `$T`.

## 6. Counts

- Only values that may hold a handle are counted (D-100, D-172). An object that holds one, itself or in a part, has an own property `h`, its count. Every other object has none, and `$dup` and `$drop` do nothing for it. A flag may be set too often and never too seldom.
- The emitter leaves out the counts of a local whose type cannot hold a handle: scalars, strings, `Bytes`, and types built of them. Type parameters, functions and `dyn` values may hold one. The linker leaves out all counts of a program that reaches no function making a handle.
- `$f(o)` around an allocation flags the object when a part is flagged. It looks only when the runtime's `handles` is true, which the first handle sets.
- A kernel borrows its arguments and returns an owned result, as native's do: a result that shares a flagged part takes a count on it. A list, map or set that is flagged owns one count of each flagged element.

## 7. Panics

- A panic is `throw` of a `$Panic`, a cancellation of `$Cancel`, neither an `Error`. A function has `try` only when a pad releases a local that may hold a handle. The state of the pads is one number in a local.
- The catch points are a scope's close, a fiber's driver and the wrapper of a foreign call. They turn the engine's stack error into the panic `stack overflow`.

## 8. Kernels

- `std/<module>.mjs` exports one function per `@external(js, "./<module>.mjs", "<name>")`, with the declared parameters in order, represented as in section 3. Values shared by modules, such as lists and `Option`, come from `runtime-js/`.
- Results, error texts and panics are native's, to the byte. The tests are std's `test` blocks, the UI tests and the examples, with one set of goldens.
- A kernel changes nothing the caller can see before it can no longer fail, because a stack overflow may strike inside it (D-2277).
