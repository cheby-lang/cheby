# 8. Interfaces

Interfaces provide ad-hoc polymorphism. They are **structural**: a type satisfies an interface implicitly, by having the required functions, without any `impl` declaration (D-020, ADR-0010). Because Cheby has no methods, "having a function" means that the module declaring the type also declares a function with the right name and signature (D-061, ADR-0023).

## 8.1 Declaration

```ebnf
interface_decl = [ visibility ] "interface" UPPER [ ":" bound ] [ "{" [ NL ] [ interface_fn { NL interface_fn } ] [ NL ] "}" ] ;   (* D-427 *)
interface_fn   = { doc_comment NL } "fn" LOWER "(" [ params ] ")" [ "->" type ] [ contracts ] ;   (* doc comments: D-227; names and contracts: D-2572, D-2573 *)
bound          = interface_ref { "+" interface_ref } ;
interface_ref  = [ LOWER "::" ] UPPER ;
```

An interface lists function signatures in terms of `Self`, the type that satisfies it (D-063):

```cheby
pub interface Show {
  fn show(value: Self) -> String
}

pub interface Shape {
  fn area(shape: Self) -> Float
  fn scale(shape: Self, factor: Float) -> Self
    requires factor > 0.0
}
```

- Each function has a name and parameters written as a function's are, `name: type` ([§4.2](04-declarations.md#42-functions)). The form without names is a compile error. A function that satisfies the interface need not use the same names, and documentation shows the interface's (D-2572).
- A function may carry `requires` and `ensures` clauses ([§4.2.2](04-declarations.md#422-contracts)), but no `decreases` clause. They follow the rules of a function's clauses (D-2573, D-2574), and are checked where the interface is declared: a name in a clause must be visible wherever the interface is, and an `ensures` clause on a function that returns `Never` is an error. The clauses are part of the interface, so changing one changes the interface's hash, and `cheby doc` and hovers show them under the function (D-2861). In a clause, a call of the interface's own functions on `Self`, such as `Compare::compare(b, a)`, reaches the function of the type that satisfies the interface ([§8.5](#85-calling-interface-functions)). Where that function can reach a foreign function that a constant may not use ([§11.9](11-errors-and-panics.md#119-contracts)), the clause is left out of the checks for that type, and `cheby verify` reports the pair as unchecked (D-2574). A clause counts as reaching one through the type when it calls through `Self`'s function package, passes it on or converts a `Self` value to `dyn`, and the type's functions in that package can reach one, directly or through a package they are given. A package given for a bound of the enclosing function, or carried by a `dyn` value, is not known where the type meets the interface, and counts as reaching one (D-2864).
- A missing return type means `Nil` (D-083).
- `Self` may appear anywhere in parameter and return types, including nested (`List<Self>`, `fn(Self) -> Bool`), subject to the `dyn` restriction in [§8.6](#86-dyn-values). Outside an interface declaration, `Self` is not a type, and writing it is a compile error (D-462).
- Every function must mention `Self` in at least one parameter, so that the satisfying type can be found from the arguments. A function with `Self` only in its return type, such as `fn default() -> Self` or `fn from_json(json: json::Value) -> Result<Self, E>`, is a compile error in v1 (D-209, ADR-0037). Constructing values of an unknown type is done with ordinary values instead, such as a decoder value (`std::json`).
- Each function may have `///` doc comments (D-227).
- Function names must be distinct within the interface, including functions inherited by embedding ([§8.3](#83-embedding)). An own function with the name of an inherited one is an error even when the two signatures are identical (D-505).
- There are no default implementations (D-117).
- Interfaces have no type parameters, and interface functions are not generic: an interface function has no type parameter list of its own, and `interface Into<T> { fn into(value: Self) -> T }` is a compile error (D-165).
- An interface may have no functions, written `interface Any` or `interface Any {}`. Such an interface is satisfied by every type, including tuples and function types, and `dyn` of it is a universal box that can hold any value, except that a type parameter in the value's type needs a bound ([§8.6.1](#861-type-descriptors)) (D-166, D-237). The requirement that every function mention `Self` is vacuously met.

An interface's visibility (package-visible by default, `pub` or `priv`) controls where it can be named, in bounds and in `dyn`, like any other item ([§7.3](07-modules-and-packages.md#73-visibility)) (D-162).

## 8.2 Satisfaction

A type `T` **satisfies** an interface `I` when, for every function `fn f(P1, …, Pn) -> R` of `I`, the module `M` in which `T` is declared has a function named `f` whose signature equals the interface signature with `Self` replaced by `T` (D-020, D-061).

- **The type's own module.** Only functions in the module that declares `T` count (D-061). A function in any other module, even with the right signature, does not make `T` satisfy `I`. To make a foreign type satisfy a new interface, wrap it in a new type (ADR-0023). For this rule, the entries of a REPL session count as one module, so a function entered after a type at the prompt can make it satisfy an interface ([§13.5.2](13-tooling.md#1352-redefinition)) (D-610).
- **Visibility.** A function of `M` counts toward `I` only if it is at least as visible as `T` itself, and a function that counts does so everywhere `T` is visible (D-164, ADR-0034):
  - for a `pub` type, only `pub` functions count,
  - for a package-visible type, package-visible and `pub` functions count,
  - for a `priv` type, every function of `M` counts, including `priv` ones.

  Whether `T` satisfies `I` therefore has one answer wherever `T` can be named, independent of the module or package doing the check. A function that is less visible than its type is simply ignored for satisfaction. It can still be called directly where it is visible.

- **Aliases.** For a type alias, the aliased type's module counts ([§4.4](04-declarations.md#44-type-aliases)).
- **Refined aliases.** A refined alias is the type it stands for, so it changes nothing here: a function that takes `Int` satisfies an interface function that takes `Port`, where `type Port = Int where p => p > 0 && p < 65_536`. A call through the interface checks the alias instead ([§8.5](#85-calling-interface-functions)) (D-2526).
- **Contracts.** Clauses are no part of the comparison, so a function with `requires` clauses, or with refined aliases among its parameter types, satisfies an interface function that asks for less. A call through the interface checks them too ([§8.5](#85-calling-interface-functions)) (D-2952).
- **Built-in types** are treated as declared in their standard-library module: `Int` in `std::int`, `Float` in `std::float`, `String` in `std::string`, `List` in `std::list`, `U8` in `std::u8`, `Map` in `std::map`, and so on (D-105, D-447, D-481). A module of the standard library depends only on the modules it imports, so there a built-in type gets its functions from its home module only when the module imports it (D-447, D-489).
- **`Never`** is declared in no module and satisfies no interface, apart from empty interfaces (D-492).
- **Tuples** are not declared in any module. By a built-in rule, a tuple type satisfies `Show` when all of its element types satisfy `Show`, and `Compare` when all of its element types satisfy `Compare` (comparison is lexicographic, D-136) (D-167). Tuples satisfy no other interface, apart from empty interfaces (D-166).
- **Function types** are not declared in any module and satisfy no interface, apart from empty interfaces (D-166).
- **Key functions.** `std::context::key` and `std::context::key_without_default` never count toward an interface, whatever their signature. A key is made only by the call that is a constant's whole initializer ([§10.11](10-concurrency.md#1011-context-values)), so a type of `std::context` whose only fitting function is one of them does not satisfy the interface (D-1593).
- **Call-site functions.** A function of the standard library that carries `@std_call_site` ([§4.8](04-declarations.md#48-attributes)), as the log functions of `std::log` and `option::expect` do, never counts toward an interface, whatever its signature. The compiler passes such a function the place of its call, and a call through an interface has no place to pass (D-1630). The exception is a function whose attribute has the argument `counts`, as `bigint::div` and `bigint::rem` do: it counts like any other function, and a call through an interface runs the function itself, with no place (D-2519).
- **Gated functions.** A function of the standard library that carries `@std_capability` ([§4.8](04-declarations.md#48-attributes)), as `process::run` and `http::send` do, never counts toward an interface, whatever its signature. A call through an interface would otherwise reach the function from a package that does not name it, and so without its capability ([§7.8](07-modules-and-packages.md#78-capabilities)) (D-2504).

_Example:_ a `pub` type whose `show` is only package-visible does not satisfy `Show`, anywhere.

```cheby
// geometry/angle.cheby
pub type Angle {
  radians: Float,
}

fn show(a: Angle) -> String { // package-visible, less visible than Angle
  "{a.radians} rad"
}
```

Interpolating an `Angle`, or passing it where `T: Show` is required, is a compile error, even inside the `geometry` package. The error points at `angle::show` and suggests making it `pub` so that it is as visible as `Angle`, or reducing `Angle`'s visibility (D-164).

### 8.2.1 One type per interface per module

Function names in a module are unique and never overloaded, so a module can satisfy a given interface for only one type (D-045, ADR-0020). A module that declares two types that should both be `Show` must be split into submodules, each declaring one type and its `show`.

```cheby
// geometry/point.cheby
pub type Point {
  x: Float,
  y: Float,
}

pub fn show(p: Point) -> String {
  "({p.x}, {p.y})"
}

pub fn add(a: Point, b: Point) -> Point {
  Point { x: a.x + b.x, y: a.y + b.y }
}
```

`Point` now satisfies `Show` and `Add` ([§8.7](#87-operator-interfaces)), with no declaration saying so.

### 8.2.2 Conditional conformance

For a generic type, the module's function may have bounds on its type parameters. The type then satisfies the interface for exactly those type arguments that meet the bounds (D-064):

```cheby
// in std::list
pub fn show<T: Show>(xs: List<T>) -> String { … }
```

`List<Int>` satisfies `Show` because `Int` does. `List<fn() -> Nil>` does not, because function types do not.

The function's signature must still match the interface after substituting `Self` with the generic type applied to the function's own type parameters: `show(List<T>) -> String` matches `fn show(value: Self) -> String` with `Self = List<T>`.

Precisely, a function counts toward an interface for a type when matching its `Self` parameter one way against the type determines every type parameter of the function, and every parameter and the result then equal those the interface requires (D-504). A type parameter that this leaves undetermined makes the function not count, because nothing could supply its type or function packages. A function `show(b: Box<Int>) -> String` without type parameters makes only `Box<Int>` satisfy `Show`, not `Box<String>`.

## 8.3 Embedding

`interface I: A + B { … }` embeds the interfaces `A` and `B` (D-117). `I` requires all functions of `A`, all functions of `B`, and its own. A type satisfies `I` exactly when it satisfies `A`, `B` and `I`'s own functions.

```cheby
import std::ops::{Add, Div, Mul, Sub}

pub interface Num: Add + Sub + Mul + Div
```

If two embedded interfaces require a function with the same name, the signatures must be identical, and the requirement is counted once. The parameters' names are not part of a signature, so the two may name them differently (D-2810). Otherwise the declaration is a compile error. Each of the two keeps its own contract: a call checks the clauses of the interface that it names, also through a `dyn` value of `I` (D-3009). An interface's own function must not have the name of a function that an embedded interface requires, even with an identical signature, since an own copy adds nothing ([§8.1](#81-declaration)) (D-505). Embedding must not be cyclic.

## 8.4 Bounds

A type parameter of a top-level function may be bounded by one or more interfaces, combined with `+` (D-063, D-117):

```cheby
import std::ops::{Add, Compare}

pub fn describe_all<T: Show>(items: List<T>) -> String { … }
pub fn clamp<T: Compare>(x: T, low: T, high: T) -> T { … }
pub fn sum_and_show<T: Add + Show>(xs: List<T>, zero: T) -> String { … }
```

- A call to a bounded generic function type-checks only if every type argument satisfies its bounds. The error reports which function the type's module is missing, or which function is too little visible to count ([§8.2](#82-satisfaction)).
- Inside the function body, a bounded type parameter may be used with the interfaces' functions and with any operator sugar they provide ([§8.7](#87-operator-interfaces)) and interpolation (`Show`).
- An operator on a type parameter is provided by the first of its bounds, in written order and with what each embeds, that has a function with the operator's name and signature, whether or not it is an interface of `std::ops`. So `T: Num`, where `interface Num: ops::Add + ops::Sub`, allows `+` (D-503).
- A bound also supplies the type's descriptor for conversions to `dyn` ([§8.6](#86-dyn-values)), so a type parameter that appears in the type of a value converted to `dyn` needs a bound. An empty interface suffices (D-236).
- For the same reason, a type that mentions a type parameter without a bound cannot satisfy an interface where a function package is built for a bound, since the package carries the type's descriptor. Calling `list::compare` on a `List<Box<T>>` in a function whose `T` has no bound is therefore a compile error. An operator, interpolation or interface call applied to such a value directly needs no package and is allowed (D-502).
- Type parameters of type declarations have no bounds ([§4.3](04-declarations.md#43-type-declarations)).
- A type parameter may be bounded only in the function's type parameter list. There is no `where` clause for bounds, and the keyword `where` belongs to refined aliases ([§4.4.1](04-declarations.md#441-refined-aliases)).

## 8.5 Calling interface functions

Inside a generic function, the concrete type of a bounded parameter is not known, so its module cannot be named. Interface functions are therefore called by name **through the interface**, as `Show::show(x)`, or with a module-qualified interface name, as `shape::Shape::area(x)` (D-173).

The call is resolved from the type of the argument in the first `Self` position of the function's signature (D-173):

- for a bounded type parameter, through the bound (the dictionary passed for it, [§8.5.1](#851-implementation-informative)),
- for a concrete type, through that type's module, which must satisfy the interface ([§8.2](#82-satisfaction)),
- for a `dyn I` value, dynamically, through the functions packaged with the value ([§8.6](#86-dyn-values)).

The argument's type need not be known when the call is checked. The call is resolved at the end of the body, and its result type follows from the interface signature before that ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234).

This form adds no names to the scope (D-062), and it disambiguates bounds that require functions with the same name: with `T: A + B`, `A::f(x)` and `B::f(x)` are distinct calls. Operators ([§8.7](#87-operator-interfaces)) and `Show` interpolation remain sugar for these calls.

An interface function may also be used as a value, as in `list::map(xs, Show::show)`. The value is a function that resolves each call from the type of its `Self` argument in the same way ([§5.17](05-expressions.md#517-paths)) (D-500).

```cheby
pub fn total_area<T: Shape>(shapes: List<T>) -> Float {
  list::fold(shapes, 0.0, fn(acc, s) { acc + Shape::area(s) })
}
```

For a concrete type, the type's module function can always be called directly, for example `point::show(p)`.

A call through a bound or a `dyn` value checks the interface function's `requires` clauses and the refined aliases of its parameters before the call, with the message `precondition failed`, and its `ensures` clauses and the refined alias of its return type after the call, with the message `postcondition failed` ([§4.4.1](04-declarations.md#441-refined-aliases), [§11.9](11-errors-and-panics.md#119-contracts)) (D-2526, D-2530, D-2573). A failure is located in the interface: a failed clause at the start of its condition, and a failed refined alias at the type the interface wrote. The check is shared by every call through the package, so it knows none of them (D-2862). A function value among the arguments or in the result is wrapped where the signature writes a function type with a refined alias among its parameter types, after the check before the call and before the check after it, and a wrapper that fails is located at that function type ([§4.4.3](04-declarations.md#443-inside-data-and-function-types)) (D-2903). A tail call wraps no result, as it checks none. A function that satisfies the interface need not repeat the clauses or the aliases in its own signature ([§8.2](#82-satisfaction)). A call that resolves through a concrete type's module checks only the clauses of that module's function.

When the type's function has `requires` clauses or refined aliases of its own, a call through a bound or a `dyn` value checks those too, after the interface's. A failed clause is located at the start of its condition, and a failed alias at the type the function wrote, since the check is shared as the interface's is (D-2952). The `div` and `rem` of the standard library's numbers check none there and panic with `division by zero` on their own ([§8.7](#87-operator-interfaces)) (D-2787).

The checks are made by the entry of the function package that is built where the type meets the interface ([§8.5.1](#851-implementation-informative)), so the generic function that calls through the bound makes none itself. For a type and an interface that `cheby verify` proved to agree, a **proved pair**, the package leaves out what the proof shows: the checks of the interface's `ensures` clauses and return type, and those of the type's own function ([§13.14.2](13-tooling.md#13142-verified-modules-and-assumptions)) (D-2576, D-2577). The interface's `requires` clauses and the refined aliases of its parameters are still checked, since a caller that nothing proved may break them. Where the interface function has none, the entry is the type's function, and the call checks nothing (D-2992). The pairs of the standard library's types are proved in every build ([§13.14.7](13-tooling.md#13147-the-proof-file)) (D-3042). That of a generic type of it, such as `List<T>`, counts for the type arguments whose own pairs with the interface are proved, and the package of a tuple checks nothing when the pairs of all its elements are proved. A generic function does not know the type of its parameter `T`, so the packages of `List<T>` and `(T, Int)` that it makes check the result (D-3044). For any other pair, every call through a bound or a `dyn` value is checked, for the types of a program as for those of std, and nothing turns the check off (D-2580).

### 8.5.1 Implementation (informative)

Bounds are resolved by dictionary passing: a generic function with bounds receives, for each bound, a record of the satisfying type's functions (D-046). Each such function package also carries the type descriptor of the type it was built for, which `dyn` conversions inside the function use ([§8.6](#86-dyn-values)) (D-236). A type parameter's descriptor comes from the package of its first bound (D-499). A type parameter without bounds receives nothing. When the interface function has clauses or refined aliases, the package holds a wrapper that checks them around the type's function, and a second wrapper without the checks of the result, for tail calls ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)). A pair that `cheby verify` proved gets the type's function in both places. Where the interface function has `requires` clauses or refined parameters, both places hold the second wrapper, which checks them and then tail-calls the type's function, so a tail call through the pair takes constant stack in either case. The package of an interface that wraps function values keeps its wrappers, and so does one of a tuple or of a generic type of the standard library with an element or an argument whose pair is not proved or not known (D-2576, D-2992, D-3044). The reference implementation keeps the type's functions in a second package without checks, which each wrapper holds and gives the checks as `Self`'s package, so a clause's calls on `Self` reach the type's functions. The wrappers for tail calls follow the functions, before the packages of the embedded interfaces, and an interface without clauses or refined aliases keeps the layout without them (D-2863). In either package, a type's function with `requires` clauses is held as a function that checks them and then tail-calls it (D-2952). With the uniform representation (D-021), each generic function is compiled once. An implementation may specialize generic functions for known types as an optimization. Debug builds do not specialize across modules, and release builds may do so only within a size budget ([§13.12.5](13-tooling.md#13125-build-profiles)) (D-251).

Descriptors of generic types such as `List<T>` are built at run time from the descriptors of their type arguments. An implementation may cache or intern them. The reference implementation makes a function package or descriptor that depends on no package passed for a bound a static object, so it costs nothing at run time, and builds the others at run time (D-524).

## 8.6 dyn values

`dyn I` is a type whose values are a value of some type satisfying `I`, packaged with that type's functions for `I` and a descriptor of its type ([§8.6.1](#861-type-descriptors)) (D-046, D-063, D-236). It gives dynamic dispatch and lets values of different types share one collection:

```cheby
let shapes: List<dyn Shape> = [circle, square, triangle]
let areas = list::map(shapes, fn(s) { Shape::area(s) })
```

- `dyn I` is allowed only if every function of `I`, including embedded ones, uses `Self` only as its **first parameter**, and nowhere else: not in other parameters, not in the return type, not nested inside other types (D-117). Otherwise `dyn I` is a compile error that names the offending function.
- `dyn I` satisfies `I` itself, calling through to the packaged functions.
- `dyn I` satisfies every interface embedded in `I` and every empty interface, and no others (D-502).
- Two `dyn I` values are equal under `==` when their underlying values have the same type and are structurally equal, which is decided with type descriptors ([§8.6.1](#861-type-descriptors)) (D-033, D-236).

A value becomes a `dyn I` implicitly: a value of a type satisfying `I` is packaged with its type's functions for `I` where `dyn I` is the expected type when the value is checked, such as an annotated `let`, a function argument, a list element when the list type is expected, or a constructor field ([§3.12.5](03-types.md#3125-expected-types-and-conversions)) (D-168, D-235). There is no explicit syntax for this conversion. It applies one level only, at the value itself, and never inside another type: `List<Circle>` is never a `List<dyn Shape>`, and `fn() -> Circle` is never a `fn() -> dyn Shape`. Each conversion is packaging, O(1) in the size of the value, with no hidden traversal. Building the descriptor of a generic type such as `List<T>` from its arguments' descriptors takes time proportional to the size of the type, not of the value, and may be cached (D-237). A whole list is converted with `list::map(circles, fn(c) -> dyn Shape { c })`. Where no expected type is known, nothing converts, so `let mixed = [circle, square]` is a type mismatch. There is no conversion from `dyn I` back to the underlying type, and no downcasting in v1 (D-168).

`dyn` of an empty interface ([§8.1](#81-declaration)) is a universal box: any value can be converted to it, except that a value whose type mentions a type parameter needs a bound on that parameter ([§8.6.1](#861-type-descriptors)). Since the interface has no functions, no interface function can be called on it (D-166, D-237).

### 8.6.1 Type descriptors

Every `dyn` value carries, next to its packaged functions, a runtime **type descriptor** of its underlying value's full type, including all type arguments (D-236). Descriptors identify nominal types exactly: two declarations with the same shape, or types with the same name in different modules or packages, including different major versions of the same package ([§7.1](07-modules-and-packages.md#71-packages)), have different descriptors ([§3.11](03-types.md#311-user-defined-types-and-aliases)). An alias has the descriptor of the aliased type, and a type redefined in the REPL gets a new descriptor ([§13.5.2](13-tooling.md#1352-redefinition)) (D-043).

- Two `dyn I` values are equal under `==` when their descriptors are equal and their underlying values are structurally equal. Values of different types are never equal, even when they print the same.
- Descriptors are equal when they name the same nominal type with equal argument descriptors. They are compared by structure, never by address, so a descriptor built at run time equals a static one for the same type (D-530). A nominal type is identified by its declaration, not by its name and module path as written, so a type redefined in the REPL or a type of another major version of a package is a different type even under the same name (D-1312).
- Hashing a `dyn` value combines the hash of its descriptor with the hash of its value (D-530), so equal `dyn` values hash equally, and `dyn` values can be `Map` keys and `Set` elements. A descriptor hashes the names and module paths of its nominal types and never an address (D-1312).
- If the comparison or the hash reaches a function value or a handle inside the value, it panics, as for any other value ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-233).

```cheby
let a: dyn Show = circle
let b: dyn Show = circle
a == b        // True: same type, equal values
let c: dyn Show = list::new::<Int>()
let d: dyn Show = list::new::<String>()
c == d        // False: List<Int> and List<String> are different types
```

For a type known at the conversion, the compiler supplies the descriptor statically. When the type of the converted value mentions a type parameter `T` of the enclosing top-level function, `T`'s descriptor comes from one of `T`'s bounds ([§8.4](#84-bounds)): every function package passed for a bound carries the descriptor of the type it was built for ([§8.5.1](#851-implementation-informative)). Converting to `dyn` a value whose type mentions a type parameter without any bound is a compile error, and so is passing such a type where a bound needs a function package ([§8.4](#84-bounds)) (D-502). The diagnostic suggests adding a bound. An empty interface works as such a bound, because every type satisfies it, so adding it never breaks a caller (D-166, D-236). A value that is already a `dyn` value keeps its descriptor, so `circle` converted to `dyn Any` equals `circle` converted first to `dyn Shape` and then to `dyn Any` (D-502). Generic code can still wrap a `dyn` value in another, as `fn boxed<T: Any>(x: T) -> dyn Any` does when called with a `dyn Shape`, because the dictionary passed for the bound describes `dyn Shape`. For `==`, hashing and debug text, a `dyn` value that holds a `dyn` value counts as the inner value with the inner value's descriptor, repeatedly, so such a value compares and hashes like the direct conversion (D-604).

```cheby
interface Any

// OK: `T`'s descriptor comes from its bound
fn wrap<T: Any>(xs: List<T>) -> dyn Any {
  xs
}

// OK: the `Show` bound carries it
fn label<T: Show>(xs: List<T>) -> dyn Show {
  xs
}

// error: `T` has no bound, add one such as `T: Any`
fn wrap_bad<T>(xs: List<T>) -> dyn Any {
  xs
}
```

The check that a converted value's type satisfies `I`, and the choice of its function package and descriptor, are constraints resolved at the end of the enclosing top-level body, after numeric literals are defaulted, like operators and interface calls ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234, D-237). After `let x = 1` and `let d: dyn Show = x`, a later use of `x` as a `U8` gives `d` the descriptor of `U8` and `U8`'s `show`. If the converted value's type is still not fully known at the end, as in `let a: dyn Any = []` or `let b: dyn Any = None` with nothing fixing the element type, it is a compile error that asks for a type annotation. Only numeric literals are defaulted.

Descriptors, and therefore `==` and hashing on `dyn` values, are the same on every target: `Int`, `I64`, `F32` and `Float` have distinct descriptors on JS too, even where they share a JS representation (D-232, D-237).

Descriptors are observable only through `==` and hashing. Through them, a bound on a type parameter, even an empty interface, makes that parameter's type identity observable. This is intended: comparing an empty `xs: List<T>` with `[]: List<Int>`, both as `dyn Any`, reveals whether `T` is `Int` (D-237). Type parameters without bounds stay fully parametric, because values whose type mentions them cannot be converted to `dyn`. There is still no conversion back from `dyn`, no downcasting and no type reflection in v1 (D-168), and debug printing of a `dyn` value prints the value inside it (D-233). Only `dyn` values and function packages for bounds carry descriptors, so generic code without bounds, and code that never converts to `dyn`, pays nothing (D-236).

## 8.7 Operator interfaces

Operators on non-built-in types are overloaded through interfaces (D-034, D-047, D-118, D-2105):

| Interface | Function                                | Operators                            |
| --------- | --------------------------------------- | ------------------------------------ |
| `Add`     | `fn add(a: Self, b: Self) -> Self`      | `a + b`                              |
| `Sub`     | `fn sub(a: Self, b: Self) -> Self`      | `a - b`                              |
| `Mul`     | `fn mul(a: Self, b: Self) -> Self`      | `a * b`                              |
| `Div`     | `fn div(a: Self, b: Self) -> Self`      | `a / b`                              |
| `Rem`     | `fn rem(a: Self, b: Self) -> Self`      | `a % b`                              |
| `Neg`     | `fn neg(a: Self) -> Self`               | `-a`                                 |
| `Compare` | `fn compare(a: Self, b: Self) -> Order` | `a < b`, `a <= b`, `a > b`, `a >= b` |

`Compare` states one law as a clause: `compare(a, b)` ensures that its result is `order::reverse` of `compare(b, a)`. Its other laws, such as transitivity, need more than one call, and stay in the prose of `std::ops`. The other operator interfaces state no clause (D-2578). Every type of the standard library keeps the law, `Float` with NaN and `-0.0` included, since its order is total ([§3.14](03-types.md#314-ordering)) (D-3040). An operator on a known type calls the type's function, so it checks no law. The law is checked at a call through a bound or a `dyn` value, such as one that `list::sort` makes, unless the pair is proved, as those of std's own types are (D-2576, D-2579). The functions of std that compare values for a caller, such as `list::sort`, `list::max` and those of `std::heap`, make no tail call of `compare`, which would leave the check out (D-3041).

These interfaces live in `std::ops`, not in the prelude (D-112, D-169). Operators work without importing `std::ops`, because an operator is resolved through the operand type's module. Only naming one of these interfaces, in a bound or in `dyn`, requires the import (D-169).

Rules:

- Both operands must have the same type (D-118). `Vector * Float` is not an operator; write `vector::scale(v, 2.0)`.
- `a < b` and the other comparisons desugar to `compare` as defined in [§5.4.4](05-expressions.md#544-comparison) (D-047).
- `==` and `!=` are always built-in structural equality and cannot be overloaded (D-047). A `compare` that returns `Equal` for values that are not `==` is legal but is a program bug that sorted collections may expose.
- `&`, `|`, `^`, `<<`, `>>`, `&&`, `||` and `!` cannot be overloaded (D-118). `%` can, through `Rem` (D-2105).
- A `Never` operand converts to the other operand's type, and `Never` itself provides no operator ([§3.10](03-types.md#310-never)) (D-492).
- There are no compound assignment operators, since there is no assignment.

Built-in types satisfy the operator interfaces through their standard-library modules:

| Type                  | Interfaces                                                           |
| --------------------- | -------------------------------------------------------------------- |
| `Int`, sized integers | `Add Sub Mul Div Rem Neg Compare`                                    |
| `Float`, `F32`        | `Add Sub Mul Div Rem Neg Compare`                                    |
| `String`              | `Add Compare` (D-067)                                                |
| `Bool`                | `Compare` (D-136)                                                    |
| `List<T>`             | `Compare` when `T` satisfies `Compare` (D-136)                       |
| tuples                | `Compare` when every element type satisfies `Compare` (D-136, D-167) |

For built-in numeric types, the compiler uses the built-in operations directly ([§5.4.2](05-expressions.md#542-built-in-arithmetic)).

## 8.8 Standard interfaces

`Show` is in the prelude (D-112):

```cheby
pub interface Show {
  fn show(value: Self) -> String
}
```

`Show` produces user-facing text. It is used by string interpolation `{x}` (D-067, D-086), and a type that does not satisfy it cannot be interpolated without `:?` ([§5.3.2](05-expressions.md#532-string-interpolation)).

The built-in numeric types, `String` (whose `show` returns the string unchanged), `Bool` and `Nil` satisfy `Show`. `List`, `Option` and `Result` satisfy it conditionally on their element types (D-064), and tuples satisfy it by a built-in rule when all their element types do (D-167). Their text uses the punctuation of debug printing with each element written by its own `show`, so `["a", "b"]` shows as `[a, b]` (D-355).

`Map`, `Set` and `multimap` do not satisfy `Show`, because their iteration order changes between runs (D-093). A program picks an order itself, for example with `map::to_sorted_list`, or uses `{x:?}`, which prints them sorted ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)). The sorted and insertion-ordered collections ([§3.8](03-types.md#38-list-map-and-set)) satisfy `Show` when their element types do, and show their entries in their own order (D-344). `secret::Secret<T>` satisfies `Show` for every `T`, and its text is always `<redacted>` (D-1903).

A type's text is produced only by its `show` function. The standard library has no `to_string` functions for this, so `int::show(n)` is the way to name the text of an `Int` (D-307).

Equality, hashing and debug printing are **not** interfaces. They are built in and cannot be customized by user code (D-047). Only standard-library types may supply their own implementations (D-342). Debug printing works for all types, and equality and hashing work for all types but panic on functions and handles (D-033, D-233, [§3.13](03-types.md#313-equality-hashing-and-debug-printing)).

Other standard interfaces (for example for iteration, hashing into custom structures or serialization) are standard-library API and are specified in the standard-library spec, [`../stdlib/`](../stdlib/) (D-204). JSON encoding and decoding live in `std::json` (D-210, ADR-0038). Because of the `Self` rule of [§8.1](#81-declaration), encoding can be an interface, but decoding uses decoder values (D-209).
