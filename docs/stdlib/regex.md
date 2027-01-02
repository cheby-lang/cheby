# `std::regex`

Regular expressions: finding, splitting and replacing the parts of a text that a pattern describes (D-3294). In the form `cheby doc` prints:

```cheby
pub type Regex

pub exposed type Options {
  ignore_case: Bool,
  multi_line: Bool,
  dot_all: Bool,
  verbose: Bool,
  backtracking: Bool,
}

pub exposed type Match {
  text: String,
  start: Int,
  end: Int,
  groups: List<Option<Group>>,
}

pub exposed type Group {
  name: Option<String>,
  text: String,
  start: Int,
  end: Int,
}

pub type Error
```

- **`Regex`.** A compiled pattern. It is opaque and plain data: it can be sent to another fiber, and a constant may hold it. Write a pattern that the program has as a constant with [`literal`](#literal), so that a mistake in it is a compile error and nothing is compiled at run time (D-3296). Two are `==` when they have the same pattern and the same options, and the debug text is `<Regex a+>` (D-3294).
- **Linear time.** A search takes time linear in the length of the text, whatever the pattern and the text are, so both may come from outside. Backreferences and lookaround cannot promise that, so they need the option `backtracking` (D-3295). Functions that find every match make one search for each, and a pattern whose every search reads to the end of the text, such as `a.*b|a`, takes quadratic time over all of them.
- **With `backtracking`.** A pattern that has no backreference and no lookaround still takes linear time. Any other may take exponential time, so a match that takes more than 10,000,000 steps, with 100 more for each place where it was tried, is a panic. Both targets count the same steps (D-3295).
- **Which match is found.** The one that starts first. Among those that start at the same place it is the one that the pattern prefers: an earlier alternative, and as much as possible for a quantifier, or as little for a lazy one. That is the rule of Perl, RE2 and Rust (D-3295).
- **`Match` and `Group`.** `start` and `end` are positions in code points, the bounds that [`string::slice`](string.md#slice) takes. `groups` has an element for each group of the pattern, in the order of their `(`, so a list pattern takes them apart. A group that took no part in the match is `None`, and one in a repetition has its last value (D-3298, D-3302).
- **Errors.** `Error` is opaque. It satisfies `Show` through [`show`](#show), and two errors are `==` when their texts are. [`position`](#position) gives the place, and [`is_needs_backtracking`](#is_needs_backtracking) and [`is_too_large`](#is_too_large) tell the two kinds that a program may act on (D-304, D-3301).
- **Limits.** A count is at most 1,000, groups nest at most 250 deep, and a compiled pattern has at most 65,536 instructions. `(a{1000}){1000}` is an error (D-3301).
- **Kernels.** Parsing and compiling a pattern are Cheby. Two private kernels search and cut, in Rust on native and in `./regex.mjs` on JS. They give the same results on every target, with the version of Unicode that `std::string` has, so every function runs in constants (D-3294, D-3304).
- **Tier.** The module is in tier 4, and gates neither M6 nor 1.0 (D-3294).

The costs are informative. Compiling takes time and memory linear in the size of the program. A search takes O(n · m) for a text of length n and a program of m instructions, and much less where the next match can be looked for by its first characters.

## Patterns

Write a pattern as a raw string, `r"\d+"`, where a `\` and a `{` stand for themselves.

| Syntax                               | Matches                                                                    |
| ------------------------------------ | -------------------------------------------------------------------------- |
| `a`                                  | the character itself, unless it is one of `\ . + * ? ( ) [ { \| ^ $`       |
| `.`                                  | any character but `\n`, and that too with the flag `s`                     |
| `[abc]`, `[a-z]`, `[^a-z]`           | one character of a class, or one outside it                                |
| `[[:alpha:]]`, `[[:^alpha:]]`        | a POSIX class of ASCII, inside another class                               |
| `\d`, `\w`, `\s`                     | `[0-9]`, `[0-9A-Za-z_]`, and a space or U+0009 to U+000D                   |
| `\D`, `\W`, `\S`                     | what `\d`, `\w` and `\s` do not                                            |
| `\p{Greek}`, `\P{Greek}`, `\pL`      | a character with a property of Unicode, or without it                      |
| `xy`, `x\|y`                         | `x` then `y`, or one of them                                               |
| `x*`, `x+`, `x?`                     | any number of `x`, at least one, at most one; as many as possible          |
| `x{3}`, `x{3,}`, `x{3,5}`            | three, at least three, three to five                                       |
| `x*?`, `x+?`, `x??`, `x{3,5}?`       | the same, as few as possible                                               |
| `(x)`, `(?<name>x)`, `(?P<name>x)`   | a group, which the match reports                                           |
| `(?:x)`                              | `x` without a group                                                        |
| `^`, `$`                             | the start and the end of the text, and of each line with the flag `m`      |
| `\A`, `\z`                           | the start and the end of the text                                          |
| `\b`, `\B`                           | a place with `\w` on one side only, and any other place                    |
| `(?i)`, `(?i:x)`, `(?-i)`            | a flag, to the end of the group around it, for `x` alone, and switched off |
| `\n \r \t \f \v`                     | the control characters                                                     |
| `\x41`, `\x{41}`, `\u0041`, `\u{41}` | a character by its number                                                  |
| `\.`, `\-`, and so on                | any character of ASCII that is no letter and no digit                      |
| `\1`, `\k<name>`                     | what a group matched; needs `backtracking`                                 |
| `(?=x)`, `(?!x)`                     | a place before `x`, or not before it; needs `backtracking`                 |
| `(?<=x)`, `(?<!x)`                   | a place after `x`, or not after it; needs `backtracking`                   |

- **Flags.** `i`, `m`, `s` and `x` are the options `ignore_case`, `multi_line`, `dot_all` and `verbose`, and several can stand together, as in `(?im-s)`. With `x`, white space and comments from `#` to the end of the line are skipped outside classes (D-3296).
- **Either case.** With `i`, characters match when Unicode's simple case folding makes them equal, so `(?i)σ` matches `ς`. It changes characters, ranges, properties and POSIX classes, but not `\d`, `\w` and `\s`, and it comes before a `^` or a `\P` turns a class around (D-3297, D-3304).
- **Properties.** `\p{…}` takes a general category, such as `L` or `Uppercase_Letter`, a script, such as `Greek`, or a binary property that ECMAScript has, such as `Alphabetic`, and also `Any`, `ASCII` and `Assigned`, each by its long or its short name in exact case. `General_Category=`, `gc=`, `Script=` and `sc=` may stand before a name (D-3297).
- **Strict.** What has no meaning is an error: an unknown escape such as `\q`, a second quantifier as in `a**`, and a `{` that starts no count. In a class, a `]` right at the start is a character, a `[` is one unless a `:` follows it, and a `-` is one at either end (D-3302, D-3304).
- **Backreferences.** A reference to a group that has no value yet does not match (D-3302). `\1` takes every digit that follows, and with the flag `i` the text may come again in another case.

```cheby
test "flags in a pattern" {
  let fox = regex::literal(r"(?i)fox")
  assert regex::is_match("The Quick Brown FOX", fox)
  let lines = regex::find_all("a1\nb2", regex::literal(r"(?m)^\w"))
  assert list::map(lines, fn(m) { m.text }) == ["a", "b"]
}

test "a pattern with comments" {
  let time = regex::literal(
    r"(?x)
      (\d\d) : (\d\d)  # hours and minutes
      (?: : (\d\d) )?   # seconds
    ",
  )
  let assert Some(m) = regex::find("at 12:30", time)
  let assert [Some(hours), Some(minutes), None] = m.groups
  assert (hours.text, minutes.text) == ("12", "30")
}

test "properties of Unicode" {
  let upper = regex::literal(r"\p{Lu}")
  let found = regex::find_all("Élan Жук x", upper)
  assert list::map(found, fn(m) { m.text }) == ["É", "Ж"]
}
```

## Making a regex

### `literal`

```cheby
pub fn literal(pattern: String) -> Regex
```

Compiles `pattern`, and panics at the place of the call when it is wrong, with a message such as ``the pattern `a(` is wrong: unclosed group at 1``. In a constant that is a compile error, E0075 (D-3296).

```cheby
const number: regex::Regex = regex::literal(r"-?\d+")

test "literal is for a pattern of the program" {
  assert regex::is_match("room 12", number)
}
```

### `literal_with`

```cheby
pub fn literal_with(pattern: String, options: Options) -> Regex
```

[`literal`](#literal) with options (D-3296).

```cheby
test "literal_with takes options" {
  let lines = regex::Options { ..regex::default_options, multi_line: True }
  let heading = regex::literal_with("^# .*$", lines)
  let assert [first, second] = regex::find_all("# One\ntext\n# Two", heading)
  assert (first.text, second.text) == ("# One", "# Two")
}
```

### `parse`

```cheby
pub fn parse(pattern: String) -> Result<Regex, Error>
```

Compiles `pattern`, for one that comes from outside (D-3296).

```cheby
test "parse gives an error for a wrong pattern" {
  let assert Ok(word) = regex::parse(r"\b\w+\b")
  assert regex::is_match("one two", word)
  let assert Err(error) = regex::parse("a(b")
  assert "{error}" == "unclosed group at 1"
}
```

### `parse_with`

```cheby
pub fn parse_with(pattern: String, options: Options) -> Result<Regex, Error>
```

[`parse`](#parse) with options (D-3296).

```cheby
test "parse_with allows backreferences" {
  let options = regex::Options { ..regex::default_options, backtracking: True }
  let assert Ok(doubled) = regex::parse_with(r"\b(\w+) \1\b", options)
  assert regex::is_match("it is is here", doubled)
  assert !regex::is_match("it is here", doubled)
}
```

### `default_options`

```cheby
pub const default_options: Options = Options {
  ignore_case: False,
  multi_line: False,
  dot_all: False,
  verbose: False,
  backtracking: False,
}
```

The options of `parse` and `literal`: all of them `False`. Write others as an update of it, so that a later option changes nothing (D-3296).

```cheby
test "default_options is updated" {
  let options = regex::Options { ..regex::default_options, ignore_case: True }
  assert regex::is_match("CHEBY", regex::literal_with("cheby", options))
}
```

### `escape`

```cheby
pub fn escape(text: String) -> String
```

Returns a pattern that matches `text` and nothing else, also with the flag `x` and inside a larger pattern. It writes a `\` before the characters that a pattern or a class gives a meaning, `\ . + * ? ( ) [ ] { } | ^ $ # -` and the space, and the white space of ASCII as `\n` and so on. A `&` and a `~` stay (D-3299, D-3304).

```cheby
test "escape makes a pattern of a text" {
  assert regex::escape("1+1") == r"1\+1"
  let sum = regex::literal(regex::escape("1+1 (one)") + "!")
  assert regex::is_match("1+1 (one)!", sum)
}
```

## Searching

### `is_match`

```cheby
pub fn is_match(text: String, regex: Regex) -> Bool
```

Tells whether `regex` matches anywhere in `text`. It is the cheapest question, since it stops at the first place where a match is certain (D-3299).

```cheby
test "is_match looks anywhere in the text" {
  let digit = regex::literal(r"\d")
  assert regex::is_match("room 12", digit)
  assert !regex::is_match("room", digit)
}
```

### `find`

```cheby
pub fn find(text: String, regex: Regex) -> Option<Match>
```

Returns the first match (D-3299).

```cheby
test "find gives the first match" {
  let number = regex::literal(r"\d+")
  assert regex::find("é 12, 345", number) ==
    Some(regex::Match { text: "12", start: 2, end: 4, groups: [] })
  assert regex::find("none", number) == None
}
```

### `match_whole`

```cheby
pub fn match_whole(text: String, regex: Regex) -> Option<Match>
```

Returns the match of `regex` with the whole of `text`, or `None`. An alternative that matches less is passed over for one that matches all (D-3299).

```cheby
test "match_whole takes the whole text" {
  let word = regex::literal("a|ab")
  let assert Some(m) = regex::match_whole("ab", word)
  assert m.text == "ab"
  assert regex::match_whole("abc", word) == None
}
```

### `find_all`

```cheby
pub fn find_all(text: String, regex: Regex) -> List<Match>
```

Returns every match, in order. They do not overlap, and there is no empty match right after another one (D-3299).

```cheby
test "find_all gives every match" {
  let number = regex::literal(r"\d+")
  let found = regex::find_all("3 of 14", number)
  assert list::map(found, fn(m) { m.text }) == ["3", "14"]
  let some_a = regex::find_all("baaa", regex::literal("a*"))
  assert list::map(some_a, fn(m) { m.text }) == ["", "aaa"]
}
```

### `named`

```cheby
pub fn named(m: Match, name: String) -> Option<Group>
```

Returns the group of `m` with the name `name`, or `None` when it took no part in the match or the pattern has no such group (D-3298).

```cheby
test "named finds a group by its name" {
  let pair = regex::literal(r"(?<key>\w+)=(?<value>\w*)")
  let assert Some(m) = regex::find("size=12", pair)
  let assert Some(value) = regex::named(m, "value")
  assert (value.text, value.start) == ("12", 5)
  assert regex::named(m, "unit") == None
}
```

## Splitting

### `split`

```cheby
pub fn split(text: String, regex: Regex) -> List<String>
```

Splits `text` at every match and returns the parts between, without the matches. An empty match at either end of `text` cuts nothing, so an empty pattern gives the code points, as [`string::split`](string.md#split) does. The empty text gives `[""]` (D-3299, D-3304).

```cheby
test "split cuts at every match" {
  let comma = regex::literal(r"\s*,\s*")
  assert regex::split("a , b,c", comma) == ["a", "b", "c"]
  assert regex::split(",a", comma) == ["", "a"]
  assert regex::split("abc", regex::literal("")) == ["a", "b", "c"]
}
```

### `split_once`

```cheby
pub fn split_once(text: String, regex: Regex) -> Option<(String, String)>
```

Splits `text` at the first place where `split` would, and returns what is before and after it (D-3299).

```cheby
test "split_once cuts once" {
  let sign = regex::literal(r"\s*[=:]\s*")
  assert regex::split_once("key = a=b", sign) == Some(("key", "a=b"))
  assert regex::split_once("key", sign) == None
}
```

## Replacing

### `replace`

```cheby
pub fn replace(text: String, regex: Regex, replacement: String) -> String
```

Replaces every match with `replacement`, in which no character is special (D-3300).

```cheby
test "replace inserts a text as it is" {
  let digits = regex::literal(r"\d+")
  assert regex::replace("a1b22", digits, "$0") == "a$0b$0"
  assert regex::replace("abc", regex::literal(""), "-") == "-a-b-c-"
}
```

### `replace_first`

```cheby
pub fn replace_first(text: String, regex: Regex, replacement: String) -> String
```

Replaces the first match with `replacement` (D-3300).

```cheby
test "replace_first replaces one match" {
  assert regex::replace_first("a1b22", regex::literal(r"\d+"), "#") == "a#b22"
  assert regex::replace_first("ab", regex::literal(r"\d+"), "#") == "ab"
}
```

### `replace_with`

```cheby
pub fn replace_with(text: String, regex: Regex, f: fn(Match) -> String) -> String
```

Replaces every match with what `f` gives for it. `f` is called once for each, front to back (D-3300).

```cheby
test "replace_with calls a function" {
  let word = regex::literal(r"\b[a-z]")
  let title = regex::replace_with("war and peace", word, fn(m) { string::uppercase(m.text) })
  assert title == "War And Peace"
}
```

### `replace_template`

```cheby
pub fn replace_template(text: String, regex: Regex, template: String) -> String
```

Replaces every match with `template`, in which `$1`, `$<1>` and `$<name>` stand for a group, `$0` for the whole match, and `$$` for a dollar. `$12` is group 12, so write `$<1>2` for group 1 and a 2. A group that took no part is `""` (D-3300).

- **Panics:** when `template` names a group that the pattern does not have, and for a `$` that starts no reference (D-3300).

```cheby
test "replace_template inserts groups" {
  let date = regex::literal(r"(?<year>\d+)-(?<month>\d+)")
  assert regex::replace_template("2027-01", date, "$2/$<year>") == "01/2027"
  assert regex::replace_template("2027-01", date, "$$$<1>0") == "$20270"
}
```

## Reading a regex and an error

### `source`

```cheby
pub fn source(regex: Regex) -> String
```

Returns the pattern as it was given (D-3299).

```cheby
test "source gives the pattern back" {
  assert regex::source(regex::literal("a+")) == "a+"
}
```

### `group_names`

```cheby
pub fn group_names(regex: Regex) -> List<Option<String>>
```

Returns the name of each group, in the order of their `(`, or `None` for one without (D-3299).

```cheby
test "group_names has one element for each group" {
  let pair = regex::literal(r"(?<key>\w+)=(\w+)")
  assert regex::group_names(pair) == [Some("key"), None]
}
```

### `show`

```cheby
pub fn show(error: Error) -> String
```

Returns what is wrong and where, such as `unclosed group at 3`. With it, `Error` satisfies `Show`, so an interpolation takes one (D-3301).

```cheby
test "show names the place" {
  let assert Err(error) = regex::parse("[a-z")
  assert "{error}" == "unclosed class at 0"
}
```

### `position`

```cheby
pub fn position(error: Error) -> Option<Int>
```

Returns where in the pattern the error is, in code points, or `None` for a pattern that is too large as a whole (D-3301).

```cheby
test "position counts code points" {
  let assert Err(error) = regex::parse("ab)")
  assert regex::position(error) == Some(2)
}
```

### `is_needs_backtracking`

```cheby
pub fn is_needs_backtracking(error: Error) -> Bool
```

Tells whether the pattern has a backreference or a lookaround, which only the option `backtracking` allows (D-3301).

```cheby
test "is_needs_backtracking tells of the option" {
  let assert Err(error) = regex::parse(r"(.)\1")
  assert regex::is_needs_backtracking(error)
}
```

### `is_too_large`

```cheby
pub fn is_too_large(error: Error) -> Bool
```

Tells whether the pattern is over one of the limits (D-3301).

```cheby
test "is_too_large tells of the limits" {
  let assert Err(error) = regex::parse(r"(a{1000}){1000}")
  assert regex::is_too_large(error)
}
```
