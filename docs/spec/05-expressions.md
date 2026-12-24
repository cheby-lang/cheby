# 5. Expressions

Cheby is expression-oriented. Function bodies, blocks, `case` expressions and `use` statements all produce values. There are no loops, no `if`, no `return` and no assignment (D-002, D-017).

## 5.1 Blocks and statements

```ebnf
block       = "{" [ NL ] [ stmt { NL stmt } ] [ NL ] "}" ;
stmt        = let_stmt
            | let_assert_stmt
            | let_guard_stmt
            | use_stmt
            | assert_stmt
            | guard_stmt
            | local_fn
            | expr ;
```

A block is a sequence of statements separated by newlines (D-051, [§2.8](02-lexical-structure.md#28-newlines-and-statement-separation)). Statements run in order. The value of a block is:

- the value of its last statement, if that statement is an expression,
- `Nil`, if the block is empty or its last statement is a `let`, `let assert`, `assert` or local function ([§3.6](03-types.md#36-nil)).

A `use` statement consumes the rest of its block ([§5.10](#510-use)), so it is always effectively the last statement, and the block's value is the value of the `use`. A `guard` or `let guard` statement consumes the rest of its block in the same way ([§5.18](#518-guard-statements)) (D-1340).

A block is itself an expression and may appear wherever an expression may, for example as a `case` arm body. Bindings introduced inside a block are visible only in the rest of that block.

```cheby
let area = {
  let w = rect.width
  let h = rect.height
  w * h
}
```

An expression statement that is not the last statement of its block is evaluated and its value discarded. Discarding a value of type `Result` this way is a warning, because it silently drops an error. The warning is silenced by binding the value explicitly with `let _ = …`. Other values may be discarded silently (D-153).

```cheby
fn save_all(items: List<Item>) -> Nil {
  write_log("saving") // warning: discarded `Result`
  let _ = write_log("saving") // no warning
  Nil
}
```

There is no `return`. A function returns the value of its body block. Early exits are written with `case`, `use`, `guard` or `let guard` ([§5.18](#518-guard-statements)) (D-1340).

## 5.2 Let bindings

```ebnf
let_stmt    = "let" pattern [ ":" type ] "=" expr ;
```

`let` evaluates the expression and matches it against the pattern, binding the pattern's names for the rest of the block. The pattern must be **irrefutable**: it must match every value of the type ([§6.1](06-patterns.md#61-pattern-syntax)). Refutable patterns need `let assert` ([§11.4](11-errors-and-panics.md#114-let-assert)) or `let guard` ([§5.18](#518-guard-statements)).

The optional type annotation constrains the expression's type. When it is a refined alias ([§4.4.1](04-declarations.md#441-refined-aliases)), or holds one where [§4.4.3](04-declarations.md#443-inside-data-and-function-types) walks a value, every build checks the value as an `assert` would, with the message `assertion failed` (D-2523, D-2530). An annotation in `let assert`, `let guard` or a binder of `use` is checked the same way (D-2556).

```cheby
let count = 10
let total: Float = 0.0
let (word, n) = entry
let Point { x, y } = origin
```

### 5.2.1 Immutability

A binding can never be changed after it is made. There is no assignment operator and no `mut` (D-017).

### 5.2.2 Scope

A binding is visible from the statement after the one that introduces it to the end of the enclosing block, including inside nested blocks, closures, local functions, `case` arms and `use` callbacks within that range. A binding's own initializer cannot see it.

### 5.2.3 No shadowing

A new binding must not have the same name as any name already in scope at that point (D-051, D-062). "In scope" includes:

- earlier bindings in the same block and in all enclosing blocks,
- parameters of the enclosing function, closure or local function,
- names bound by enclosing `case` arm patterns and `use` binders,
- every top-level function and constant of the current module, whether declared before or after,
- every module name and value brought into scope by an `import` ([§7.5](07-modules-and-packages.md#75-imports)).

The rule applies to every construct that introduces a value name: `let`, `let assert`, `let guard`, pattern bindings in `case` arms, `use` binders, function and closure parameters, and local function names (D-062).

Names that are never in scope at the same time do not conflict. Two sibling `case` arms, or two closures that are not nested in each other, may bind the same name.

A violation is a compile error. The diagnostic should point to both bindings and suggest a new name (D-062).

```cheby
import std::list
import std::string

fn process(input: String) -> Int {
  let trimmed = string::trim(input)
  let trimmed = string::lowercase(trimmed) // error: `trimmed` is already bound
  let list = [1, 2, 3] // error: `list` is an imported module
  0
}
```

_Rationale:_ within a function, a name always refers to one value (ADR-0021).

## 5.3 Literals

```ebnf
literal     = INT | FLOAT | STRING | RAW_STRING ;
```

The lexical forms are defined in [§2.5](02-lexical-structure.md#25-literals). The types of numeric literals are defined in [§3.3.4](03-types.md#334-numeric-literals).

### 5.3.1 Negative literals

When unary `-` is written directly before an integer or float literal, with nothing between them, the pair is treated as one negative literal for type inference and range checking. `-128` is a valid `I8` literal and `-9_223_372_036_854_775_808` is a valid `Int` literal, even though `128` and `9_223_372_036_854_775_808` are out of range for those types.

Whitespace or a comment between a unary `-` and a numeric literal is a compile error, so `- 128` is rejected rather than read as `neg(128)`. `-(128)` negates a parenthesized expression and is not a negative literal, and binary minus, as in `a - 5`, is not affected (D-470).

### 5.3.2 String interpolation

An interpolation `{path}` inside a string literal ([§2.5.4](02-lexical-structure.md#254-string-interpolation)) is replaced by text computed from the value of `path`:

- `{path}` calls the `show` function of the value's type. The type must satisfy `Show` ([§8.8](08-interfaces.md#88-standard-interfaces)), which is checked at the end of the body ([§3.12.4](03-types.md#3124-order-of-inference)). If it does not, it is a compile error that suggests `{path:?}` (D-067, D-086).
- `{path:?}` uses built-in debug printing ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)), which works for every type (D-086). Functions and handles print as placeholders such as `<fn>` (D-233).

The path is evaluated like a field-access expression ([§5.11.3](#5113-field-access)). Interpolations are evaluated left to right, and the string is built from the literal parts and the interpolated texts in order.

```cheby
let message = "user {user.name} has {count} items, state {state:?}"
```

_Note:_ when the first part is a `String` value that nothing else refers to, the rest is appended to it in place, so `"{acc}{piece}"` costs what `acc + piece` costs (D-577, D-1055).

## 5.4 Operators

### 5.4.1 Precedence and associativity

From highest to lowest (D-108):

| Level | Operators                   | Associativity |
| ----- | --------------------------- | ------------- |
| 1     | call `f(…)`, field `.name`  | left          |
| 2     | unary `-`, `!`              | prefix        |
| 3     | `*` `/` `%`                 | left          |
| 4     | `+` `-`                     | left          |
| 5     | `<<` `>>`                   | left          |
| 6     | `&`                         | left          |
| 7     | `^`                         | left          |
| 8     | `\|`                        | left          |
| 9     | `\|>`                       | left          |
| 10    | `==` `!=` `<` `<=` `>` `>=` | none          |
| 11    | `&&`                        | left          |
| 12    | `\|\|`                      | left          |

Comparison operators do not chain. `a < b < c` and `a == b == c` are compile errors that suggest `&&` (D-108).

Because `|>` binds tighter than comparisons, `xs |> list::length == 3` means `(xs |> list::length) == 3` (D-108).

The operand type of an arithmetic, comparison or bitwise operator need not be known when the operator is checked. The choice between the built-in operation and the operand type's functions is made at the end of the body ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234). An operand of type `Never` converts to the other operand's type ([§3.10](03-types.md#310-never)) (D-492).

### 5.4.2 Built-in arithmetic

For the built-in numeric types, both operands must have the **same type**, and the result has that type. There are no implicit conversions (D-047).

| Operator                  | Integer types                                                     | `Float`, `F32`      |
| ------------------------- | ----------------------------------------------------------------- | ------------------- |
| `a + b`, `a - b`, `a * b` | checked, panics on overflow (D-025)                               | IEEE 754            |
| `a / b`                   | truncates toward zero, panics on zero divisor or overflow (D-069) | IEEE 754            |
| `a % b`                   | remainder with the sign of `a`, panics on zero divisor (D-092)    | IEEE `fmod` (D-154) |
| `-a`                      | checked negation, panics on overflow                              | IEEE 754 negation   |

`%` on `Float` and `F32` is `fmod`: the exact remainder of the division truncated toward zero, with the sign of the dividend `a`, as for integers (D-154, D-527). Unary `-` on a float flips its sign, so it turns `0.0` into `-0.0` and a NaN into a NaN (D-527). Float arithmetic never panics (D-069).

On the JS target, every `Int` result is additionally checked against the safe-integer range ([§3.3.1](03-types.md#331-int)) (D-037).

The panic of a failing operator is located at the start of the whole operator expression, the start of `a` or the `-` of `-a`, as [§11.6](11-errors-and-panics.md#116-panic-and-todo) describes (D-570).

### 5.4.3 Overloaded arithmetic

For other types, `+ - * / %` and unary `-` call the `add`, `sub`, `mul`, `div`, `rem` and `neg` functions of the operand type through the operator interfaces ([§8.7](08-interfaces.md#87-operator-interfaces)) (D-034, D-047, D-118, D-2105). Both operands must have the same type.

`String` satisfies `Add`, so `+` concatenates strings (D-067):

```cheby
let full = first + " " + last
```

_Note:_ on native, `+` on strings appends to its left operand in place when nothing else refers to it at run time and it has room ([§9.3](09-memory-model.md#93-reuse)) (D-525). A full operand is copied with twice its capacity, or more if the result needs it, so `acc + piece` repeated on an accumulator that nothing else refers to costs amortized O(1) per byte (D-577). An operand that is copied because something else refers to it or because it is static, such as a literal, gets twice its length instead, or more if the result needs it, so a string that stays shared does not double its capacity at every `+` (D-849).

### 5.4.4 Comparison

- `a == b` and `a != b` use built-in structural equality ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-033). Both operands must have the same type. Equality cannot be overloaded (D-047). It panics if it reaches a function value or a handle ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)) (D-070, D-233).
- `a < b`, `a <= b`, `a > b` and `a >= b` call the `compare` function of the operand type and test the resulting `Order` (D-047). Both operands must have the same type, which must satisfy `Compare` ([§8.7](08-interfaces.md#87-operator-interfaces)). The table writes the call in the interface-qualified form `Compare::compare` (D-173).

| Expression | Meaning                             |
| ---------- | ----------------------------------- |
| `a < b`    | `Compare::compare(a, b) == Less`    |
| `a <= b`   | `Compare::compare(a, b) != Greater` |
| `a > b`    | `Compare::compare(a, b) == Greater` |
| `a >= b`   | `Compare::compare(a, b) != Less`    |

On `Float` and `F32`, the comparison operators therefore follow the total order of `compare` ([§3.14](03-types.md#314-ordering)), not IEEE comparison. NaNs are equal to each other and greater than every other float, and `-0.0` and `0.0` are equal, so `1.0 < x` is `True` when `x` is a NaN (D-135, D-527).

### 5.4.5 Logical operators

`&&`, `||` and `!` take and return `Bool` (D-092). Their operands are checked against the expected type `Bool`, so an operand of another type is a type mismatch (D-495).

- `a && b` evaluates `a`. If it is `False`, the result is `False` and `b` is not evaluated. Otherwise the result is `b`.
- `a || b` evaluates `a`. If it is `True`, the result is `True` and `b` is not evaluated. Otherwise the result is `b`.
- `!a` is logical negation.

The right operand of `&&` and `||` is in tail position when the whole expression is ([§5.15](#515-evaluation-order-and-tail-position)) (D-120).

### 5.4.6 Bitwise operators

`&`, `|`, `^`, `<<` and `>>` are defined on all integer types, with both operands of the same type (D-092). They cannot be overloaded (D-118).

- `&`, `|` and `^` operate on the two's-complement representation at the type's width. For `Int` the width is 64 bits, on every target.
- `a << n` is `a` multiplied by 2ⁿ, and panics if the result overflows, like multiplication.
- `a >> n` is an arithmetic shift for signed types and a logical shift for unsigned types.
- A shift amount `n` that is negative, or not less than the type's width in bits, panics (D-092).

On JS, `Int` results of bitwise operators are checked against the safe-integer range like every other `Int` result.

## 5.5 Function calls

```ebnf
call        = postfix "(" [ arg { "," arg } [ "," ] ] ")" ;
arg         = expr | "_" ;
```

A call evaluates the callee, then the arguments from left to right, then calls the function (D-120). The number of arguments must equal the number of parameters. There is no implicit partial application. An argument written `_` makes the call a function capture ([§5.6](#56-function-capture)).

The callee may be any expression of function type: a function name, a qualified path `module::f`, a constructor, a local binding or a parenthesized expression.

Explicit type arguments are written with the turbofish after the function name, `list::new::<Int>()` (D-049, [§3.12.6](03-types.md#3126-explicit-type-arguments)).

For type checking, closure and capture arguments are checked after the other arguments, so a closure may come before the data it works on ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234). Evaluation stays left to right (D-120).

## 5.6 Function capture

A call whose argument list contains exactly one `_` argument is a **function capture** (D-050). It produces a one-parameter function:

```cheby
list::map(numbers, int::add(1, _))
// is equivalent to
list::map(numbers, fn(x) { int::add(1, x) })
```

A `_` belongs to the innermost call that has it as a whole argument (D-202). A capture may itself be an argument of another call, which then receives the capture as an ordinary function value: `f(a, g(_, b))` means `f(a, fn(x) { g(x, b) })`.

- At most one `_` may appear in one argument list. `f(_, _)` is a compile error.
- A call whose only argument is `_` is a compile error, because `f(_)` means exactly `f`. Write `f` instead (D-245).
- A `_` must be a whole argument. `f(_ + 1)` and `f(x._)` are compile errors, and so is a `_` anywhere else in an expression.

The other arguments of a capture are evaluated once, from left to right, when the capture expression itself is evaluated, and the resulting closure holds their values (D-155). Calling the closure does not evaluate them again, so their side effects happen exactly once. This deliberately differs from Gleam, where they are evaluated at each call. The callee is evaluated once in the same way, before the arguments (D-498).

_Note:_ only evaluation that could be observed needs a binding. A callee or argument that is a literal, a local binding, a top-level function, a constant or a constructor is used in place, and any other is bound once, in written order (D-498).

```cheby
let add_next = int::add(next_id(), _)   // `next_id()` runs here, once
let a = add_next(1)
let b = add_next(2)                      // same id as for `a`
```

## 5.7 Anonymous functions

```ebnf
closure     = "fn" "(" [ closure_param { "," closure_param } [ "," ] ] ")" [ "->" type ] block ;
closure_param = pattern [ ":" type ] ;
```

An anonymous function (closure) uses the Gleam form `fn(x) { … }` (D-036). Parameter types and the return type are optional and inferred when omitted (D-011).

- A parameter is an irrefutable pattern ([§6.1](06-patterns.md#61-pattern-syntax)), usually a plain name (D-242). A refutable pattern such as `fn(Some(x))` is a compile error, as with `let`. A type annotation applies to the whole pattern: `fn((key, value): (String, Int)) { … }`. `fn((a, b)) { … }` takes one tuple parameter, and `fn(a, b) { … }` takes two parameters.
- A parameter pattern behaves like a `let` of that pattern at the start of the body: `fn((a, b)) { body }` takes one parameter `t`, a fresh name, and starts its body with `let (a, b) = t`.
- A closure may refer to any binding in scope where it is written. Because all values are immutable, capturing a binding captures its value.
- A closure's parameters follow the no-shadowing rule ([§5.2.3](#523-no-shadowing)).
- A closure is monomorphic: it has exactly one function type, fixed by inference within the enclosing body (D-123, [§3.12.3](03-types.md#3123-inference-inside-bodies)).
- A closure passed as an argument takes its parameter types from the callee's signature, and is checked after the call's other arguments ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234).
- A tail call inside a closure's body is guaranteed like any other tail call (D-015).
- A closure carries no contract (D-2336). A parameter whose type annotation is a refined alias ([§4.4.1](04-declarations.md#441-refined-aliases)) is checked when the closure is entered, before its body, as an `assert` would check it (D-2523).

```cheby
let double = fn(x) { x * 2 }
let parse_all = fn(lines: List<String>) -> List<Int> {
  list::filter_map(lines, fn(line) { result::to_option(int::parse(line)) })
}
let total = list::fold(entries, 0, fn(acc, (_, quantity)) { acc + quantity })
```

## 5.8 Local named functions

```ebnf
local_fn    = "fn" LOWER "(" [ closure_param { "," closure_param } [ "," ] ] ")" [ "->" type ] ( block | contracts NL block ) ;   (* contracts: §4.2.2 *)
```

A statement of the form `fn name(…) { … }` inside a block declares a local named function (D-110):

- It may refer to bindings in scope before it, like a closure.
- Inside its own body, its name refers to itself, so it may call itself recursively. Only self-recursion is supported: a local function cannot refer to local functions declared after it (D-110).
- Its name is a binding and follows the no-shadowing rule ([§5.2.3](#523-no-shadowing)).
- Parameters are irrefutable patterns, as for closures ([§5.7](#57-anonymous-functions)) (D-242). Parameter and return types are optional and inferred. It is monomorphic (D-123).
- Tail calls to itself, and all other tail calls in its body, are guaranteed (D-015).
- It may carry contract clauses ([§4.2.2](04-declarations.md#422-contracts)), which may also name the bindings in scope before it (D-2336, D-2337). The contract of a local function that carries a loop's state says what holds at every step of the loop. A refined alias among its parameter and return types adds a clause, as on a top-level function ([§4.4.2](04-declarations.md#442-where-a-refined-alias-is-checked)) (D-2523).

Local functions are the usual way to write loops that carry state (ADR-0001):

```cheby
fn count_positive(numbers: List<Int>) -> Int {
  fn step(acc, rest) {
    case rest {
      [] => acc
      [first, ..tail] when first > 0 => step(acc + 1, tail)
      [_, ..tail] => step(acc, tail)
    }
  }
  step(0, numbers)
}
```

A local function declaration is a statement, not an expression, and does not produce a value. To pass a function as a value, use its name after the declaration, or use a closure.

## 5.9 Case expressions

`case` is the only branching construct (D-002). There is no `if`.

```ebnf
case_expr   = "case" subjects "{" [ NL ] case_arm { NL case_arm } [ NL ] "}"
            | "case" "{" [ NL ] cond_arm { NL cond_arm } [ NL ] "}" ;
subjects    = subject_expr { "," subject_expr } ;   (* subject_expr: §5.9.6 *)
case_arm    = pattern { "," pattern } [ "when" expr ] "=>" expr ;
cond_arm    = ( expr | "_" ) "=>" expr ;   (* "_" only as the last arm, D-109, D-439 *)
```

### 5.9.1 Matching

`case` evaluates its subjects from left to right, then tries the arms in order. An arm matches when each of its patterns matches the corresponding subject ([chapter 6](06-patterns.md)) and, if it has a guard, the guard evaluates to `True` with the pattern's bindings in scope. The value of the `case` is the value of the first matching arm's body, evaluated with that arm's bindings in scope.

- All arm bodies must have the same type, which is the type of the `case`. Arms of type `Never`, such as `panic`, take the type of the other arms ([§3.10](03-types.md#310-never)) (D-235).
- When the `case` has an expected type, every arm is checked against it. Otherwise the first arm whose type is not `Never` fixes the type, and later arms are checked against it. A `case` whose arms all have type `Never` has type `Never` (D-497).
- Each arm must have exactly as many patterns as there are subjects (D-052).
- Arms are separated by newlines and never end with a comma (D-107).
- An arm body is a single expression. A block `{ … }` groups several statements.

```cheby
fn describe(shape: Shape) -> String {
  case shape {
    Circle { radius } when radius == 0.0 => "a point"
    Circle { radius } => "a circle of radius {radius}"
    Rect { width, height } when width == height => "a square"
    Rect { .. } => "a rectangle"
    Dot => "a dot"
  }
}
```

### 5.9.2 Multiple subjects

`case a, b { … }` matches several subjects at once, with one pattern per subject in each arm (D-052):

```cheby
fn fizzbuzz(n: Int) -> String {
  case n % 3, n % 5 {
    0, 0 => "FizzBuzz"
    0, _ => "Fizz"
    _, 0 => "Buzz"
    _, _ => int::show(n)
  }
}
```

### 5.9.3 Guards

A guard `when expr` follows the patterns of an arm (D-052). The guard must have type `Bool` and may use the arm's bindings. Guards are not considered by exhaustiveness checking ([§6.9](06-patterns.md#69-exhaustiveness-and-reachability)).

A guard runs at most once each time its arm is tried (D-571). When the arm's pattern has alternatives ([§6.7](06-patterns.md#67-alternatives)), the guard runs with the bindings of the first alternative that matches. If it is `False`, the whole arm is skipped: its later alternatives are not tried, and matching goes on with the next arm. A guard can have effects, so running it again for another alternative would be observable.

```cheby
fn pick(pair: (Int, Int)) -> String {
  case pair {
    (0, n) | (n, _) when n < 5 => "small {n}"
    _ => "other"
  }
}
```

_Example:_ `pick((0, 9))` returns `"other"`. The first alternative binds `n` to `9`, the guard is `False`, and `(n, _)` is not tried, although it would bind `n` to `0`.

### 5.9.4 Exhaustiveness

A `case` with subjects must be exhaustive: every possible combination of subject values must be matched by some arm, ignoring guards (D-022). A non-exhaustive `case` is a compile error that lists missing patterns. An arm that can never match is a warning ([§6.9](06-patterns.md#69-exhaustiveness-and-reachability)).

### 5.9.5 Case without a subject

`case { … }` with no subject is a chain of conditions (D-109):

```cheby
fn sign(n: Int) -> String {
  case {
    n < 0 => "negative"
    n == 0 => "zero"
    _ => "positive"
  }
}
```

- Each arm's left side is an expression of type `Bool`, except the last, which must be `_` (D-109). A `_` arm anywhere else is a compile error, because `_` is not an expression (D-439).
- The conditions are evaluated in order. The first arm whose condition is `True` is taken, and later conditions are not evaluated. If none is `True`, the `_` arm is taken.
- Arm bodies follow the same rules as in [§5.9.1](#591-matching).

_Rationale:_ this avoids nested `case b { True => … False => case … }` chains while keeping `case` the only branch. It is part of `case`, not a hidden `if` (ADR-0031).

### 5.9.6 Parsing subjects

Every subject of a `case` is a `subject_expr`, which restricts `expr` in two ways. The restrictions apply to each subject, not only the first (D-639).

- An `UPPER` name followed by `{` is never parsed as a record construction or record update, because the `{` opens the arms. This holds anywhere in the subject outside brackets, also in an operand, a call or a field access. A record construction or record update used as a subject must be parenthesized.
- A subject cannot start with `{`. A `{` right after `case` always starts a subjectless `case`, so a block used as a subject must be parenthesized too. A block later inside a subject, as in `case a + { 1 } { … }`, is valid.

Subjects are separated by commas and, unlike arguments, take no trailing comma (D-107, D-639).

```cheby
case (Point { x: 0.0, y: 0.0 }) { … }
case n, ({ 1 }) { … }
```

_Note:_ after a `,`, a `{` could be a block used as a subject or the arms after a trailing comma. Both are syntax errors, and the parser picks one to report. It finds the `}` that closes the `{` by counting braces and looks at the next token, where a line break counts as a token. If that token is anything but a line break, the end of the file, `}`, `)` or `]`, the `{` is taken for a block subject, as in `case n, { 1 } { … }`. Otherwise, and when no `}` closes it, the `{` is taken for the arms, as in `case n, m, {` followed by the arms on the next lines (D-639).

## 5.10 Use

```ebnf
use_stmt    = "use" [ use_binder { "," use_binder } ] "<-" expr ;
use_binder  = pattern [ ":" type ] ;
```

`use` turns the rest of the enclosing block into a callback and passes it as the **last argument** of a function call (D-018, D-023). It is the general Gleam form: it works with any function, not only with `Result` or `Option` (D-023).

The right side must be a call `f(a, …)` or a function expression `f`. The statement

```cheby
use p1, p2 <- f(a, b)
rest…
```

is equivalent to

```cheby
f(a, b, fn(t1, t2) {
  let p1 = t1
  let p2 = t2
  rest…
})
```

where `t1` and `t2` are fresh names. If the right side is `f` without arguments, it means `f(fn(…) { … })`. With no binders, `use <- f(a)` passes a zero-parameter callback.

- The binders are patterns and must be irrefutable ([§6.1](06-patterns.md#61-pattern-syntax)). Binder names follow the no-shadowing rule.
- The callback's body is the rest of the enclosing block. If nothing follows the `use`, the body is empty and its value is `Nil` ([§5.1](#51-blocks-and-statements)).
- The value of the `use` statement is the value of the call, and it is the value of the enclosing block.
- The callback's parameter and return types are inferred from the called function's signature. The number of binders must equal the number of parameters of the callback type that the function takes as its last argument (D-495).
- When the `use` statement is in tail position, the call it desugars to is a tail call.

`use` handles early returns on errors ([chapter 11](11-errors-and-panics.md)), resource scopes and fiber scopes:

```cheby
fn load_config(path: String) -> Result<Config, ConfigError> {
  use text <- result::try(read(path))
  use json <- result::try(parse_json(text))
  decode_config(json)
}

fn with_log(path: String) -> Result<Nil, io::Error> {
  use handle <- file::with_create(path)
  file::write_line(handle, "started")
}
```

`file::with_create` creates or truncates the file, passes the handle to the callback and closes it when the callback returns (D-992, D-993).

## 5.11 Constructors and records

```ebnf
constructor   = ctor_path "{" [ NL ] [ field_init { "," [ NL ] field_init } [ "," ] ] [ NL ] "}" ;
record_update = ctor_path "{" [ NL ] ".." expr { "," [ NL ] field_init } [ "," ] [ NL ] "}" ;   (* the type name, D-156, D-429 *)
ctor_path     = [ LOWER "::" ] UPPER ;
(* a unit or positional constructor used as a value, `None`, `Some(1)` or `Some`, is a path_expr, §5.17 *)
field_init    = field_path [ ":" expr ] ;
field_path    = LOWER { "." LOWER } ;   (* more than one name only in a record update, D-1638, D-1643 *)
```

### 5.11.1 Construction

- A unit variant is written by its name: `Red`, `None`, `shape::Dot`.
- A positional variant is called like a function: `Some(1)`, `Node(left, value, right)`. Used without arguments, it is a function value, for example `list::map(xs, Some)`.
- A named-field variant is built with braces and must initialize every field exactly once, in any order: `Circle { radius: 1.0 }`.
- **Field punning** (D-113): `Point { x, y }` is short for `Point { x: x, y: y }`.
- A field is named by one name. A field path such as `origin.y` belongs to a record update ([§5.11.2](#5112-record-update)), and in a construction it is a compile error (D-1643).

Field initializers are evaluated in the order written.

Constructing a value of a `priv` type is possible only in its own module (D-151). Constructing a value of a type from another package requires the type to be `exposed` ([§4.3.4](04-declarations.md#434-opacity-and-exposed)) (D-048).

### 5.11.2 Record update

`T { ..base, field: value, … }` produces a copy of `base` with the listed fields replaced (D-035). `T` is the **type name**, not a constructor name, and may be qualified with a module, as in `supervisor::Policy { ..policy, backoff_ms: 1 }` (D-156, D-429):

- `base` is evaluated first, then the field values in the order written.
- Every listed field must exist in the type and must be accessible under the rules of [§5.11.3](#5113-field-access). For a type with several variants, every variant must have each listed field with the same type (D-071).
- The result has the same variant as `base` (D-156).
- The result has the type of `base`. Each listed value is checked against its field's type under `base`'s type arguments, so an update never changes a type argument (D-501).
- At least one field must be listed.
- `T` may be an alias of the type, as in `A { ..base, x: 1 }`, and the update then behaves as with the type the alias stands for ([§4.4](04-declarations.md#44-type-aliases)). An alias of a type without named fields, such as a tuple, is a compile error (D-501).

For a single-variant type, the type name and the constructor name coincide. For a multi-variant type, the update works on whichever variant `base` has, which is why every variant must have the listed fields (D-071, D-156).

With Perceus reuse, updating a uniquely owned record happens in place ([§9.3](09-memory-model.md#93-reuse)).

```cheby
let moved = Point { ..origin, x: 10.0 }
```

A listed field may be a **field path**, names joined by `.`, which replaces a field inside another field and keeps everything else (D-1638):

```cheby
let dropped = Shape { ..shape, origin.y: 0.0 }
```

This means `Shape { ..shape, origin: Point { ..shape.origin, y: 0.0 } }`, except that `shape` is evaluated once and the inner type is not named, so it need not be imported. A path may have any number of names:

- The first name is a field of `T`. Each later name is a field of the type of the field before it. At every step, that type must already be known (D-213), must show its fields here ([§5.11.3](#5113-field-access)), and every variant of it must have the next field with one type (D-071). A tuple, a type parameter or a type without named fields along the path is a compile error (D-1639).
- Each record along the path keeps its variant and its type arguments. The value is checked against the type of the last field of the path (D-1639).
- A punned path binds its last name: `Shape { ..shape, origin.y }` is short for `Shape { ..shape, origin.y: y }` (D-1640).
- A path must not equal another listed path or start with one, so `origin: p, origin.y: 0.0` and a path listed twice are compile errors. Paths that share a beginning, as in `origin.x: 1.0, origin.y: 2.0`, update one copy of what they share (D-1641).
- `base` is evaluated first, then the values in the order written, whatever their paths. Then each record along the paths is copied, innermost first. Reading the fields along a path has no observable effect (D-1642). Each copy is a construction of its type, so it checks that type's invariant, the innermost copy first ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2894).
- As with field access, a path cannot span lines (D-1644).

```cheby
let next = Game {
  ..game,
  player.position.x: game.player.position.x + 1,
  player.moves: game.player.moves + 1,
  turn: game.turn + 1,
}
```

Here `game.player` is copied once, with a new `position` and new `moves`.

### 5.11.3 Field access

```ebnf
field_access = postfix "." LOWER ;
```

- `x.name` reads a named field. If `x`'s type has several variants, every variant must have a field `name` of the same type (D-071). Otherwise, use `case`.
- `x`'s type must already be known at the point of the access, from an annotation, a signature or a use checked earlier (D-213). Statements are checked in order, and closure arguments after the other arguments of a call ([§3.12.4](03-types.md#3124-order-of-inference)) (D-234), so `list::filter(books, fn(entry) { entry.format == format::Paperback })` knows `entry`'s type from `books`. Field names are not unique across types, so the compiler does not guess the type from the field name or wait for later uses. Otherwise it is a compile error that asks for a type annotation. The same rule applies to record update and to each step of its field paths ([§5.11](#511-constructors-and-records)). In local functions and closures, whose parameter types are inferred, this usually means annotating the parameter: `fn step(current: Input) { current.rest }`.
- There is no positional access. Tuple elements and positional variant fields are read with a pattern ([§3.7](03-types.md#37-tuples), [§6.5](06-patterns.md#65-tuple-patterns)) (D-241). `x.0` is a compile error that suggests a tuple pattern.
- Reading fields of a `priv` type is possible only in its own module (D-151). Reading fields of a type from another package requires the type to be `exposed` (D-048).

The `.` operator is only for field access. Module members are accessed with `::` (D-060).

## 5.12 Tuples

```ebnf
tuple       = "(" expr "," expr { "," expr } [ "," ] ")" ;
paren       = "(" expr ")" ;
```

A tuple expression has two or more elements (D-076). Elements are evaluated from left to right. `(e)` is a parenthesized expression, not a tuple.

```cheby
let pair = (name, 42)
let (name_again, count) = pair
```

## 5.13 List literals

```ebnf
list        = "[" [ list_item { "," list_item } [ "," ] ] "]" ;
list_item   = expr | ".." expr ;
```

`[a, b, c]` builds a `List` with the given elements, in order. All elements must have the same type. `[]` is the empty list, and its element type is inferred.

A **spread** item `..xs`, where `xs` is a `List` of the same element type, inserts all elements of `xs` at that position. Spreads may appear any number of times and in any position, so a list literal with spreads is a concatenation (D-157). Concatenation is cheap on the RRB `List` (D-039).

```cheby
let all = [0, ..xs, 99, ..ys]
let with_last = [..xs, 99]
```

Items are evaluated from left to right.

## 5.14 Panic and todo

```ebnf
panic_expr  = "panic" [ "as" expr ] ;
todo_expr   = "todo" [ "as" expr ] ;
```

`panic` and `todo` are keyword expressions of type `Never`, so they can be used where any type is expected ([§3.12.5](03-types.md#3125-expected-types-and-conversions)) (D-161, D-235). The optional message follows `as` and is an expression of type `String`: `panic`, `panic as "computation failed"`, `todo as "area of a dot"` (D-161). Their behavior is defined in [§11.6](11-errors-and-panics.md#116-panic-and-todo).

## 5.15 Evaluation order and tail position

### 5.15.1 Evaluation order

Evaluation is strict and left to right (D-120):

- In a call, the callee first, then the arguments in order.
- In a binary operator, the left operand, then the right, except for the short-circuit rules of `&&` and `||`.
- In tuples, lists, constructors and record updates, items in the order written.
- In `x |> f(_, a)`, `x` first, then `a`.
- In `case`, the subjects in order, then guards in arm order, each at most once per arm (D-571).
- In `guard` and `let guard`, the condition or expression, then either the `else` block or the rest of the block (D-1340).

### 5.15.2 Tail position

An expression is in **tail position** if its value becomes the result of the enclosing function or closure with no further work. The following are tail positions (D-120):

- the body block of a function, closure or local function,
- the last statement of a block that is in tail position,
- the body of each arm of a `case` in tail position,
- the `else` block of a `guard` or `let guard` whose block is in tail position (D-1340),
- the right operand of `&&` or `||` in tail position,
- the call that a `|>` in tail position desugars to,
- the call that a `use` in tail position desugars to.

### 5.15.3 Guaranteed tail calls

Every call in tail position is a **tail call** and must not grow the stack (D-015). This includes calls to the same function, mutual recursion between top-level functions, calls to local functions, closures and function values, and calls through `dyn` interface values. A program may loop forever through tail calls in constant stack space (ADR-0006).

Calls to `@external` functions are not covered by the guarantee ([§12.8](12-targets-and-ffi.md#128-tail-calls)).

Every build checks an `ensures` clause after a call returns ([§11.9](11-errors-and-panics.md#119-contracts)) (D-2531), and the guarantee holds for a function with such a clause too:

- When the function calls itself in tail position, with any type arguments, the call is a tail call, and the clause is checked once, when the outermost call returns, against that call's arguments and with its type arguments (D-2333, D-3073).
- When the function returns through a tail call to another function or to a function value, its `ensures` clause is not checked on that return, in any build. `cheby verify` still proves the clause there ([§13.14](13-tooling.md#1314-verification)) (D-2533).

The same holds for the `ensures` clause that a refined return type adds ([§4.4.2](04-declarations.md#442-where-a-refined-alias-is-checked)) (D-2523). A `requires` clause is checked before the call, so it never stands in the way of a tail call, and the wrapper of a function value tail-calls the value ([§4.4.3](04-declarations.md#443-inside-data-and-function-types)) (D-2525).

A tail call through a bound or a `dyn` value to an interface function with `ensures` clauses, or whose return type is a refined alias, does not check the result on that return either, in any build, and `cheby verify` still proves it. It calls the entry of the function package that leaves the result's checks out ([§8.5](08-interfaces.md#85-calling-interface-functions)) (D-2552, D-2574, D-2576).

A call modulo cons ([§5.15.4](#5154-tail-calls-modulo-cons)) is guaranteed in the same way, and the tail calls that continue one are made as [§5.15.4](#5154-tail-calls-modulo-cons) says (D-2244, D-2247).

A tail call from code outside package `std` to a public function of `std` that can wait on a channel, a fiber, a scope or a timer and calls no function value on the calling fiber must be compiled as a call followed by a return, so that the caller's frame stays on the stack and a deadlock report can give the caller's location ([§10.4](10-concurrency.md#104-detached-fibers)) (D-861, D-1059). The same holds for a public function of `std` that calls no function value on the calling fiber and whose operation checks a handle, such as `channel::receive_now`, `fiber::cancel`, `fiber::spawn`, `selector::receive`, `file::write` or `process::wait`, so that the panic for a handle from outside a case of a property names the caller's call, and for one that calls none on the calling fiber and is a decision point of a case that checks no handle and is none of the waits above, such as `fiber::spawn_detached`, `io::println`, `io::read_file`, `file::open`, `net::listen` or `net::connect`, so that a line of the case's world does ([§10.12](10-concurrency.md#1012-cases-of-a-property)) (D-2043, D-2076, D-2081, D-2218). Calling an interface function through a type parameter's dictionary counts as calling a function value. Today the rule covers waits such as `channel::send`, `channel::receive`, `fiber::join`, `time::sleep` and `time::sleep_until`, and it covers each later function of these kinds without a change to this section. Where such a function is `@external`, as `channel::send` and `channel::receive` are, the guarantee already does not cover it, and the call the user writes is the ordinary call of §12.8. For the others the rule is an exception to the guarantee. It adds at most one frame per such call, because these functions never call a function value on the calling fiber, so no loop can grow the stack through them: the spawns of `std::fiber` hand theirs to the new fiber, and `selector::receive` and `selector::after` store theirs for a later `select` (D-1059, D-2087). A waiting function that calls a function value keeps its tail call, as `selector::select` does, since it calls the chosen arm's function in tail position and loops driven by `select` rely on that. `fiber::race`, `process::until_interrupted` and `io::copy` keep theirs too (D-1059). Beside D-861's exception there is one named exception to that argument: the clock reads of `std::time` (`now`, `monotonic`, `elapsed`, `until`, `now_on` and `monotonic_on`) and the log functions of `std::log` (`info`, `debug`, `warn`, `error` and their `_with` and `_lazy` forms) must be compiled the same way, although they can call the function of a clock or a logger that the code provides on the calling fiber. Only a provided clock or logger that reads the clock or logs again in tail position, in a loop, grows the stack through them, one frame per round, which is a misuse already (D-2083). The exception also covers `process::run` and `process::output`, which call function values on the calling fiber, but only the standard library's own, so D-861's argument holds for them: one more frame per call, and no loop grows the stack (D-2089). It covers `log::capture` too, which calls the function value it is given, but never in tail position, so keeping the caller's frame adds one frame per call and cannot make a loop's stack grow (D-2093). And it covers the client functions of `std::http`, `get`, `head`, `post`, `put`, `patch`, `delete`, `options` and `send`, which call only the standard library's own closures, while `http::serve` and `http::serve_on` keep their tail call (D-2235, D-2242).

### 5.15.4 Tail calls modulo cons

An expression is in a **position modulo cons** when the expression around it is in tail position or in a position modulo cons, and it is the part of that expression evaluated last ([§5.15.1](#5151-evaluation-order)) among (D-2245):

- the arguments of a positional constructor call,
- the field initializers of a named-field construction,
- the elements of a tuple,
- the values of a record update, whatever their field paths,
- the items of a list literal, when it is a spread and the literal's last item.

Inside a position modulo cons, the rules of [§5.15.2](#5152-tail-position) apply as in tail position: the last statement of a block, the body of each arm of a `case`, the `else` block of a `guard` or `let guard`, and the call that a `|>` or a `use` desugars to are in a position modulo cons too. An element of a list, a spread that is not the literal's last item, and an operand of an operator are not.

A **self call** is a call, by its path and with any type arguments, of the top-level function whose body holds it, or, by its name, of the local function whose body holds it ([§5.8](#58-local-named-functions)). A call of a function value, a call through `dyn` and a call of another function are not self calls (D-2246).

A self call in a position modulo cons is a **call modulo cons** and must not grow the stack (D-2244). Like a tail call, it is found without an annotation.

A construction of a value of a type that has an invariant ([§4.3.5](04-declarations.md#435-invariants)) is one of the expressions above too. The invariant of each value that a call modulo cons builds in place is checked once the outermost call's value is complete, from the innermost value out, before that value is returned. Every self call starts before any of these values is complete, so this is the order in which the values would be built without the guarantee, and the same check fails first, with the same message (D-2717). A function with `ensures` clauses keeps its calls modulo cons, and checks the clauses once, on the value the outermost call returns, against that call's arguments and with its type arguments, as a self tail call does (D-2625, D-3073). The function values in the result are wrapped once too, before the clauses are checked ([§4.4.3](04-declarations.md#443-inside-data-and-function-types)) (D-3072).

```cheby
type Chain {
  Link(Int, Chain),
  End,
}

fn doubled(xs: List<Int>) -> List<Int> {
  case xs {
    [] => []
    [x, ..rest] => [x * 2, ..doubled(rest)]
  }
}

fn chain(n: Int) -> Chain {
  case n {
    0 => End
    _ => Link(n, chain(n - 1))
  }
}
```

Both run in constant stack space, whatever the length of `xs` or the size of `n`. In `Node(walk(left), value, walk(right))` only the second call is a call modulo cons, because the first is evaluated before `value`.

Once a call modulo cons has been made, a call in tail position that continues it and is not a self call is made as a call whose result completes the value, so it keeps one frame while it runs (D-2247). Every loop made of tail calls alone still runs in constant stack space.

## 5.16 Pipe

```ebnf
pipe        = expr "|>" expr ;
```

`x |> rhs` passes `x` into a function call (D-244):

| Right side                            | Meaning                              |
| ------------------------------------- | ------------------------------------ |
| a call with a `_` argument, `f(a, _)` | `x` fills the hole: `f(a, x)`        |
| any other call, `f(a, b)`             | compile error: the call needs a `_`  |
| any other expression `g`              | `g` is called with `x` alone: `g(x)` |

The hole may be in any position, including the first: `xs |> list::map(_, f)` means `list::map(xs, f)`. A function with more than one parameter is therefore always piped into with an explicit `_`, and a one-parameter function is written bare, `xs |> list::length`, never `xs |> list::length(_)` ([§5.6](#56-function-capture), D-245).

Only a `_` that is a whole argument of the call on the right side counts as its hole. A `_` nested in another argument belongs to that inner call ([§5.6](#56-function-capture)), so `x |> f(a, g(_, b))` has no hole and is a compile error. It is written `x |> f(_, a, g(_, b))`, which means `f(x, a, fn(y) { g(y, b) })`. A `_` therefore means the same thing with or without a pipe in front.

`x` is evaluated before the rest of the right side ([§5.15.1](#5151-evaluation-order)). To pipe into a function returned by a call, parenthesize the call: `x |> (make_handler(config))`. A pipe desugars as follows (D-498):

- `x |> f(a, _)` is `f(a, x)` with `x` evaluated first.
- `x |> g`, where `g` is a path, is `g(x)`.
- With any other right side, such as `(make_handler(config))`, `x` is evaluated first, then the right side, and the function it gives is called with `x`.

_Note:_ `x` needs a binding of its own only where something is evaluated before the hole. When the hole is the first argument of a function or constructor called directly, `x` is used in place (D-498).

```cheby
let names = users
  |> list::filter(_, is_active)
  |> list::map(_, fn(user) { user.name })
  |> list::sort
  |> string::join(_, ", ")

let count = names
  |> list::length
```

## 5.17 Paths

```ebnf
path_expr   = [ LOWER "::" ] ( LOWER | UPPER ) [ "::" type_args ]
            | [ LOWER "::" ] UPPER "::" LOWER ;             (* interface function, Show::show, D-173 *)
```

An unqualified name refers to a local binding, a top-level item of the current module, an imported value or a prelude constructor ([§7.7](07-modules-and-packages.md#77-namespaces-and-name-resolution)). A qualified name `module::name` refers to an item of an imported module that is visible to the current module: a package-visible or `pub` item of a module in the same package, or a `pub` item of a module in another package, never a `priv` item ([§7.3](07-modules-and-packages.md#73-visibility), D-060, D-162).

A path to an interface function, such as `Show::show`, may be used as a value, as in `list::map(xs, Show::show)`. The value is a function that calls the interface function through the function package chosen by the type of its `Self` argument, like an interface call ([§8.5](08-interfaces.md#85-calling-interface-functions)) (D-500).

## 5.18 Guard statements

```ebnf
guard_stmt     = "guard" expr "else" block ;
let_guard_stmt = "let" "guard" pattern [ ":" type ] "=" expr "else" block ;
```

A guard states what must hold for the rest of its block to run (D-1340). When it does not hold, the `else` block runs instead, and its value is the value of the enclosing block. Guards are the counterparts of `assert` and `let assert`, which panic instead ([§11.4](11-errors-and-panics.md#114-let-assert), [§11.5](11-errors-and-panics.md#115-assert)):

| When it does not hold | `Bool` condition     | Pattern                      |
| --------------------- | -------------------- | ---------------------------- |
| Panic                 | `assert c`           | `let assert p = e`           |
| Leave the block       | `guard c else { … }` | `let guard p = e else { … }` |

```cheby
fn withdraw(id: AccountId, amount: Int) -> Result<Account, BankError> {
  guard amount > 0 else {
    Err(InvalidAmount)
  }
  let guard Some(account) = find(id) else {
    Err(NotFound)
  }
  guard account.balance >= amount else {
    Err(InsufficientFunds)
  }
  Ok(debit(account, amount))
}
```

### 5.18.1 Meaning

Like `use`, a guard consumes the rest of its block ([§5.10](#510-use)). This statement:

```cheby
guard c else {
  b…
}
rest…
```

is equivalent to

```cheby
case c {
  False => {
    b…
  }
  True => {
    rest…
  }
}
```

and this statement:

```cheby
let guard p = e else {
  b…
}
rest…
```

is equivalent to

```cheby
case e {
  p => {
    rest…
  }
  _ => {
    b…
  }
}
```

- The condition of a `guard` must have type `Bool` (D-1341).
- The pattern of a `let guard` may be refutable. An irrefutable pattern is a warning, because the `else` block could never run ([§6.1](06-patterns.md#61-pattern-syntax)) (D-1341).
- The optional type annotation of a `let guard` constrains the expression's type, as in `let`.
- The names of the pattern are bound in the rest of the block only. They are not visible in `e` or in the `else` block. They follow the no-shadowing rule ([§5.2](#52-let-bindings)).
- The `else` block is a block, so its braces are required. It cannot read the value that failed to match, so a failure that needs that value is written with `case` or `use` (D-1341).
- A `let guard` has no `when`. A further condition is a `guard` on the next line, which also gives it its own `else` block (D-1341).
- If nothing follows the guard, the rest of the block is empty and its value is `Nil`, as with `use`, so the `else` block must have type `Nil` too.

### 5.18.2 Types

The `else` block and the rest of the block must have the same type, which is the type of the enclosing block. An expected type passes into both ([§3.12.5](03-types.md#3125-expected-types-and-conversions)).

They are checked in source order: the condition or expression, then the `else` block, then the rest of the block (D-1341). Without an expected type, the `else` block fixes the type unless its type is `Never`, as the first arm of a `case` does ([§5.9](#59-case-expressions)).

### 5.18.3 What a guard leaves

A guard leaves its enclosing block and nothing further (D-1340). In the body block of a function, that gives the function's result. In any other block, it gives that block's value, and evaluation goes on after the block:

```cheby
fn describe(count: Int) -> String {
  let label = {
    guard count > 0 else {
      "none"
    }
    "{count} items"
  }
  "found {label}"
}
```

`describe(0)` returns `"found none"`.

The rest of a block after a `use` is a callback, so a guard there gives the callback's result ([§5.10](#510-use)). With `result::try` that becomes the result of the function, and with `list::try_fold` the fold goes on:

```cheby
fn total_of_positives(xs: List<Int>) -> Result<Int, String> {
  use sum, x <- list::try_fold(xs, 0)
  guard x >= 0 else {
    Ok(sum)
  }
  Ok(sum + x)
}
```

`total_of_positives([1, -5, 2])` returns `Ok(3)`. The `else` block skips `-5`, and the fold goes on with `2`.

_Note:_ a guard is a `case`, so unlike a `use`, it creates no closure. It suits code on a hot path as well as code that exits early.
