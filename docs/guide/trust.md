# What a verified build guarantees, and what it trusts

`cheby verify` proves that the functions of the modules you name keep their contracts, and a build then leaves out the checks it proved. This page says what you may conclude from that, and everything that the conclusion rests on. The rules are in the spec, [§13.14](../spec/13-tooling.md#1314-verification).

## What is guaranteed

Take a package for which `cheby verify` reports 0 disproved and 0 not proved, and a run of the program in which everything listed under "What a proof trusts" is as it should be. Then, in each function of a module that `[verify]` names:

- No `assert` and no `let assert` fails, and no `panic` or `todo` is reached.
- No integer is divided by zero, no shift is out of range, and no `==` reaches a function value or a handle.
- Each call by name, and each operator that a function of a type implements, meets the function's `requires` clauses and the refined aliases of its parameters. Where a function with a `requires` clause is used as a value, the clause holds for every argument that the value can get.
- Each result meets the function's `ensures` clauses, and each value that is built meets its type's invariant.
- At the strict level no integer operation overflows on the target that `[verify]` names.

A proof is about the calls that return. That a function returns at all is proved only where the page says so below.

A contract says what you wrote, not what you meant. A clause that is too weak is proved as easily as a good one, and the verified function may still do the wrong thing. `cheby verify --mutate` looks for such clauses: it changes the bodies of the proved functions in small ways, one at a time, and reports each change that is still proved. That none is reported shows that the contracts find those changes, up to 64 for each function, and not that they say all you mean. It names the functions that it did not change because their contracts promise nothing of the result.

## What is not proved at all

- **Termination.** A recursive function without a `decreases` clause may run for ever, and its `ensures` clause is proved all the same. A function with a `decreases` clause, or one that a contract, an invariant or a refined alias calls, is shown to end its own recursion: the calls that it and the functions recursive with it make of each other. The same holds of a local function that a contract reaches. That does not show that every function it calls ends, nor what it calls through a bound, a `dyn` value or a function value that it is given.
- **Memory and time.** A program can overflow the stack, run out of memory or be too slow.
- **Fibers.** Nothing is proved about deadlocks, joined fibers, scopes or the order in which fibers run.
- **Foreign functions.** Nothing is proved about what an `@external` function does, nor about a panic it causes.
- **Integer overflow at the first level.** There an `Int` is a number without bounds. A proved function can still panic with `integer overflow`. A clause that a build leaves out holds of these numbers, so the build may go on where computing the clause would have passed the end of `Int`. For the sized integers, such as `U8`, a clause is proved to stay in range at both levels.
- **Modules that `[verify]` does not name,** and the functions of dependencies.
- **Some pairs of a type and an interface.** Where verified code uses a type for a bound or makes a `dyn` value of it, the run proves that the type's functions keep the interface's contract, for every argument and every caller. The pairs of `std`'s own types are not among them: they were proved with the toolchain. Where it cannot state that, as for an interface that wraps function values, the pair keeps its checks and the report names it. No run looks at the pairs that only code outside the verified modules uses. A verified function takes the contract of an interface for granted after a call through a bound, since the pair is proved or the build checks it. A clause that calls a function of the interface itself, as a law does, says nothing at such a call, and nor does anything after a tail call or in a condition.

## What a build leaves out

A build leaves out only the checks of `requires` and `ensures` clauses, invariants and refined aliases that have a line in `cheby.proofs` whose hash matches the code. The line of a pair of a type and an interface stands for all that the pair's functions promise. A build keeps every other check: each `assert` and `let assert`, division by zero, integer overflow, and each contract that is not proved. So when a proof is wrong, a program goes on with a value that breaks a contract, where it should have stopped. The checks that remain still run.

Some checks stay although they are proved:

- the `requires` clauses that a function used as a value or an interpolated string checks, and those that an interface states, since code that nothing proved may make the call. What a type's own function requires beyond them is not checked through a proved pair, since the proof shows that the interface's clauses imply it,
- the wrapper of a function value that takes functions with refined parameters in turn,
- a check whose condition may panic in a function that is not verified. A broken `ensures` clause of such a function is a panic too, so a condition that calls one with such a clause keeps its check. The report names those functions.

## What a proof trusts

### The code of the prover

- **The encoding.** `cheby verify` translates each function into questions for a solver. An error in the translation can prove what is false, and nothing proves the translation. Tests hold it: programs with false contracts, which must be refused, each next to a true one. When such an error is fixed and changes what a proof means, the encoding gets a new version, and every older line stops holding. The solver is also asked a second form of each question, in which "every element of the list" is written out for the elements that matter. That form is part of the encoding: the laws of lists it uses stand in the [decision log](../decisions/LOG.md) (D-3085), and a test states them for lists with known values, which they must not contradict.
- **One value too many.** For a type that holds a list of itself, such as a tree, the solver has a value that no program can build. A proof covers it like any other value, or knows that a run does not have it. That it leads to no false proof is an argument in the [decision log](../decisions/LOG.md) (D-3030, D-3031) and a set of tests, not a proof.
- **The models of the standard library.** The prover knows many functions of `std` by a description written by hand. Each has a test that compares it with what the function returns on native and on JavaScript, for chosen arguments and not for all.
- **One order for equal maps.** A proof takes two equal maps, or two equal sets, to give their entries in the same order. The order depends on a seed of the process, so this holds within a run. It does not hold between a map made inside a case of a property test, which has a seed of its own, and one from outside the case, such as a constant. Nor does it hold for two keys whose 64-bit hashes are equal. A constant whose value depends on the order is unknown to a proof, because the compiler computed it with another seed.
- **The contracts of the rest of the standard library.** A function without a model is assumed to keep its contract, and the report names it when a proof used the contract. At the strict level its arithmetic is assumed not to overflow, and the report names it for that too.

### The solver

The proofs are found by Z3, at one pinned version. An error in Z3 can prove what is false, and its answers are not checked by another program. `cheby` fetches Z3 from the releases of Cheby and compares its SHA-256 sum with one inside the `cheby` binary before it runs. If you set `CHEBY_Z3`, your file is used and no sum is compared, only the version that it gives.

### The compiler and the machine

The proof is about the source, as the type checker understood it. Nothing proves that the compiler, its runtime, the kernels of the standard library, Cranelift, the linker or the JavaScript host carry out what the source says. Tests hold them, among them one set of programs that must print the same on every target. The operating system and the hardware are trusted too.

### Code that is not verified

- **Assumed contracts.** A function outside the verified modules is assumed to keep its `ensures` clauses, whether it is yours, a dependency's or foreign. The report lists each such contract that a proof used: `assumed the contracts of …`. A verified function whose body an `@external` replaces on one target is on the list with that target, since foreign code runs there in place of the body that was proved. A build checks them when such a function returns, so a broken one is a panic and not a wrong proof. Three cases have no check. One is a function that returns through a tail call to another. One is a function that calls itself, in tail position or as the last part of the value that it builds: a build checks the clauses for the outermost call alone. A proof that may rest on such a clause, that of the function itself among them, leaves nothing out until the clause is proved. The last is a call that a check makes inside another check. A proof never takes the clause for granted where that matters: in a `requires`, `ensures` or `decreases` clause, an invariant or the condition of a refined alias, a promise counts only when it is proved, together with those of everything the call reaches. In a body it counts, because what the body returns inside a check of a check decides that check and nothing else. The same holds of a function that returns a function value and promises what that value calls its arguments with, as `fn(fn(Natural) -> Int) -> Int` does.
- **Assumed contracts that contradict each other.** From two promises that cannot both be kept, everything follows, and a proof after such a call would say nothing. `cheby verify` looks at each call in a verified function: where the solver shows that what the callee or the interface promises cannot hold, the call is an error and the function gets no line. The error is E0093 when no arguments let the callee keep its promise, and E0091 when only those of this call do not, so that the call cannot return. Where the solver cannot tell, the report says so: `not known whether the contracts of … can hold`. A promise that is wrong but possible is not found this way. A build checks such a promise as any other assumed one.
- **Callers that are not verified.** A verified function's proof takes its `requires` clauses as given. A build checks them at each call that is not proved, in every module and package: a call by name, an operator, a call through a function value or an interface, and an interpolated string. There are two exceptions, and neither lets code go on with a broken clause. A call that a check makes inside another check is not checked. Its result decides only that check, and a proof knows nothing of a function's result outside its `requires` clauses. The functions of `std` check no clause of their own as an operator or through an interface, where they panic on their own. What an interface requires, as `io::Source` does, is checked there too.
- **Foreign functions.** A foreign function that changes a value it was given, or returns one that is not of its declared type, breaks what every proof takes for granted. The types of its results are declared and not proved.

### Proof files

- **Your own.** A line of `cheby.proofs` is a place and a hash of what its proof rests on. The hash shows that the code is the code the line was written for. It does not show that a proof was found: anyone who can write the file can compute the hash. Run `cheby verify --check` in CI. It proves everything again, reads no earlier answer, and fails when the file would change.
- **Those of dependencies.** A build reads the `cheby.proofs` of each dependency and leaves out what it lists. Nothing in your build proves those lines again. A line can only leave out checks of the dependency's own code, so a wrong one does no more than a change of its source, which you trust already. The line of a pair counts in your code when the dependency declares both the type and the interface. When it declares only one of them, the line counts in its own modules and your code keeps the checks.
- **That of the standard library.** `std` has a proof file too, which is inside the `cheby` binary and holds in every build, whether you use `cheby verify` or not. It says that types such as `Int`, `String` and `List` keep the law of `ops::Compare`, and that a block of a `file::File` has the size that `io::Source` promises. The project proves it again in CI, and no run of yours does, not even with `--check`. A wrong line would let a `compare` of `std` break its law without a panic. The sizes of blocks rest on contracts of foreign functions, which are assumed.
- **The cache.** A run of `cheby verify` without `--check` may reuse the answers that earlier runs left in the build cache. Only `--check` rests on none.

## What the report tells you

`cheby verify` prints an error for each check that is not proved, and then a summary on standard output:

| Line                                                                | What it means                                                                                              |
| ------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `verify … at the first level: 12 proved, 0 disproved, 0 not proved` | the modules, the level and the count; "not proved" does not say that the code is wrong                     |
| `assumed the contracts of …`                                        | functions that nothing proved, on every target or on the one named, whose contracts a proof used           |
| `not known whether the contracts of … can hold`                     | contracts that the solver could not show to be possible; if one is not, the proofs that use it say nothing |
| `assumed that no arithmetic overflows in …`                         | strict level only: functions of `std` whose overflow the prover does not know                              |
| `left in the builds each check whose condition may panic in …`      | functions that keep a proved check in every build                                                          |
| `left in the builds the checks of … as …: …`                        | a type and an interface whose pair no proof covers, and why                                                |
| `relied on the proofs of the standard library for …`                | types of `std` whose pairs with an interface came proved with the toolchain                                |

At the strict level, "0 not proved" with neither of the two `assumed` lines nor the `not known` line is the most that `cheby verify` can say. The solver, the encoding, the models and the compiler are never listed, since every proof rests on them.
