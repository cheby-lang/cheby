# Appendix A. Grammar

This appendix collects the complete grammar of Cheby. Chapter snippets are excerpts of it ([README](README.md#grammar-notation)). Token classes (`LOWER`, `UPPER`, `INT`, `FLOAT`, `STRING`, `RAW_STRING`, `NL`) are defined in [chapter 2](02-lexical-structure.md). `NL` tokens are produced by the lexer and ignored by the parser where a line continues, as described in [§2.8](02-lexical-structure.md#28-newlines-and-statement-separation) (D-231). The rules below show `NL` only where it is significant, so newlines inside `( )`, `[ ]` and the `< >` of `type_args`, `type_params` and `plain_params` need no `[ NL ]`.

Operator precedence is given by the layered `expr` rules below and summarized in [§5.4.1](05-expressions.md#541-precedence-and-associativity) (D-108).

## A.1 Modules

```ebnf
module          = { module_doc NL }
                  { inner_attribute NL }                  (* after module docs, before imports, D-141, D-201 *)
                  { import_decl NL }                      (* all imports before all items, D-143 *)
                  { item NL } ;                           (* the end of the file stands for the last NL, D-426 *)
module_doc      = "//!" text ;                            (* §2.2 *)
inner_attribute = "@!" LOWER [ "(" [ attr_arg { "," attr_arg } [ "," ] ] ")" ] ;   (* only @!target(...), D-141; the name may be a reserved word, D-435 *)

import_decl     = "import" module_path [ "as" LOWER ]
                | "import" module_path "::" "{" [ NL ] import_item { "," [ NL ] import_item } [ "," ] [ NL ] "}" ;
module_path     = LOWER { "::" LOWER } ;
import_item     = LOWER [ "as" LOWER ]
                | UPPER [ "as" UPPER ] ;
```

The lexer drops `NL` tokens at the start and at the end of a file, as it does after `{` and before `}` ([§2.8](02-lexical-structure.md#28-newlines-and-statement-separation)). The end of the file then ends the last line, so a file need not end with a newline (D-426).

## A.2 Items

```ebnf
item            = { doc_comment NL } { attribute NL } item_body ;   (* doc comments before attributes, D-434 *)
doc_comment     = "///" text ;
attribute       = "@" LOWER [ "(" [ attr_arg { "," attr_arg } [ "," ] ] ")" ] ;   (* the name may be a reserved word, D-435 *)
attr_arg        = LOWER | STRING ;

item_body       = fn_decl
                | type_decl
                | alias_decl
                | const_decl
                | interface_decl
                | test_decl ;

visibility      = "pub" | "priv" ;                        (* default: package-visible, D-162 *)

fn_decl         = [ visibility ] "fn" LOWER [ type_params ] "(" [ params ] ")" [ "->" type ]
                  ( [ block ] | contracts [ NL block ] ) ;                        (* D-2328 *)
contracts       = NL contract_clause { NL contract_clause } ;
contract_clause = requires_clause | ensures_clause | decreases_clause ;
requires_clause = "requires" expr [ "as" expr ] ;                                (* Bool condition, String message *)
ensures_clause  = "ensures" pattern "=>" expr [ "as" expr ] ;                    (* irrefutable pattern, D-2329 *)
decreases_clause = "decreases" expr ;                                            (* read by cheby verify only, D-2351 *)
type_params     = "<" type_param { "," type_param } [ "," ] ">" ;
type_param      = UPPER [ ":" bound ] ;
bound           = interface_ref { "+" interface_ref } ;
interface_ref   = [ LOWER "::" ] UPPER ;
params          = param { "," param } [ "," ] ;
param           = LOWER ":" type ;

type_decl       = [ "pub" [ "exposed" ] | "priv" ] "type" UPPER [ plain_params ] [ type_body [ NL invariant_clause ] ] ;   (* exposed requires pub, D-150 *)
invariant_clause = "invariant" pattern "=>" expr [ "as" expr ] ;                 (* irrefutable pattern, D-2335 *)
plain_params    = "<" UPPER { "," UPPER } [ "," ] ">" ;
type_body       = "{" [ NL ] variant { "," [ NL ] variant } [ "," ] [ NL ] "}"
                | "{" [ NL ] field { "," [ NL ] field } [ "," ] [ NL ] "}" ;   (* single-variant shorthand, §4.3.3 *)
variant         = { doc_comment NL } variant_body ;              (* D-211 *)
variant_body    = UPPER
                | UPPER "(" type { "," type } [ "," ] ")"
                | UPPER "{" [ NL ] field { "," [ NL ] field } [ "," ] [ NL ] "}" ;
field           = { doc_comment NL } LOWER ":" type ;           (* D-211 *)

alias_decl      = [ visibility ] "type" UPPER [ plain_params ] "=" type [ [ NL ] refinement ] ;   (* refined alias, D-2521 *)
refinement      = "where" pattern "=>" expr [ "as" expr ] ;                      (* irrefutable pattern, D-2521 *)

const_decl      = [ visibility ] "const" LOWER ":" type "=" expr ;

interface_decl  = [ visibility ] "interface" UPPER [ ":" bound ]
                  [ "{" [ NL ] [ interface_fn { NL interface_fn } ] [ NL ] "}" ] ;   (* D-427 *)
interface_fn    = { doc_comment NL } "fn" LOWER "(" [ params ] ")" [ "->" type ] [ contracts ] ;   (* doc comments: D-227; names and contracts: D-2572, D-2573 *)

test_decl       = "test" STRING block ;                   (* no visibility *)
```

Notes:

- An item without `pub` or `priv` is visible to every module of its package. `pub` makes it visible to other packages, and `priv` restricts it to its own module (D-162).

- A `type_decl` without a body is an external type ([§12.5.3](12-targets-and-ffi.md#1253-external-types)). It may have an `@external` attribute, which names its drop function, and needs none (D-491).
- An `fn_decl` without a block requires an `@external` attribute ([§12.5](12-targets-and-ffi.md#125-foreign-functions)).
- A contract clause starts a line of its own, so it never stands on the line of the signature, and the body after clauses starts a line too. An `invariant_clause` starts the line after the type body's `}` (D-2549). A clause on the line before it, and a body on a clause's line, are each one compile error, and the rest of the declaration still parses (D-2582).
- A clause that its declaration does not take is one compile error, and the rest of the declaration still parses: an `invariant_clause` after a function, a `requires_clause`, `ensures_clause` or `decreases_clause` after a type body, a second `invariant_clause`, a `decreases_clause` on an `interface_fn` (D-2573), and any clause after a `type_decl` without a body or an `alias_decl`. So is an `as` message after a `decreases_clause` (D-2583).
- The `refinement` of an `alias_decl` stands on the alias's line or starts the next one (D-2549). An alias with a `refinement` is a refined alias ([§4.4.1](04-declarations.md#441-refined-aliases)). A second `refinement`, and one after a `type_decl`, are each one compile error, and the rest of the declaration still parses (D-2674).
- The two `type_body` forms are told apart by the first token after any doc comments: `UPPER` starts variants, `LOWER ":"` starts fields.
- Newlines inside `{ … }` of type bodies are allowed only where the rules show `[ NL ]`, so variants and fields may be written one per line with commas.
- A positional variant has at least one type and a named-field variant at least one field. `Foo()` and `Foo {}` are compile errors, and a variant without fields is written `Foo` (D-437).
- No attribute may come before a `variant`, a `field` or an `interface_fn`. A run of attributes there is one compile error, and the member after it still parses (D-461, D-514).
- An `interface_decl` has no type parameters. A `<…>` list after its name is one compile error, and the rest of the declaration still parses (D-165, D-495).
- A `param` of an `interface_fn` is a name and a type. A type alone, as in `fn area(Self) -> Float`, is one compile error for each such parameter, and the rest of the declaration still parses (D-2572, D-2809).

## A.3 Types

```ebnf
type            = path_type
                | tuple_type
                | fn_type
                | dyn_type
                | "Self" ;                                (* only inside interface_decl *)
path_type       = [ LOWER "::" ] UPPER [ type_args ] ;
type_args       = "<" type { "," type } [ "," ] ">" ;
tuple_type      = "(" type "," type { "," type } [ "," ] ")" ;
fn_type         = "fn" "(" [ type { "," type } [ "," ] ] ")" [ "->" type ] ;
dyn_type        = "dyn" interface_ref ;
```

In type contexts, a `>>` token is split into two `>` tokens, and a `>=` token into `>` and `=` ([§2.6](02-lexical-structure.md#26-operators-and-punctuation), D-430).

There is no parenthesized type. `(T)` is a `tuple_type` with one element and a compile error, like `()` and `(T,)` (D-076, D-436).

## A.4 Blocks and statements

```ebnf
block           = "{" [ NL ] [ stmt { NL stmt } ] [ NL ] "}" ;
stmt            = let_stmt
                | let_assert_stmt
                | let_guard_stmt
                | use_stmt
                | assert_stmt
                | guard_stmt
                | local_fn
                | expr ;

let_stmt        = "let" pattern [ ":" type ] "=" expr ;
let_assert_stmt = "let" "assert" pattern [ ":" type ] "=" expr [ "as" expr ] ;   (* String message, D-159 *)
let_guard_stmt  = "let" "guard" pattern [ ":" type ] "=" expr "else" block ;       (* D-1340 *)
use_stmt        = "use" [ use_binder { "," use_binder } ] "<-" expr ;
use_binder      = pattern [ ":" type ] ;
assert_stmt     = "assert" expr [ "as" expr ] ;                                  (* String message, D-160 *)
guard_stmt      = "guard" expr "else" block ;                                    (* Bool condition, D-1340 *)
local_fn        = "fn" LOWER "(" [ closure_params ] ")" [ "->" type ] ( block | contracts NL block ) ;   (* D-2336 *)
```

A `use_stmt` consumes the rest of its block ([§5.10](05-expressions.md#510-use)).

## A.5 Expressions

Rules are listed from lowest to highest precedence. `a { op b }` means left-associative. Comparison is non-associative.

```ebnf
expr            = or_expr ;
or_expr         = and_expr { "||" and_expr } ;
and_expr        = cmp_expr { "&&" cmp_expr } ;
cmp_expr        = pipe_expr [ cmp_op pipe_expr ] ;               (* non-chaining, D-108 *)
cmp_op          = "==" | "!=" | "<" | "<=" | ">" | ">=" ;
pipe_expr       = bor_expr { "|>" bor_expr } ;
bor_expr        = bxor_expr { "|" bxor_expr } ;
bxor_expr       = band_expr { "^" band_expr } ;
band_expr       = shift_expr { "&" shift_expr } ;
shift_expr      = add_expr { ( "<<" | ">>" ) add_expr } ;
add_expr        = mul_expr { ( "+" | "-" ) mul_expr } ;
mul_expr        = unary_expr { ( "*" | "/" | "%" ) unary_expr } ;
unary_expr      = ( "-" | "!" ) unary_expr
                | postfix ;
postfix         = primary { call_suffix | field_suffix } ;
call_suffix     = "(" [ arg { "," arg } [ "," ] ] ")" ;
arg             = expr | "_" ;                                  (* at most one "_" per argument list, not the only argument; it belongs to this call, §5.6, D-202, D-245 *)
field_suffix    = "." LOWER ;                                  (* no tuple index, D-241 *)

primary         = literal
                | path_expr
                | constructor
                | record_update
                | tuple
                | "(" expr ")"
                | list
                | block
                | closure
                | case_expr
                | panic_expr
                | todo_expr ;

literal         = INT | FLOAT | STRING | RAW_STRING ;
path_expr       = [ LOWER "::" ] ( LOWER | UPPER ) [ "::" type_args ]
                | [ LOWER "::" ] UPPER "::" LOWER ;             (* interface function, Show::show, D-173 *)
constructor     = ctor_path "{" [ NL ] [ field_init { "," [ NL ] field_init } [ "," ] ] [ NL ] "}" ;
record_update   = ctor_path "{" [ NL ] ".." expr { "," [ NL ] field_init } [ "," ] [ NL ] "}" ;   (* type name, may be qualified, D-156, D-429 *)
ctor_path       = [ LOWER "::" ] UPPER ;
field_init      = field_path [ ":" expr ] ;
field_path      = LOWER { "." LOWER } ;   (* more than one name only in a record update, D-1638, D-1643 *)
tuple           = "(" expr "," expr { "," expr } [ "," ] ")" ;
list            = "[" [ list_item { "," list_item } [ "," ] ] "]" ;
list_item       = expr | ".." expr ;                            (* any number of spreads, anywhere, D-157 *)
closure         = "fn" "(" [ closure_params ] ")" [ "->" type ] block ;
closure_params  = closure_param { "," closure_param } [ "," ] ;
closure_param   = pattern [ ":" type ] ;                       (* irrefutable, D-242 *)
panic_expr      = "panic" [ "as" expr ] ;                      (* D-161 *)
todo_expr       = "todo" [ "as" expr ] ;                       (* D-161 *)

case_expr       = "case" subjects "{" [ NL ] case_arm { NL case_arm } [ NL ] "}"
                | "case" "{" [ NL ] cond_arm { NL cond_arm } [ NL ] "}" ;
subjects        = subject_expr { "," subject_expr } ;
case_arm        = pattern { "," pattern } [ "when" expr ] "=>" expr ;
cond_arm        = ( expr | "_" ) "=>" expr ;                    (* last arm must be "_", and only the last, D-109, D-439 *)
```

Notes:

- A unit or positional constructor used as a value (`None`, `Some(1)`, `Some`) parses as `path_expr` followed by an optional `call_suffix`.
- An interface function call (`Show::show(x)`, `shape::Shape::area(x)`) parses as the interface-function form of `path_expr` followed by a `call_suffix` (D-173). After `UPPER "::"`, a `LOWER` token selects this form and `<` selects `type_args`.
- The message after `as` in `panic_expr`, `todo_expr`, `assert_stmt` and `let_assert_stmt` is a `String` expression (D-159, D-160, D-161).
- `subject_expr` is `expr` with two restrictions ([§5.9.6](05-expressions.md#596-parsing-subjects)): an `UPPER` path followed by `{` ends the subject instead of starting a `constructor` or `record_update`, and a subject cannot start with `{`. Both restrictions apply to every subject, not only the first. Parenthesize to use either form. `subjects` has no trailing comma (D-639).
- `-` written directly before an `INT` or `FLOAT` literal is treated as a negative literal for typing ([§5.3.1](05-expressions.md#531-negative-literals)). Whitespace or a comment between a unary `-` and an `INT` or `FLOAT` is a compile error, here and in `literal_pat` (D-470).
- In `cmp_expr`, a second comparison operator is a compile error with a suggestion, not a parse of a different expression.

## A.6 Patterns

```ebnf
pattern         = alt_pattern [ "as" LOWER ] ;
alt_pattern     = primary_pat { "|" primary_pat } ;
primary_pat     = "_"
                | LOWER
                | literal_pat
                | ctor_pattern
                | tuple_pattern
                | list_pattern
                | "(" pattern ")" ;
literal_pat     = [ "-" ] INT | STRING | RAW_STRING ;           (* no interpolation *)
ctor_pattern    = ctor_path
                | ctor_path "(" pattern { "," pattern } [ "," ] ")"
                | ctor_path "{" [ field_pats ] "}" ;
field_pats      = field_pat { "," field_pat } [ "," ".." ] [ "," ]
                | ".." ;
field_pat       = LOWER [ ":" pattern ] ;
tuple_pattern   = "(" pattern "," pattern { "," pattern } [ "," ] ")" ;
list_pattern    = "[" [ list_pat_item { "," list_pat_item } [ "," ] ] "]" ;
list_pat_item   = pattern | ".." [ LOWER ] ;                    (* at most one spread, in any position, D-158 *)
```

Notes:

- `as` follows a whole `alt_pattern` and comes at most once, so `A as x | B` and `p as a as b` are compile errors. Parentheses put an `as` pattern anywhere a pattern may stand (D-438).
- A positional `ctor_pattern` has at least one sub-pattern, so `Some()` is a compile error (D-437).
- The `..` of `field_pats` takes no name: `P { x, ..rest }` is a compile error ([§6.4](06-patterns.md#64-constructor-patterns)).

## A.7 String literals

```ebnf
STRING          = '"' { string_char | escape | interpolation } '"' ;
RAW_STRING      = "r" { "#" } '"' { any character } '"' { "#" } ;
                  (* D-130: the literal ends at the first '"' followed by as many "#" as
                     were written after "r", so r"..." cannot contain '"',
                     r#"..."# cannot contain '"#', and so on *)
escape          = "\n" | "\t" | "\r" | "\\" | '\"' | "\{" | "\u{" hex_digit { hex_digit } "}" ;
interpolation   = "{" LOWER { "." LOWER } [ ":?" ] "}" ;
string_char     = any character except '"', "\" and "{" ;
```

## A.8 Numeric literals

```ebnf
INT             = DEC_INT | HEX_INT | BIN_INT | OCT_INT ;        (* OCT_INT: D-129 *)
DEC_INT         = "0" | nonzero_digit { digit | "_" } ;
HEX_INT         = "0x" hex_digit { hex_digit | "_" } ;
BIN_INT         = "0b" bin_digit { bin_digit | "_" } ;
OCT_INT         = "0o" oct_digit { oct_digit | "_" } ;
FLOAT           = DEC_INT "." digit { digit | "_" } [ exponent ]
                | DEC_INT exponent ;
exponent        = ( "e" | "E" ) [ "+" | "-" ] digit { digit | "_" } ;
```

## A.9 Identifiers and keywords

```ebnf
LOWER           = ( "a"…"z" | "_" ) { "a"…"z" | "0"…"9" | "_" } ;   (* not "_" alone, not a keyword *)
UPPER           = "A"…"Z" { "A"…"Z" | "a"…"z" | "0"…"9" } ;
```

Identifiers are ASCII only (D-127). `LOWER` excludes keywords. A reserved word that is not a keyword, or a word that breaks the case rules, is read as an identifier, and the error is reported where the name is bound or declared, or at a use that nothing binds (D-424, D-469).

Keywords ([§2.4](02-lexical-structure.md#24-keywords)):

```
as  assert  case  const  decreases  dyn  else  ensures  exposed  fn  guard
import  interface  invariant  let  panic  priv  pub  requires  test  todo
type  use  when  where
```

Reserved words, which have no meaning but cannot be used as identifiers (D-128, D-240, D-2338):

```
if  for  while  loop  break  continue  return  mut  impl
trait  struct  enum  match  async  await  macro  self  super  yield
go  pure  ghost  lemma  forall
```

Reserved `UPPER` identifier: `Self`.
