# 4. Declarations

A module ([chapter 7](07-modules-and-packages.md)) is a sequence of top-level declarations, also called **items**. This chapter defines each kind of item.

```ebnf
module      = { module_doc NL } { inner_attribute NL } { import_decl NL } { item NL } ;   (* imports: §7.5, inner_attribute: §4.8; end of file ends the last line, D-426 *)
item        = { doc_comment NL } { attribute NL } item_body ;   (* doc comments before attributes, D-434 *)
item_body   = fn_decl | type_decl | alias_decl | const_decl | interface_decl | test_decl ;
```

## 4.1 General rules

### 4.1.1 Order and recursion

Top-level items may appear in any order. Any item may refer to any other item in the same module, regardless of position. Functions may be directly or mutually recursive, and types may be recursive.

Constants may refer to other constants, but the references must not form a cycle ([§4.5](#45-constants)).

### 4.1.2 Names

All top-level names in a module must be distinct within their namespace ([§7.7](07-modules-and-packages.md#77-namespaces-and-name-resolution)). Types and interfaces share the type namespace. Functions, constants and constructors share the value namespace. A type and a constructor may therefore have the same name, which is what the single-variant shorthand relies on ([§4.3.3](#433-single-variant-shorthand)) (D-111).

Names follow the case rules of [§2.3](02-lexical-structure.md#23-identifiers) (D-059):

| Item                                             | Case                   |
| ------------------------------------------------ | ---------------------- |
| functions, constants, parameters                 | `snake_case` (`LOWER`) |
| types, type parameters, constructors, interfaces | `PascalCase` (`UPPER`) |

### 4.1.3 Visibility

An item has one of three visibility levels ([§7.3](07-modules-and-packages.md#73-visibility)) (D-162):

```ebnf
visibility  = "pub" | "priv" ;   (* default: package-visible *)
```

| Prefix   | Visible to                                                      |
| -------- | --------------------------------------------------------------- |
| `priv`   | its own module only                                             |
| _(none)_ | every module of the same package (package-visible, the default) |
| `pub`    | every module of every package                                   |

Package visibility is the default, like Rust's `pub(package)`. `pub` makes an item visible to other packages, and `priv` restricts it to its own module (D-162). There are no other visibility mechanisms.

`pub` and `priv` may appear on functions, types, aliases, constants and interfaces. Tests can be neither `pub` nor `priv` ([§4.7](#47-tests)).

An item's signature must not mention a type less visible than the item itself (D-148, D-149), because code that can see the item could not name the type. So a `pub` item must not mention a type that is not `pub` (for example `pub fn make() -> Secret` where `Secret` is package-visible), and a package-visible item must not mention a `priv` type. Either is a compile error. The signature of a function is its parameter and return types and bounds, the signature of an alias is its definition, the signature of a constant is its declared type, and the signature of an interface is its embedded interfaces and its functions. Interfaces named in a signature, in bounds, `dyn` types and embeddings, count like types (D-488). An alias is transparent ([§4.4](#44-type-aliases)), so a signature that names an alias mentions the types the alias stands for, and the alias's own visibility does not matter: a `pub` function may use a `priv` alias of `Int` (D-488). A refined alias is the exception. A signature may name one only if the alias is at least as visible as the item, because the caller evaluates its condition and documentation shows it, so a `pub` function cannot take a `priv` refined alias ([§4.4.1](#441-refined-aliases)) (D-2529). The fields of a type count as its signature only where they are visible ([§4.3.4](#434-opacity-and-exposed)): a `pub exposed` type's fields must mention only `pub` types, a package-visible type's fields must not mention `priv` types, and a `pub` type without `exposed` may have fields of package-visible types, since its representation is hidden outside the package (D-198). Making such a type `exposed` later requires those field types to become `pub`.

Unused items warn according to their visibility (D-152, D-080): an unused `priv` item always warns, an unused package-visible item warns when nothing in the package uses it, and a `pub` item never warns. What counts as a use is defined in [§13.8](13-tooling.md#138-diagnostics-and-warnings) (D-516).

### 4.1.4 Doc comments

`///` comments before an item document it, and `//!` comments at the top of a file document the module (D-078). `///` comments may also document a variant or a field of a type declaration (D-211), and a function of an interface declaration (D-227). They are used by `cheby doc` and the language server ([chapter 13](13-tooling.md)). Doc comments are Markdown, and `cheby test` compiles and runs the examples in them ([§13.10.1](13-tooling.md#13101-examples-in-doc-comments)) (D-197, D-2437).

```cheby
/// Why a request failed.
pub exposed type Error {
  /// The server did not answer in time.
  TimedOut,
  /// The server answered with a status other than 2xx.
  Status {
    /// The HTTP status code.
    code: Int,
  },
}
```

## 4.2 Functions

```ebnf
fn_decl     = [ visibility ] "fn" LOWER [ type_params ] "(" [ params ] ")" [ "->" type ]
              ( [ block ] | contracts [ NL block ] ) ;   (* contracts: §4.2.2 *)
type_params = "<" type_param { "," type_param } [ "," ] ">" ;
type_param  = UPPER [ ":" bound ] ;
bound       = interface_ref { "+" interface_ref } ;
params      = param { "," param } [ "," ] ;
param       = LOWER ":" type ;
```

- Every parameter must have a type, and the return type must be written unless it is `Nil` (D-011, D-083).
- A missing `-> type` means `-> Nil` (D-083). A function declared `-> Never` must not return ([§3.10](03-types.md#310-never)).
- The body is a block ([§5.1](05-expressions.md#51-blocks-and-statements)). Its type must be the declared return type, which is its expected type ([§3.12.5](03-types.md#3125-expected-types-and-conversions)).
- A function without a body is allowed only with an `@external` attribute ([§12.5](12-targets-and-ffi.md#125-foreign-functions)).
- Parameters are bindings and follow the no-shadowing rule ([§5.2.3](05-expressions.md#523-no-shadowing)).
- Type parameters are `UPPER` names and may have interface bounds ([§8.4](08-interfaces.md#84-bounds)).
- Contract clauses may stand between the return type and the body ([§4.2.2](#422-contracts)).

Parameters of top-level functions are plain names, so signatures and generated documentation always name them. Destructure with `let` in the body. Closures and local functions may take irrefutable patterns as parameters ([§5.7](05-expressions.md#57-anonymous-functions)) (D-242).

```cheby
import std::io
import std::list
import std::ops

pub fn clamp(value: Int, low: Int, high: Int) -> Int {
  case {
    value < low => low
    value > high => high
    _ => value
  }
}

fn greet(name: String) {
  io::println("hello {name}")
}

pub fn largest<T: ops::Compare>(first: T, rest: List<T>) -> T {
  list::fold(rest, first, fn(best, x) {
    case x > best {
      True => x
      False => best
    }
  })
}
```

Local functions, declared inside a function body, are expressions and are covered in [§5.8](05-expressions.md#58-local-named-functions).

### 4.2.1 `main`

An entry point is a function named `main` with no parameters, returning either `Nil` or `Result<Nil, E>` for some `E` (D-073). Its behavior is defined in [§10.10](10-concurrency.md#1010-program-entry-and-exit).

Any module's `main` can be run by module path, for example `cheby run my_app::tools::migrate` (D-137). Every top-level function named `main`, in any module, is therefore an entry point and must have this signature. A `main` with parameters, type parameters or another return type is a compile error (D-448, D-491). `cheby run` could not choose type arguments for `main` or pass function packages for its bounds. The default entry point is the `main` of the package's root module, `src/main.cheby` ([§7.2](07-modules-and-packages.md#72-modules-and-files)) (D-137, D-142).

`main` may have any visibility, including `priv`, because `cheby run` finds it by module path (D-163). It is usually written without a visibility prefix, `fn main()`, since `pub` would export it as part of the package's API.

### 4.2.2 Contracts

A function may state a **contract**: what it requires of its arguments, and what it ensures of its result (D-2328).

```ebnf
contracts        = NL contract_clause { NL contract_clause } ;
contract_clause  = requires_clause | ensures_clause | decreases_clause ;
requires_clause  = "requires" expr [ "as" expr ] ;
ensures_clause   = "ensures" pattern "=>" expr [ "as" expr ] ;
decreases_clause = "decreases" expr ;
```

- A `requires` clause holds a condition of type `Bool` over the function's parameters. A caller must make it hold.
- An `ensures` clause holds an irrefutable pattern, which binds the value the function returns as the pattern of a `case` arm binds its subject, and a condition of type `Bool` over the parameters and the pattern's bindings (D-2329). The function must make it hold. No form names an earlier value of a parameter, since no value changes (D-017).
- The expression after `as` has type `String`. It is the message of a failed check, in place of the condition's source text ([§11.9](11-errors-and-panics.md#119-contracts)).
- A function may have any number of `requires` and `ensures` clauses. Those of each kind are checked in the order written.
- A `decreases` clause holds a measure: an expression of type `Int`, or a tuple of them compared lexicographically ([§3.14](03-types.md#314-ordering)) (D-2543). It is read only by `cheby verify` ([§13.14.4](13-tooling.md#13144-functions-in-contracts)) (D-2351). Every build type-checks it, and a measure of another type is a compile error, but no build evaluates it (D-2628).
- A top-level function, an `@external` function, a local named function ([§5.8](05-expressions.md#58-local-named-functions)) and an interface function ([§8.1](08-interfaces.md#81-declaration)) may carry clauses, though an interface function has no `decreases` clause. A closure cannot (D-2336, D-2573). A refined alias among a function's parameter and return types adds a `requires` or an `ensures` clause to it ([§4.4.2](#442-where-a-refined-alias-is-checked)) (D-2523).
- A `requires` clause sees the parameters, and an `ensures` clause also the bindings of its pattern. A contract may name only items that are visible wherever its function is, so the contract of a `pub` function names `pub` items only (D-2337). The caller evaluates a `requires` clause, and documentation shows the contract to every user. A contract names an item by a path to it, and the structure of a type, which is visible outside its package only when the type is `exposed`, by a constructor in an expression or a pattern, a field access or a record update. A type, an alias or an interface named only in an annotation inside a clause counts too. The clauses of a local function name what its body may (D-2624).
- A contract must not reach a foreign function other than those a constant may use, directly or through the functions it calls. The compiler checks this from the call graph ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2534). A message after `as` is evaluated only once its check has failed, so it may call any function (D-2839). A clause may call through its function's bounds, and a call that supplies a type whose functions reach such a foreign function is then the error (D-2781).
- A contract is type-checked in every build, and it is part of its function's signature in the module's interface ([§13.12.3](13-tooling.md#13123-interface-artifacts-and-recompilation)) (D-2340).
- An `ensures` clause on a function that returns `Never` is a compile error, and so is any clause on `main`, which nothing calls (D-2340).

Every build evaluates contracts: `cheby run`, `cheby build`, an executable, `cheby test` and the REPL, and a violated clause is a panic ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2531, ADR-0106). `cheby verify` proves them, and a build leaves out each check that it proved ([§13.14](13-tooling.md#1314-verification)) (D-2536).

```cheby
pub fn clamp(value: Int, low: Int, high: Int) -> Int
  requires low <= high
  ensures clamped => low <= clamped && clamped <= high
{
  case {
    value < low => low
    value > high => high
    _ => value
  }
}
```

Each clause starts a line of its own, so a clause never stands on the line of the signature, and after clauses the body's `{` starts a line too. This keeps a condition apart from the `{` that follows it (D-2549).

An interface function may carry `requires` and `ensures` clauses too. They and the refined aliases of its signature are checked at each call through a bound or a `dyn` value ([§8.1](08-interfaces.md#81-declaration), [§8.5](08-interfaces.md#85-calling-interface-functions)) (D-2526, D-2573).

## 4.3 Type declarations

```ebnf
type_decl   = [ "pub" [ "exposed" ] | "priv" ] "type" UPPER [ plain_params ] [ type_body [ NL invariant_clause ] ] ;   (* no body: external type, §12.5.3; invariant: §4.3.5 *)
plain_params = "<" UPPER { "," UPPER } [ "," ] ">" ;
type_body   = "{" [ NL ] variant { "," [ NL ] variant } [ "," ] [ NL ] "}"   (* variants *)
            | "{" [ NL ] field { "," [ NL ] field } [ "," ] [ NL ] "}" ;    (* single-variant shorthand *)
variant     = { doc_comment NL } variant_body ;   (* D-211 *)
variant_body = UPPER
            | UPPER "(" type { "," type } [ "," ] ")"
            | UPPER "{" [ NL ] field { "," [ NL ] field } [ "," ] [ NL ] "}" ;
field       = { doc_comment NL } LOWER ":" type ;   (* D-211 *)
```

Every user-defined data type is an algebraic data type: a set of variants, each with its own fields (D-022). There is no `struct` or `enum` keyword. A record is a type with one variant ([§4.3.3](#433-single-variant-shorthand)).

Type parameters of a type declaration have no bounds.

A type declaration without a body declares an external type, whether or not it has an `@external` attribute ([§12.5.3](12-targets-and-ffi.md#1253-external-types)) (D-491).

### 4.3.1 Variants

A variant is one of:

- a **unit variant** with no fields: `Red`, `None`,
- a **positional variant**: `Some(T)`, `Pair(A, B)`,
- a **named-field variant**: `Circle { radius: Float }`.

Field names must be distinct within a variant. The same field name may appear in several variants, and if it has the same type in all of them it can be accessed directly ([§5.11.3](05-expressions.md#5113-field-access)) (D-071).

A type declaration must have at least one variant. Variant names must be distinct within the module's value namespace.

A positional variant has at least one type, and a named-field variant at least one field. `Foo()` and `Foo {}` are compile errors that suggest the unit variant `Foo` (D-437).

```cheby
pub exposed type Shape {
  Circle { radius: Float },
  Rect { width: Float, height: Float },
  Dot,
}

pub type Tree<T> {
  Leaf,
  Node(Tree<T>, T, Tree<T>),
}
```

### 4.3.2 Constructors

Each variant introduces a **constructor** with the variant's name in the value namespace. Construction syntax is defined in [§5.11](05-expressions.md#511-constructors-and-records):

- `Red` is a value of the type.
- A positional constructor `Some` is called like a function, `Some(1)`. It can also be used as a function value, for example `list::map(xs, Some)`.
- A named-field constructor is only used with braces, `Circle { radius: 1.0 }`. It cannot be called positionally (`Circle(1.0)` is a compile error) or used as a function value (D-138). Field order is therefore never significant, and reordering fields never breaks callers.

### 4.3.3 Single-variant shorthand

A type body that starts with a field (`name: Type`) declares a type with exactly one named-field variant whose constructor has the same name as the type (D-082):

```cheby
pub type Point {
  x: Float,
  y: Float,
}

// is equivalent to

pub type Point {
  Point { x: Float, y: Float },
}
```

The type `Point` lives in the type namespace and the constructor `Point` in the value namespace, so the names do not clash (D-111).

### 4.3.4 Opacity and `exposed`

Types are opaque outside their package by default (D-035, D-048). The package is the only opacity boundary, and there is no separate module-level opacity (D-151). For a type `T` declared in module `m` of package `p`:

| Declaration                | Type name usable             | Constructors, patterns and fields usable |
| -------------------------- | ---------------------------- | ---------------------------------------- |
| `priv type T`              | in module `m` only           | in module `m` only                       |
| `type T` (package-visible) | in any module of package `p` | in any module of package `p`             |
| `pub type T`               | in any module of any package | only in modules of package `p`           |
| `pub exposed type T`       | in any module of any package | in any module of any package             |

"Constructors, patterns and fields" means constructing values with the type's constructors, matching on them in patterns, reading fields with `.field`, and record update (D-048). `priv type T` hides the type together with its constructors and fields outside its module, and a package-visible type is fully transparent inside its package (D-151). `exposed` requires `pub` (D-121, D-150), since it only matters across packages. A use of an opaque type's constructors or fields from another package is a compile error reported at the use, which is the code its author can change (D-487).

Code outside package `p` can still pass values of an opaque type around, compare them with `==`, hash them and debug-print them ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)), with the same panics on functions and handles as any other value (D-233), and use any `pub` functions the package provides.

_Rationale:_ the default lets a library change its representation without breaking users (ADR-0016). This reverses Gleam, where types are transparent unless marked `opaque`.

### 4.3.5 Invariants

A type declaration with a body may end with an **invariant**, which says what holds for every value of the type (D-2335).

```ebnf
invariant_clause = "invariant" pattern "=>" expr [ "as" expr ] ;
```

- The pattern is irrefutable and binds a value of the type. A type with several variants takes a name. The condition has type `Bool`, and the expression after `as` has type `String`, as in a contract ([§4.2.2](#422-contracts)).
- The invariant of a type that is opaque outside its package is private to the package and may use the type's constructors and fields. The invariant of an `exposed` type may name only `pub` items, as the contract of a `pub` function does (D-2337).
- An invariant is type-checked in every build (D-2340). Every build checks it at each construction of a value of the type, by a constructor or a record update, also of a value inside the updated one (D-2894), and `cheby verify` proves it there ([§11.9](11-errors-and-panics.md#119-contracts), [§13.14](13-tooling.md#1314-verification)) (D-2531). Each use of a unit constructor is a construction, so it checks the invariant too (D-2627).
- An invariant must not reach a foreign function, as a contract must not ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2534).
- A field whose type is a refined alias adds a check at each construction too ([§4.4.2](#442-where-a-refined-alias-is-checked)) (D-2523).

A value never changes (D-017), so an invariant that held when a value was built holds as long as the value lives.

```cheby
/// A time limit in whole seconds, never negative.
pub type Limit {
  Limit(Int),
}
  invariant Limit(seconds) => seconds >= 0
```

An invariant stands on the line after the type body's `}`, which `cheby fmt` indents by two spaces, as it indents a function's clauses (D-2549).

## 4.4 Type aliases

```ebnf
alias_decl  = [ visibility ] "type" UPPER [ plain_params ] "=" type [ [ NL ] refinement ] ;   (* refinement: §4.4.1 *)
```

A type alias gives another name to an existing type (D-081). The alias is transparent: it is the same type as its definition, interchangeable everywhere, and it satisfies the same interfaces. An alias may have type parameters, which must all be used in the definition. An alias must not refer to itself, directly or indirectly.

```cheby
pub type UserId = Int
pub type Table<V> = map::Map<String, V>
```

To make a distinct type, declare a single-variant type instead:

```cheby
pub type UserId {
  UserId(Int),
}
```

`exposed` is not allowed on aliases.

### 4.4.1 Refined aliases

```ebnf
refinement  = "where" pattern "=>" expr [ "as" expr ] ;
```

An alias whose definition is followed by `where` is a **refined alias**. Its condition says which values of the aliased type the alias stands for (D-2521).

```cheby
import std::list

/// A port that a server can listen on.
pub type Port = Int where p => p > 0 && p < 65_536

/// A list with at least one item.
pub type NonEmpty<T> = List<T> where items => !list::is_empty(items)

/// A port that needs no privileges.
pub type UserPort = Port where p => p >= 1024 as "a port below 1024 needs privileges"

/// A share of a whole.
pub type Fraction = Float
  where f => f >= 0.0 && f <= 1.0 as "a fraction lies between 0 and 1, both included"
```

- The pattern is irrefutable and binds a value of the aliased type. The condition has type `Bool`, and the expression after `as` has type `String`. The message replaces the condition's source text in a failed check, as in a contract ([§4.2.2](#422-contracts)) (D-2521).
- The `where` stands on the alias's line, or starts the next one ([§13.7](13-tooling.md#137-formatter)) (D-2549).
- A refined alias is transparent, as every alias is. `Port` and `Int` are one type, and a value of either fits where the other is expected. Inference has no subtyping (D-235), so a condition never changes what type-checks (D-2521). It adds checks at the places where a program writes the alias ([§4.4.2](#442-where-a-refined-alias-is-checked)), and nowhere else: a value that passes through a binding without a written type is not checked there.
- A refined alias may have type parameters, as any alias may (D-081, D-2527). They carry no bounds, so the condition can use only what holds for a value of any type, such as `list::is_empty` on a `List<T>`. A condition that needs a bound, such as `list::sort` on a `List<T>`, is a compile error, and a refined alias of a concrete type, such as `List<Int>`, states it instead (D-2679).
- A refined alias whose definition is a refined alias checks both conditions, the inner one first. So a `UserPort` is checked against the condition of `Port`, then against its own (D-2527).
- The condition may name only items that are visible wherever the alias is visible, so the condition of a `pub` alias names `pub` items only. A signature may name a refined alias only if the alias is at least as visible as the item ([§4.1.3](#413-visibility)) (D-2529). The caller evaluates the check, as it evaluates a `requires` clause, and documentation shows the condition to every user.
- The condition must not reach a foreign function, as a contract must not ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2534).
- The condition is type-checked in every build, and it is part of the alias's definition in the module's interface ([§13.12.3](13-tooling.md#13123-interface-artifacts-and-recompilation)) (D-2340, D-2528). So are the refined aliases that the definition names, directly or through other aliases, which the visibility rule above reads (D-2675).
- `main`'s signature cannot name a refined alias, since the alias would add a contract clause, which `main` cannot have ([§4.2.2](#422-contracts)) (D-2523, D-2678).

What a refined alias checks is defined by its translation into `requires` and `ensures` clauses, invariants, assertions and wrappers, which the next sections give. No rule of the type system changes (D-2528). Every build makes these checks and leaves out those that `cheby verify` proved ([§11.9](11-errors-and-panics.md#119-contracts), [§13.14](13-tooling.md#1314-verification)) (D-2531, D-2536).

### 4.4.2 Where a refined alias is checked

A refined alias is checked where a value crosses a type that the program writes (D-2523):

| The alias is written as                                                              | What it adds                                                                          |
| ------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- |
| the type of a parameter of a top-level, `@external` or local named function          | a `requires` clause of the function                                                   |
| the return type of such a function                                                   | an `ensures` clause of the function                                                   |
| the type of a field                                                                  | a check at every construction, as an invariant is checked ([§4.3.5](#435-invariants)) |
| the type annotation of a `let` ([§5.2](05-expressions.md#52-let-bindings))           | an `assert` of the bound value                                                        |
| the type of a closure's parameter ([§5.7](05-expressions.md#57-anonymous-functions)) | a check when the closure is entered                                                   |
| the declared type of a constant ([§4.5](#45-constants))                              | a check when the constant is evaluated, whose failure is a compile error              |

The functions in the first two rows are those that may carry contracts (D-2336). A closure carries none, so its parameters are checked when it is entered instead.

A refined alias in the signature of an interface function is checked at each call through the interface, through a bound or a `dyn` value: the arguments before the call and the result after it ([§8.5](08-interfaces.md#85-calling-interface-functions)) (D-2526). It does not change which types satisfy the interface ([§8.2](08-interfaces.md#82-satisfaction)).

A failed check panics with the message of the check it stands for: `precondition failed` for a parameter or a wrapper's argument, `postcondition failed` for a return type or the result of a call through an interface, `invariant failed` for a field, and `assertion failed` for a `let` or a closure's parameter. The message names the alias and its condition ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2530).

```cheby
/// A port that a server can listen on.
pub type Port = Int where p => p > 0 && p < 65_536

/// The port after `port`.
pub fn next_port(port: Port) -> Port {
  port + 1
}
```

_Example:_ `next_port(0)` panics at the call with `precondition failed: Port: p > 0 && p < 65_536`. `next_port(65_535)` computes `65_536` and panics with `postcondition failed` and the same text.

### 4.4.3 Inside data and function types

A refined alias inside another type, at one of the places of [§4.4.2](#442-where-a-refined-alias-is-checked), is checked by walking the value (D-2524): the elements of a `List` or a `Set`, the keys and values of a `Map`, the fields of a tuple, and the fields of a named type that hold its type arguments, such as the value in a `Some` or an `Ok`. So a parameter of type `List<Port>` checks every element of its argument, and a failure names the element, such as `element 3 of ports` ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2530).

The walk stops at the first value that fails (D-2720):

- It checks a `List`'s elements from the first, the fields of a tuple or of a constructor in order, and a `Map`'s key before the value at it.
- It walks a `Set` and a `Map` in their iteration order. So when several members fail, which one the message names can change between runs (D-093).
- It walks a field of a named type only when the field's declared type holds one of the type's parameters. A field whose own type is a refined alias was checked when the value was built ([§4.4.2](#442-where-a-refined-alias-is-checked)).
- A refined alias whose definition is a refined alias checks the inner one first ([§4.4.1](#441-refined-aliases)) (D-2527).

The walk runs in every build and takes time in proportion to the size of the value. It needs no stack in proportion to the value's depth, so a value of any depth is checked to its end, one of a type that grows through polymorphic recursion, such as a field `Nested<List<T>>` of `Nested<T>`, included (D-2768). A function that recurs on the tail of a `List<Port>` parameter therefore checks the rest of the list at every step, and its time grows with the square of the list's length, unless `cheby verify` proved the check ([§13.14](13-tooling.md#1314-verification)) (D-2524, D-2536).

A function value that crosses a written function type with a refined alias among its parameter types is wrapped in a closure that checks the arguments and then tail-calls the value (D-2525):

- The wrapper checks only the arguments, so a call through the value stays a tail call ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)). A refined result type is not checked by the wrapper. The result is checked where it next crosses a written type.
- A value is wrapped where [§4.4.2](#442-where-a-refined-alias-is-checked) checks a refined alias: a parameter when the function is entered, a closure's parameter when the closure is entered, the value of an annotated binding, a function's result before its `ensures` clauses, and a field when its value is built or updated (D-2820). An `@external` function wraps its parameters before the foreign call, so a call that foreign code makes checks its arguments ([§12.9](12-targets-and-ffi.md#129-callbacks-from-foreign-code)) (D-2840, D-2899). A call through a bound or a `dyn` value wraps the arguments and the result where the interface function's signature has such a function type, whatever the type's own function writes ([§8.5](08-interfaces.md#85-calling-interface-functions)) (D-2903).
- A value already wrapped for the same function type, or a wrapper around such a value, is not wrapped again. Two function types are the same when they name the same refined aliases in the same places, in any module. So a callback that a recursion passes down is checked once per call, not once per level (D-2819, D-2822).
- A failed check of an argument panics with `precondition failed` at the function type that the program wrote where the value crossed it, or for a field at the construction or update, and names the argument as `argument 1` and on for a failure inside it ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2821).
- A function with `requires` clauses, or with refined aliases among its parameter types, that is named as a value checks them at each call of the value, whether or not it crosses such a type ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2950). Where it does, the arguments are checked against the written type first.
- A crossing that `cheby verify` proved is not wrapped, unless the value may reach code that nothing proved ([§13.14.7](13-tooling.md#13147-the-proof-file)) (D-2536, D-2904). The release profile may fold a wrapper into a closure that it knows ([§13.12.5](13-tooling.md#13125-build-profiles)) (D-1770).
- A function value inside data, such as in a `List<fn(Port) -> Nil>`, is wrapped by building the data again around the wrapped values: a `List`, the values of a `Map`, a tuple and a value of a named type, such as an `Option` (D-2823, D-2840). A `Map` keeps its keys and its iteration order. Its keys and the elements of a `Set` hold no function value, since hashing one panics ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-2901). Like the walk, the building needs no stack in proportion to the value's depth (D-2902).

## 4.5 Constants

```ebnf
const_decl  = [ visibility ] "const" LOWER ":" type "=" expr ;
```

A constant is a named, immutable, module-level value. Its type must be written (D-121).

The initializer is an ordinary expression, evaluated **at compile time** (D-090):

- It may call ordinary Cheby functions, including functions from other modules and packages.
- The compiler runs it with the JIT and embeds the resulting value in the program. It is never evaluated at run time.
- If evaluation panics, it is a compile error that shows the panic.
- When the declared type is a refined alias, or holds one where [§4.4.3](#443-inside-data-and-function-types) walks a value, the value is checked when the constant is evaluated, and a failed check is a compile error in every build (D-2523, D-2524). The error shows the panic's message, `assertion failed` with the text of [§11.9](11-errors-and-panics.md#119-contracts) (D-2723).
- If evaluation reaches an IO operation, a fiber or channel operation, or an `@external` function, it is a compile error (D-090). Effects are untracked (D-016), so this is detected during evaluation, not by the type checker. The exception is the effect-free kernels of `std::list`, `std::map`, `std::set`, `std::string` and `std::bytes` (D-360), and of the numeric modules `std::int`, `std::float`, `std::f32` and the sized integer modules, so `const label: String = "{n}"` works (D-537), those of `std::bigint`, `std::digest` and `std::regex`, so a constant may hold a compiled pattern (D-2110, D-2136, D-3304), and the one kernel of `std::option`, which only panics, so a failing `option::expect` or `result::expect` in an initializer panics there as a failing `let assert` does (D-1660). The compiler runs them itself.
- Implementations must limit the time and memory that evaluation may use and report a compile error when a limit is exceeded ([§13.9](13-tooling.md#139-compile-time-evaluation)).
- A constant that exists on JS, meaning that its targets intersected with the package's targets ([§12.6](12-targets-and-ffi.md#126-target-specific-code)) contain `js`, must not hold an `Int` outside the JS safe-integer range anywhere in its value. Such a value is a compile error (D-037, D-540, ADR-0027). Constants restricted to native, such as `int::max_value`, are never checked, because they never reach JS (D-540). The initializer's own `Int` literals are not checked against that range, because it runs on the host (D-511). _Note:_ the reference implementation walks a graph of the constant's type with at most 65,536 nodes. Only a type that grows as it unfolds, through polymorphic recursion, can reach that bound, and an `Int` inside the types past it is not checked (D-619). The search for a function, a `dyn` value or a value of an external type in a constant's type has the same bound (D-2982).
- Constants may refer to other constants, but not cyclically. A cycle of constants that name each other directly in their initializers is found by the type checker, and a cycle through a function call when the constants are evaluated. Imports are acyclic, so no cycle crosses modules (D-511).
- Each constant is evaluated exactly once, and its value does not depend on the order in which constants are evaluated ([§13.9](13-tooling.md#139-compile-time-evaluation)) (D-535, D-538).

There are no comptime parameters and types are not values (D-090, D-057).

A constant's value must not contain function values (including references to top-level functions), channels, fibers or external/handle types (D-139). The handles of the concurrency modules, `Sender`, `Receiver`, `Fiber`, `Scope` and `Selector`, are external types, so this rule covers them (D-647), and so are the handles of tier 3, `file::File`, `net::Listener`, `net::Connection`, `process::Child`, `process::Reader` and `process::Writer` (D-982, D-1919), a captured context, `context::Context` (D-1566), and a hash in progress, `digest::Hasher` (D-2133). A lazy sequence, `seq::Seq`, holds functions, so it is rejected too. A constant may be computed with sequences, except with one that remembers its elements (D-3284). Baking these into a binary is either impossible or meaningless. The type checker rejects a declared type that contains them, and evaluation rejects any such value it produces. A type contains what its tuples, built-in collections and the fields of every constructor of its named types contain, transitively and with the type arguments in place, so `Option<Db>` and a record with a function field are rejected like `Db` and `fn() -> Int`. A type argument that no field uses holds no value and is not looked at (D-511). The type argument of a context key, `context::Key<T>`, is not looked at either, wherever the key's type appears in the constant's type (D-1591), so `const clock: context::Key<time::Clock>` passes the type check although a `Clock` may hold functions. Instead, evaluation rejects a key constant whose default value holds a function, a `dyn` value or a handle, and reports each such constant at its name, an alias of a key constant too ([§10.11](10-concurrency.md#1011-context-values)) (D-1578, D-1600).

In v1 a constant's value must not contain `dyn` values either, because a `dyn` value carries a function table and a type descriptor ([§8.6](08-interfaces.md#86-dyn-values)). The type checker rejects a declared type that contains `dyn`. Allowing it later breaks no program (D-237).

```cheby
pub const max_connections: Int = 1024
const primes: List<Int> = sieve(1000)
const greeting: String = "hello, " + default_name
const default_name: String = "world"
```

Constants are never reference counted at run time and may be shared by all fibers freely ([§9.7](09-memory-model.md#97-constants)).

## 4.6 Interfaces

```ebnf
interface_decl = [ visibility ] "interface" UPPER [ ":" bound ] [ "{" [ NL ] [ interface_fn { NL interface_fn } ] [ NL ] "}" ] ;   (* D-427 *)
interface_fn   = { doc_comment NL } "fn" LOWER "(" [ type { "," type } [ "," ] ] ")" [ "->" type ] ;
```

Interfaces are defined in [chapter 8](08-interfaces.md) (D-063, D-117).

## 4.7 Tests

```ebnf
test_decl   = "test" STRING block ;
```

A `test` item declares a named test (D-055):

- The name is a string literal without interpolation. Names must be distinct within a module.
- The body is a block, type-checked like a function body. It can use every item of the module, including `priv` ones (D-055, D-162).
- The body has type `Nil` or `Result<Nil, E>` for some `E` (D-140). A test passes if its body completes without panicking and, for a `Result` body, returns `Ok(Nil)`. An `Err` fails the test, so `use x <- result::try(…)` works directly in tests. Assertions use `assert` and `let assert` ([chapter 11](11-errors-and-panics.md)).
- A body of type `Never`, such as one that ends in `panic` or `todo`, counts as `Nil`, so the test is valid and fails when it runs. A body whose type nothing has determined at its end has type `Nil`. In a `Result` body, the body must determine the error type `E`, like any other type in a body (D-493).
- Tests are compiled only by `cheby test` (and the REPL and LSP). They are removed from all other builds (D-055).
- A test cannot be `pub` or `priv` and cannot be referred to by name.

```cheby
test "clamp keeps values in range" {
  assert clamp(5, 0, 10) == 5
  assert clamp(-1, 0, 10) == 0
  assert clamp(11, 0, 10) == 10
}
```

## 4.8 Attributes

```ebnf
attribute   = "@" LOWER [ "(" [ attr_arg { "," attr_arg } [ "," ] ] ")" ] ;   (* the name may be a reserved word, D-435 *)
attr_arg    = LOWER | STRING ;
```

The set of attributes is fixed, and user-defined attributes do not exist (D-200, D-057):

| Attribute                | Allowed on                                              | Meaning                               | Defined in                                                |
| ------------------------ | ------------------------------------------------------- | ------------------------------------- | --------------------------------------------------------- |
| `@external(target, …)`   | functions, types without a body                         | foreign implementation for one target | [§12.5](12-targets-and-ffi.md#125-foreign-functions)      |
| `@target(target)`        | functions, types, aliases, constants, interfaces, tests | item exists only on that target       | [§12.6](12-targets-and-ffi.md#126-target-specific-code)   |
| `@blocking`              | `@external` functions                                   | the foreign call may block            | [§12.7](12-targets-and-ffi.md#127-blocking-foreign-calls) |
| `@async`                 | functions with `@external(js, …)`                       | the JS function returns a `Promise`   | [§12.5.2](12-targets-and-ffi.md#1252-js-abi)              |
| `@deprecated("message")` | `pub` items                                             | using the item warns with the message | below                                                     |

An unknown attribute name, a malformed attribute, a duplicated attribute (other than `@external` with different targets), or an attribute in a place it is not allowed is a compile error (D-461):

- `@external` takes `native` and one symbol string, or `js` and two strings, the module and the export, none of them empty ([§12.5](12-targets-and-ffi.md#125-foreign-functions)). An item has at most one `@external` per target.
- `@target` and `@!target` take exactly one target, `native` or `js`.
- `@blocking` and `@async` take no arguments, and `@deprecated` takes one message string.
- No attribute is allowed on a variant, a record field or an interface function. A run of attributes there is one error, and the member after it is still read (D-514).
- Every attribute other than `@external` appears at most once on an item, and `@!target` at most once in a module.
- An item must exist on at least one target ([§12.6](12-targets-and-ffi.md#126-target-specific-code)) (D-513).

An attribute name binds nothing, so it is not checked against the reserved words or the naming convention of [§2.3](02-lexical-structure.md#23-identifiers) and [§2.4](02-lexical-structure.md#24-keywords). This is what lets `@async` exist although `async` is a reserved word. A name outside the table is an unknown attribute (D-435).

The standard library also uses six attributes that user code cannot write (D-482, D-692, D-1599, D-1628, D-2503):

- `@std_clamped(param, …)` on a function names one or more distinct parameters of the function, which it clamps (D-298). A negative integer literal written for one of them is a warning ([§13.8](13-tooling.md#138-diagnostics-and-warnings)) (D-303). The warning also covers a literal that a capture such as `list::take(_, -1)` moves into its closure, and it does not look through constants or other expressions (D-518).
- `@std_hooks(equal_fn, hash_fn, debug_fn)` on a type names three functions of the type's module that implement its equality, hashing and debug printing ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-342). Their shapes are `equal_fn(a: T, b: T) -> Bool`, `hash_fn(value: T) -> K` for any `K`, and `debug_fn(value: T) -> String`, where `T` is the type and no type parameter has a bound. The runtime hashes the `K` that `hash_fn` returns with the built-in structural hash, so a hook may return a canonical value such as a sorted list of entries.
- `@std_context` on an `@external` function takes no arguments. It marks a kernel that receives the running fiber's context, so it may suspend the fiber, start fibers or use the fiber's state, as the functions of the concurrency modules and the suspending IO functions do (D-692). Such a kernel never calls a Cheby closure (D-484, D-675). A function must not have both `@std_context` and `@blocking`, because a blocking kernel runs on a thread of the blocking pool, which must never receive a fiber's context ([§10.9](10-concurrency.md#109-blocking-io)) (D-191, D-819). A function may have both `@std_context` and `@async`, because `@async` affects only its JS implementation and `@std_context` only its native one (D-986).
- `@std_initializer(constructor)` on a function names one function of the same module, its constructor. It says that the function may be mentioned only as the function called in the call that is a constant's whole initializer, and the compiler calls the constructor in that call's place, with the call's type arguments and arguments followed by two strings: the constant's path and the text of the one type argument of the call's result type, which names each type by its internal path, as `Int` for `context::Key<Int>`. So the function's result type is a named type with exactly one type argument, as `context::Key<T>`, and any other result type is an error at the attribute. The constructor has the function's type parameters, with the same bounds, its parameters followed by two `String` parameters, and its result type, and it is not `priv`. Such a function never counts toward satisfying an interface ([§8.2](08-interfaces.md#82-satisfaction)), and a module's interface records the attribute, so the rules hold in every module that uses the function. `context::key` and `context::key_without_default` carry it ([§10.11](10-concurrency.md#1011-context-values)) (D-1572, D-1587, D-1593, D-1599, D-1601).
- `@std_call_site(constructor)` on a function names one function of the same module, its constructor. The compiler calls the constructor in the function's place, with the call's type arguments and arguments followed by three more: the path as a `String`, and the line and the column as `Int`s, of the call site, which are the values a panic report at that place writes ([§11.6](11-errors-and-panics.md#116-panic-and-todo)). The call site is the start of the path that names the function: in a call, in a pipe stage, where it is the stage's path and not the start of the chain, and after the arrow of a `use`. A mention of the function as a value is a function that calls the constructor with the place of that mention. The constructor has the function's type parameters, with the same bounds, its parameters followed by a `String` and two `Int` parameters, and its result type. It is not `priv`, it exists on the targets the function exists on, and it carries neither this attribute nor `@std_initializer`. The function has a body and carries none of `@external`, `@std_initializer` and `@std_clamped`. Such a function never counts toward satisfying an interface ([§8.2](08-interfaces.md#82-satisfaction)), and no program reaches its body. `@std_call_site(constructor, counts)` marks a function that does count toward satisfying an interface. An arithmetic operator or a unary `-` that such a function implements on the operands' type, where the operator is written, also calls the constructor, with the operands followed by the place of the operator expression, which is where a built-in operator's panic is located ([§11.6](11-errors-and-panics.md#116-panic-and-todo)). Whatever reaches the function through an interface runs the function itself: a call through a bound or a `dyn` value, a call of the interface's function, a comparison operator and `show` in an interpolation. So its body does the function's work (D-2519). A call by name of a function with `requires` clauses checks them on the arguments written before the constructor runs, and a failure is located at the call site. A mention as a value checks them at each call of the value, located at the mention ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2954). An operator, and a call through an interface, check none, since the function panics on its own there with the operator's message (D-2787). A module's interface records the attribute and its argument, so the rules hold in every module that uses the function. Thirty-one functions carry it. Twenty-seven do without `counts`: the sixteen log functions of `std::log`, so a log record says where it was logged, `option::expect` and `result::expect`, so their panics report the place of their call (D-1628, D-1629, D-1630, D-1647), and nine functions of `std::property`: `draw`, `for_all` and `try_for_all`, so that a property's report names each drawn value by the place where it was drawn, `check` and `try_check`, so that the panic of a failing property reports the place of the property (D-1826, D-1965), `assume` and `label`, so that their panics outside a case report the place of the call (D-2024), as the panic of `assume(False)` that skips a case does (D-2027), and `run_sequential` and `run_parallel`, so that their panics and the lines of their commands report the place of the call (D-2196, D-2197). Four do with `counts`: `div`, `rem`, `floor_div` and `modulo` of `std::bigint`, so that a division by zero, also through `/` and `%`, reports the user's place, as on `Int` (D-2520).
- `@std_capability("name")` on a function takes one string, a capability other than `foreign`. It marks the function as gated: a name that resolves to it needs that capability ([§7.8](07-modules-and-packages.md#78-capabilities)), and the function never counts toward an interface ([§8.2](08-interfaces.md#82-satisfaction)) (D-2503, D-2504).

Only package `std` may write them. Outside it they are unknown attributes, and inside it a misplaced one or one that breaks these rules is a compile error like any other attribute error.

`@deprecated("message")` makes every use of the item from another module a warning that includes the message. It exists so that, under the compatibility promise, items can be discouraged without being removed (D-075, D-200). Every written name that refers to a deprecated item of another module warns, and so does a constructor of a deprecated type or a function of a deprecated interface. An item import of a deprecated item does not warn, but each use of the name it binds does. Uses in the item's own module and implicit uses, such as a deprecated `show` that an interpolation calls, do not warn (D-517).

A whole module is restricted to one target with the inner attribute `@!target(…)`, for example `@!target(js)`, placed after the `//!` module docs and before the imports (D-141, D-201, D-056). It mirrors `//!` and applies to every item in the file.

```ebnf
inner_attribute = "@!" LOWER [ "(" [ attr_arg { "," attr_arg } [ "," ] ] ")" ] ;   (* only @!target(...) *)
```
