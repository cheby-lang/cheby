# 9. Memory model

All Cheby values are immutable (D-004). Memory is managed by precise reference counting in the style of Perceus, not by a tracing garbage collector (D-005, ADR-0003). This chapter defines what programs can observe about memory management, and what implementations must guarantee.

## 9.1 Values and sharing

A value is never modified after it is created, so sharing a value is never observable. Two bindings that refer to the same value behave exactly as if each had its own copy. Persistent data structures (`List`, `Map`, `Set`) share structure between versions (D-004, D-039).

Because data is immutable, there is no way to build a reference cycle out of ordinary values: a value can only refer to values that existed before it. Cycles can only arise through runtime objects ([§9.6](#96-reference-cycles)).

Identity is not observable. There is no pointer equality, and `==` is always structural ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)). For this reason functions and handles cannot be compared or hashed, and they debug-print as placeholders (D-233).

## 9.2 Reference counting

On native targets, every heap value carries a reference count (D-005):

- The compiler inserts increments and decrements precisely, so that a value is freed as soon as the last reference to it is gone, not at the end of a scope.
- Borrowing is inferred by the compiler, which removes increment/decrement pairs where it can prove they are unnecessary. There are no user annotations for ownership or borrowing (D-072). Borrowing is inferred over the units of a build that [§13.12.2](13-tooling.md#13122-units-of-compilation) names (D-779, D-968). A `pub` function, and so every call across a package boundary, uses a fixed owned convention, so editing a function body never changes how other packages call it (D-250, D-812). Inside a package, a package-visible function may be borrowed (D-787). Editing its body can then change how the package's other modules call it, and those modules are recompiled with it ([§13.12.3](13-tooling.md#13123-interface-artifacts-and-recompilation)) (D-812).
- Small integers and other immediate values are not heap-allocated and are not counted (D-021).

What is heap-allocated, and when counts change, is an implementation detail. The only observable guarantees are:

1. Memory held only by unreachable values is released promptly, without pauses for collection.
2. Handle drop functions run deterministically when the last reference goes away ([§9.5](#95-handles-and-drop-functions)).
3. A binding stops holding its value right after its last use, on every target (D-205, ADR-0036). A binding that one branch of a `case` uses and another does not is released at the start of the branch that does not use it. It is never held until the end of its scope. The same applies to parameters, pattern bindings, `use` binders and values captured by closures, which are released when the closure itself is.

Guarantee 3 covers the elements of a list in two cases. When a list that a pattern matches dies at the match, because it is the subject at its last use or is held only by such a value, the list that a spread binds, such as the `rest` of `[first, ..rest]` or of `[..rest, _, last]`, does not hold the elements the pattern cuts that no other list holds (D-893, D-908). A cut element that the pattern binds to a name is released at that name's last use, and any other at the match. The same holds for `list::slice`, `list::take` and `list::drop` when the call is the list's last use (D-894). An element that another list shares is not released by the cut, and lives until the last list holding it dies, which may be the slice itself. A spread of a list that is used again, and a slice made by one of those functions from a list that is used again, may keep the elements they cut alive for as long as the slice lives (D-893, D-894).

Guarantee 3 is what makes channel closing predictable ([§10.5.3](10-concurrency.md#1053-closing)): a fiber that passes its last use of a `Sender` closes the channel at that point, even if it keeps running. An implementation must not extend a handle's lifetime past its last use, even to save a reference-count operation, except for an element that a list slice keeps, as the previous paragraph allows (D-893, D-894). A program that needs a handle kept alive must use it again later. `let _ = x`, where `x` names a binding, is such a use: the binding is released at that statement if it is its last use (D-736).

_Example:_ `rx` is dropped at the start of the `0` branch, which closes the channel before `found` is returned.

```cheby
fn take(rx: Receiver<Int>, remaining: Int, found: List<Int>) -> List<Int> {
  case remaining {
    0 => found // rx is released here
    _ => {
      let assert Ok(n) = channel::receive(rx)
      take(rx, remaining - 1, [..found, n])
    }
  }
}
```

## 9.3 Reuse

When the compiler can prove that a value is uniquely referenced at the point where a new value of the same size is built from it, it may reuse the old memory in place ("functional but in-place") (D-005, D-017). Typical cases:

- a record update `T { ..base, field: v }` where `base` is not used afterwards, at every level of a field path such as `T { ..base, inner.field: v }` (D-1642),
- inserting into a `List`, `Map` or `Set` that is not used afterwards,
- appending to a `Bytes` value that is not used afterwards (D-316),
- pattern-matching a value and constructing a new value of the same shape in the same arm.

Reuse is an optimization. It never changes a program's result, because the old value is unreachable when it is reused. Implementations should reuse wherever they can, because Cheby has no mutable escape hatch and relies on reuse for performance (D-017, ADR-0007).

A kernel, a standard-library function implemented in the runtime such as `list::push`, `map::insert` or `bytes::append`, may update an argument in place when nothing else refers to it at run time, and builds a new value otherwise (D-525).

_Example:_ when `counts` is not used afterwards, this updates the map in place.

```cheby
let updated = map::insert(counts, word, n + 1)
```

A shared value ([§9.4](#94-sharing-across-threads)) is never reused (D-716). Reuse, and the optimizations that go with it, such as fusing count operations and releasing a value whose constructor is known while keeping the fields still in use, must not move the release of a value that may hold a handle past the point that guarantee 3 of [§9.2](#92-reference-counting) fixes (D-205, D-716).

_Note:_ the reference implementation reuses the memory of a released value only for a new value of the same size, and only when a read of the old value's fields pins its constructor. A field that every variant of a type with several variants has, read with `x.name` ([§5.11.3](05-expressions.md#5113-field-access)) (D-071), pins no constructor, so it proves nothing about the layout. A static object, such as a constant's value, is never reused (D-838, D-839). A parameter whose memory would be reused is kept owned, never borrowed (D-841). Under Perceus counting it also cancels an increment that meets a decrement of the same value, releases a value whose constructor is known while keeping the fields still in use, and does not count a constant's value at all (D-850). Under every counting mode, it reads a record's remaining fields before a call that consumes one of its fields, when the record's type cannot hold a handle, so the record is released there and the field can be updated in place (D-911). Debug builds check that between a counted value's last use and each release of it, only count operations run, for every counted value, not only those that may hold a handle (D-851).

Implementations provide a compiler flag that reports where reuse did or did not happen, for performance tuning (D-170). The flag and its output are tooling, outside this specification. The reference toolchain's flag is `--reuse-report` ([§13.1](13-tooling.md#131-the-cheby-command)) (D-717).

## 9.4 Sharing across threads

Fibers run in parallel on several OS threads (D-012). To keep reference counting cheap, a value is either **local** to one fiber or **shared** (D-072, ADR-0024):

- A value becomes shared, together with everything it reaches, when it is sent on a channel, captured by a spawned fiber, returned by a fiber, whose result other fibers read with `join`, or stored in a global such as a constant (D-674). The body of a scope and the function of a timeout run on the calling fiber, so what they capture and return is not marked ([§10.3](10-concurrency.md#103-scopes)) (D-665, D-674).
- Local values use plain, non-atomic count operations. Shared values use atomic ones.
- A shared value is never reused in place, since other threads may still see it ([§9.3](#93-reuse)).

Marking is automatic and invisible to programs, except for its cost: marking a large structure as shared traverses it once (ADR-0024).

_Note:_ the reference implementation also marks the values bound at the REPL prompt, which detached fibers of later entries may reach ([§13.5.4](13-tooling.md#1354-fibers-in-the-repl)). A shared value stays shared, even when only one fiber can reach it again (D-705).

## 9.5 Handles and drop functions

Some runtime and FFI types are **handles**: channel `Sender` and `Receiver` values, `Fiber`, `Scope` and `Selector` values ([chapter 10](10-concurrency.md)), files (`file::File`), sockets (`net::Listener` and `net::Connection`), children and their pipes (`process::Child`, `process::Reader` and `process::Writer`), and external types declared with a drop function ([§12.5.3](12-targets-and-ffi.md#1253-external-types)) (D-101). The handles of the concurrency modules are external types of `std::channel`, `std::fiber` and `std::selector`, with drop functions (D-647). The handles of files and sockets are external types of `std::file` and `std::net` in the same way: a `File`'s drop function closes the file, and a socket's closes the socket without waiting (D-982). The handles of children and their pipes are external types of `std::process`: a `Child`'s drop function sends SIGKILL to a child still running and hands it to a process-wide reaper, and a pipe's closes its descriptor, and neither waits (D-1919). A captured context, `context::Context`, is an external type of `std::context`, and its drop function releases the values it holds ([§10.11](10-concurrency.md#1011-context-values), D-1566). A hash in progress, `digest::Hasher`, is an external type of `std::digest`, and its drop function frees the hash's state (D-2133). A `seq::Seq` that remembers its elements holds such a handle for each, which no program can name, and its drop function releases the element and the rest of the sequence (D-3280, D-3285).

- A handle type may have a **drop function**. It runs exactly once, when the last reference to the handle goes away (D-101).
- Drop functions run deterministically on every target, including JS ([§9.8](#98-memory-on-the-js-target)) (D-100, ADR-0028).
- Drop functions also run when a fiber unwinds because of a panic or cancellation ([§11.3](11-errors-and-panics.md#113-unwinding)).
- User-defined ADTs never have drop functions (D-101). A user type that contains a handle releases it when the user value itself is released.
- Handles have no structural equality or hash: `==` and hashing panic when they reach one, and a handle debug-prints as a placeholder such as `<Sender>` ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-233).

- A drop function runs on the fiber that released the last reference to the handle (D-171). The exception is a handle of the standard library that a package's `@blocking` foreign function releases away from its fiber's own thread: its drop function runs at once on the thread that acts for the calling fiber, with no fiber current ([§12.7](12-targets-and-ffi.md#127-blocking-foreign-calls)) (D-1311).
- A panic inside a drop function aborts the whole process, because there is no sensible place to report it and continuing would silently leak the resource (D-171). For the same reason, a `cheby.h` function that cannot allocate while a drop function runs ends the process with the fatal runtime error `out of memory in a drop function`, instead of the `out of memory` panic it raises elsewhere ([§11.8.2](11-errors-and-panics.md#1182-out-of-memory), [§12.5.1](12-targets-and-ffi.md#1251-native-abi)) (D-946).

Channels close when their last `Sender` or last `Receiver` is dropped ([§10.5](10-concurrency.md#105-channels)).

The native drop function of a user external type is a C function `void f(void *handle)` ([§12.5.3](12-targets-and-ffi.md#1253-external-types)). Its contract is weaker than that of the standard library's drop functions, because C code cannot be checked (D-949):

- It is called once, on the fiber that released the last reference, while that fiber runs or unwinds, and never with a NULL handle. A release by a `@blocking` function is its calling fiber's, and on the pool's thread the drop function runs when the call returns ([§12.7](12-targets-and-ffi.md#127-blocking-foreign-calls)) (D-1307). That holds also when a handle of the standard library releases the value (D-1311).
- It may release Cheby values with `cheby_ffi_drop`, build values with `cheby.h`, and write with `cheby_ffi_write_stdout` and `cheby_ffi_write_stderr` ([§12.5.1](12-targets-and-ffi.md#1251-native-abi)).
- It should return quickly, like every foreign call without `@blocking` ([§12.7](12-targets-and-ffi.md#127-blocking-foreign-calls)). If it blocks, it blocks its thread. A drop function cannot be `@blocking`.
- It is not called for the handles that detached fibers still hold when the program ends ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-710), nor for the handles that a `@blocking` call left to its fiber, when the call is abandoned or the fiber is being stopped as the program ends ([§12.7](12-targets-and-ffi.md#127-blocking-foreign-calls)) (D-710, D-1307).

_Note:_ the drop functions of the standard library's handles never block, suspend, panic or run Cheby code ([§10.5](10-concurrency.md#105-channels)) (D-672, D-703), and they do not depend on a current fiber (D-1311). The reference implementation runs them from M2, and the drop functions of user external types from M3 (D-703, D-949). While a drop function runs, a `cheby_ffi_drop` that releases another handle queues its release behind the running one instead of starting a nested release, so a chain of handles that each hold the next does not grow the stack (D-949).

## 9.6 Reference cycles

Mutable runtime objects, such as channels and fibers, can form reference cycles. Reference counting cannot free such cycles (D-029, ADR-0014).

- In v1, memory reachable only through such cycles leaks. Implementations must document this (D-029).
- In debug builds, the runtime should report leaked runtime objects at program exit (D-029).
- A cycle collector limited to runtime objects may be added later without changing the language (D-029).

A cycle runs through a runtime object that holds other values (D-2658):

- A channel holds the values in its buffer. A channel whose buffer holds one of its own `Receiver`s, directly or inside another value, is a cycle. A buffer that holds one of the channel's own `Sender`s is a cycle only while a `Receiver` exists, since the buffer is released with the last `Receiver` ([§10.5.3](10-concurrency.md#1053-closing)) (D-670).
- A fiber holds its result while a `Fiber` value for it exists ([§10.3](10-concurrency.md#103-scopes)), so a fiber whose result holds its own `Fiber` is a cycle (D-670).
- A selector holds its receivers and mapping functions, and a captured context holds its values ([§10.6](10-concurrency.md#106-selectors), [§10.11](10-concurrency.md#1011-context-values)).
- A lazy sequence that remembers its elements holds each one it has computed. One whose element holds the same sequence, which the element's computation can only have received from a channel, is a cycle (D-3280).

Ordinary values and closures can sit anywhere on a cycle, as a closure that captures a `Sender` and is sent on that `Sender`'s channel does.

A fiber that waits for ever also keeps what it holds until the program ends, on every target. This is not a cycle, and nothing reports it while another fiber can still act ([§10.4](10-concurrency.md#104-detached-fibers)) (D-029, D-724). Structured concurrency ([§10.3](10-concurrency.md#103-scopes)) prevents the most common case, fibers that are never joined (D-040): what is left is detached fibers, and fibers that wait for a channel nobody will use again.

On the JS target, the garbage collector frees the memory of a cycle. The handles on it are still counted there ([§9.8](#98-memory-on-the-js-target)), so their drop functions never run and a channel on it never closes (D-100, D-2658).

_Note:_ in the reference implementation, only a toolchain built with debug assertions, and the executables that it builds, check for leaks, in both profiles. The toolchain of the release archives is built without them and checks nothing (D-458, D-926, D-2658). When `main` returns with status `0` or `1`, or the root fiber panics, the check finds the objects still live and prints `error: leak check failed: N objects are still live at exit`, and the program exits with status `102` ([§10.10](10-concurrency.md#1010-program-entry-and-exit)) (D-458, D-710). A second line names the leaked runtime objects by kind, as in `note: leaked 1 <Receiver>, and 1 object of other kinds`. It counts `<Sender>`, `<Receiver>`, `<Fiber>`, `<Scope>`, `<Selector>`, `<File>`, `<Listener>`, `<Connection>`, `<Context>`, `<Child>`, `<Reader>`, `<Writer>` and `<Hasher>` in that order, then the other leaked objects if there are any, and it is printed only when a runtime object leaked (D-711, D-784, D-1208, D-1583, D-1919, D-2133). `cheby test` checks each test after its teardown and fails a test that leaks, with the same two lines (D-833). The REPL does not check (D-458). The check is skipped and counted when a fiber could not be stopped because it was blocked in input or output, or when the system refused a request for memory (D-710, D-771). A fiber that waits for ever is stopped before the check, so it leaves no leak to report (D-710).

## 9.7 Constants

The values of module constants are computed at compile time ([§4.5](04-declarations.md#45-constants)) and stored in the program image (D-090). They are shared by all fibers, are never reference counted, and are never freed. Reference count operations on a constant's value are no-ops.

_Note:_ the reference implementation stores each constant's result in the build cache as an image that describes values, not memory: no layout number, address or hash seed. Before `main` starts, every run installs the constants it reads from their images, fresh results included, as static objects with count 0 that leave the leak check, and executables install them the same way. A value that two constants share stays one value (D-539, D-979).

## 9.8 Memory on the JS target

On the JS target, ordinary values are managed by the JS engine's garbage collector, and no reference counts are kept for them (D-100). This is not observable, because values are immutable and identity is not observable ([§9.1](#91-values-and-sharing)).

Handles are the exception. For handle types, and for any value that may contain a handle, the JS backend emits the same increments and decrements the native backend would, so drop functions and channel closing happen at exactly the same points as on native (D-100, D-101, ADR-0028).

A handle may be stored inside a generic container whose element type is not known statically. To find such handles, values that may contain handles carry a runtime flag in the uniform representation, and the JS runtime traverses flagged values when releasing them (D-172). A list, a map or a set that holds handles owns a reference to each of them, and changing one that is shared copies it (D-2293). Values that contain only pure data are not flagged and pay nothing. A program that cannot make a handle counts nothing at all: no function that it reaches has a signature that can give one, which is an external type in a result or in what a callback gets, and for a package's function a type parameter or a `dyn` type there too (D-2311).
