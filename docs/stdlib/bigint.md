# `std::bigint`

Integers of any size (D-2103).

```cheby
pub type BigInt
```

`BigInt` is opaque. It is not in the prelude, so a module names it as `bigint::BigInt` after `import std::bigint`.

- **Values.** No literal has type `BigInt`. A value comes from [`from_int`](#from_int), from the conversions of the sized types, from [`parse`](#parse), [`parse_base`](#parse_base) and [`find_all`](#find_all), or from arithmetic on other values (D-2103, ADR-0088).
- **Operators.** `add`, `sub`, `mul`, `div`, `rem`, `neg` and `compare` make `BigInt` satisfy `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg` and `Compare`, so `+`, `-`, `*`, `/`, `%`, unary `-` and the comparisons work on it (§8.7, D-2105, D-2108). Both operands are `BigInt`: `big + 1` is a type error, and `big + bigint::from_int(1)` is the sum. `show` makes it satisfy `Show`.
- **Nothing overflows.** There is no `checked_add`, `checked_sub`, `checked_mul`, `checked_neg` or `checked_pow` and no `wrapping_` function. Division by zero panics as it does on `Int`, and the `checked_` forms of the divisions return `Err(Nil)` for it. A result too large to allocate panics with `out of memory` (D-642, D-2108).
- **Equality, hashing and printing.** Two values are `==` exactly when they are the same number, and they hash alike. The debug text of a value is its decimal digits, as in `Some(123)`, through the standard-library-only attribute of D-342 (§3.13, D-2109).
- **Representation.** _Informative:_ a value within ±(2⁵³−1) holds an `Int`, on every target, and arithmetic on such values whose result surely fits uses the built-in operators. Any other value holds its magnitude in 64-bit limbs, and the runtime's kernels do the work (D-2104, D-2111).
- **Constants.** Every function of the module runs in constants, and a constant may hold a `BigInt` (D-2110).
- **Targets.** The kernels are in the runtime on native, and in `./bigint.mjs` over JS's `BigInt` on JS (D-2103).
- **Cost.** _Informative:_ addition, subtraction and comparison are O(n) in the number of limbs. Multiplication is O(n²) below 32 limbs per operand and O(n^1.59) above, by Karatsuba's method: call that M(n). Division is O(n m), and O(M(n) log n) by Burnikel and Ziegler's method when both the divisor and the quotient have at least 128 limbs (D-2111, D-2517). `show`, `to_base` and `to_digits` are O(M(n) log n) in the number of digits from 16 limbs, and `parse`, `parse_base` and `find_all` from 1024 limbs, by divide and conquer, and O(n²) below (D-2518). On JS the host's `BigInt` does the work.

```cheby
test "debug text is the digits" {
  let big = bigint::pow(bigint::from_int(2), 70)
  assert "{big:?}" == "1180591620717411303424"
  let found = Some(bigint::from_int(-3))
  assert "{found:?}" == "Some(-3)"
  assert "{big}" == "1180591620717411303424"
}

test "small and big forms of one value are equal" {
  let from_parts = bigint::pow(bigint::from_int(2), 60)
  assert from_parts == bigint::from_i64(1_152_921_504_606_846_976)
  assert from_parts - from_parts == bigint::from_int(0)
  let limit = bigint::from_int(int::max_safe)
  assert limit + bigint::from_int(1) - bigint::from_int(1) == limit
}
```

The constant of the last example:

```cheby
const googol: bigint::BigInt = bigint::pow(bigint::from_int(10), 100)

test "a constant may hold a BigInt" {
  assert bigint::show(googol / bigint::pow(bigint::from_int(10), 98)) == "100"
}
```

## Conversions

### `from_int`

```cheby
pub fn from_int(n: Int) -> BigInt
```

Returns `n` as a `BigInt`. `int::from_bigint` converts back (D-2106).

```cheby
test "from_int keeps the value" {
  assert bigint::show(bigint::from_int(42)) == "42"
  assert bigint::show(bigint::from_int(-7)) == "-7"
  assert bigint::from_int(0) == bigint::from_int(0)
}
```

### `from_i8` to `from_u64`

```cheby
pub fn from_i8(n: I8) -> BigInt
pub fn from_i16(n: I16) -> BigInt
pub fn from_i32(n: I32) -> BigInt
pub fn from_i64(n: I64) -> BigInt
pub fn from_u8(n: U8) -> BigInt
pub fn from_u16(n: U16) -> BigInt
pub fn from_u32(n: U32) -> BigInt
pub fn from_u64(n: U64) -> BigInt
```

Return `n` as a `BigInt`, exactly. `i64::from_bigint` and `u64::from_bigint` convert back, and `float::from_bigint` gives the nearest `Float` (D-2106).

```cheby
test "the sized types convert exactly" {
  assert bigint::show(bigint::from_i8(-128)) == "-128"
  assert bigint::show(bigint::from_i16(-32_768)) == "-32768"
  assert bigint::show(bigint::from_i32(-2_147_483_648)) == "-2147483648"
  assert bigint::show(bigint::from_i64(-9_223_372_036_854_775_808)) == "-9223372036854775808"
  assert bigint::show(bigint::from_u8(255)) == "255"
  assert bigint::show(bigint::from_u16(65_535)) == "65535"
  assert bigint::show(bigint::from_u32(4_294_967_295)) == "4294967295"
  assert bigint::show(bigint::from_u64(18_446_744_073_709_551_615)) == "18446744073709551615"
}
```

## Text

### `parse`

```cheby
pub fn parse(text: String) -> Result<BigInt, Nil>
```

Reads a `BigInt` written as an optional `-` and ASCII decimal digits, as `int::parse` does, with no limit on the number of digits (D-312, D-2109).

- **Fails:** `Err(Nil)` for any other text, including a `+`, spaces, `_` and an empty string.

```cheby
test "parse reads an optional minus and decimal digits" {
  assert bigint::parse("-007") == Ok(bigint::from_int(-7))
  assert bigint::parse("+42") == Err(Nil)
  assert bigint::parse(" 42") == Err(Nil)
  assert bigint::parse("1_000") == Err(Nil)
  assert bigint::parse("-") == Err(Nil)
  assert bigint::parse("") == Err(Nil)
  let assert Ok(big) = bigint::parse("123456789012345678901234567890")
  assert bigint::show(big) == "123456789012345678901234567890"
}
```

### `parse_base`

```cheby
pub fn parse_base(text: String, base: Int) -> Result<BigInt, Nil>
```

Reads a `BigInt` written in `base`, from 2 to 36, as an optional `-` and digits, with letters of either case above 9, as `int::parse_base` does (D-390, D-2109).

- **Fails:** `Err(Nil)` for a base outside 2 to 36 and for text that is not such a number, such as one with a `0x` prefix.

### `show`

```cheby
pub fn show(n: BigInt) -> String
```

Returns `n` in decimal, with a `-` when it is negative. It makes `BigInt` satisfy `Show` (D-2109).

### `to_base`

```cheby
pub fn to_base(n: BigInt, base: Int) -> Result<String, Nil>
```

Returns `n` written in `base`, from 2 to 36, in lowercase digits (D-390, D-2109).

- **Fails:** `Err(Nil)` for a base outside 2 to 36.

```cheby
test "to_base and parse_base use bases 2 to 36" {
  let assert Ok(big) = bigint::parse_base("ffffffffffffffffffff", 16)
  assert bigint::to_base(big, 16) == Ok("ffffffffffffffffffff")
  assert bigint::to_base(big, 10) == Ok("1208925819614629174706175")
  assert bigint::to_base(bigint::from_int(-5), 2) == Ok("-101")
  assert bigint::to_base(bigint::from_int(10), 1) == Err(Nil)
  assert bigint::parse_base("z", 36) == Ok(bigint::from_int(35))
  assert bigint::parse_base("12", 2) == Err(Nil)
}
```

### `find_all`

```cheby
pub fn find_all(text: String) -> List<BigInt>
```

Returns every integer written in `text`, in order, by the rules of `int::find_all`: a number is a run of the ASCII digits, and a `-` right before the run makes it negative unless the character before that `-` is a digit (D-1605, D-2109). Every run fits, so it never panics.

```cheby
test "find_all reads every integer, of any size" {
  let found = bigint::find_all("a=-3, b=99999999999999999999999 2-4")
  assert list::map(found, bigint::show) == ["-3", "99999999999999999999999", "2", "4"]
  assert bigint::find_all("none") == []
}
```

### `to_digits`

```cheby
pub fn to_digits(n: BigInt) -> List<Int>
```

Returns the decimal digits of `n`'s absolute value, from the most significant, so `to_digits(from_int(0))` is `[0]` (D-1654, D-2109).

```cheby
test "to_digits writes the digits of the absolute value" {
  assert bigint::to_digits(bigint::from_int(-120)) == [1, 2, 0]
  assert bigint::to_digits(bigint::from_int(0)) == [0]
  let big = bigint::pow(bigint::from_int(10), 20) + bigint::from_int(123)
  assert bigint::to_digits(big) == [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3]
}
```

## Comparison

### `compare`

```cheby
pub fn compare(a: BigInt, b: BigInt) -> Order
```

Orders two values. It makes `BigInt` satisfy `Compare`.

```cheby
test "compare orders by value" {
  let big = bigint::pow(bigint::from_int(10), 30)
  assert bigint::compare(big, bigint::from_int(1)) == Greater
  assert bigint::compare(-big, bigint::from_int(1)) == Less
  assert bigint::compare(big, bigint::pow(bigint::from_int(10), 30)) == Equal
  assert bigint::from_int(-2) < bigint::from_int(3)
  assert big >= big
}
```

### `min`, `max` and `clamp`

```cheby
pub fn min(a: BigInt, b: BigInt) -> BigInt
pub fn max(a: BigInt, b: BigInt) -> BigInt
pub fn clamp(n: BigInt, low: BigInt, high: BigInt) -> BigInt
```

As in `std::int`: `min` and `max` return `a` when the values are `Equal`, and `clamp` limits `n` to `low` to `high` and returns `low` when `low` is above `high` (D-654).

```cheby
test "min, max and clamp pick by value" {
  let big = bigint::pow(bigint::from_int(2), 80)
  let one = bigint::from_int(1)
  let ten = bigint::from_int(10)
  assert bigint::min(big, one) == one
  assert bigint::max(big, one) == big
  assert bigint::clamp(big, bigint::from_int(0), ten) == ten
  assert bigint::clamp(bigint::from_int(4), ten, bigint::from_int(0)) == ten
}
```

## Arithmetic

### `add`, `sub` and `mul`

```cheby
pub fn add(a: BigInt, b: BigInt) -> BigInt
pub fn sub(a: BigInt, b: BigInt) -> BigInt
pub fn mul(a: BigInt, b: BigInt) -> BigInt
```

Return `a + b`, `a - b` and `a * b`. They make `BigInt` satisfy `Add`, `Sub` and `Mul` (D-2108).

```cheby
test "arithmetic goes past 64 bits and comes back" {
  let limit = bigint::from_int(int::max_safe)
  let past = limit + limit + bigint::from_int(2)
  assert bigint::show(past) == "18014398509481984"
  assert past - limit - limit == bigint::from_int(2)
  let square = past * past
  assert bigint::show(square) == "324518553658426726783156020576256"
  assert square / past == past
  assert bigint::from_int(3) * bigint::from_int(-4) == bigint::from_int(-12)
}

test "operators work on BigInt" {
  let a = bigint::from_int(17)
  let b = bigint::from_int(5)
  assert a + b == bigint::from_int(22)
  assert a - b == bigint::from_int(12)
  assert a * b == bigint::from_int(85)
  assert a / b == bigint::from_int(3)
  assert a % b == bigint::from_int(2)
  assert -a == bigint::from_int(-17)
}
```

### `div` and `rem`

```cheby
pub fn div(a: BigInt, b: BigInt) -> BigInt
  requires b != from_int(0)
pub fn rem(a: BigInt, b: BigInt) -> BigInt
  requires b != from_int(0)
```

Return `a / b` rounded toward zero and its remainder, which has the sign of `a`, as `/` and `%` do on `Int`. They make `BigInt` satisfy `Div` and `Rem` (D-069, D-092, D-2105, D-2108).

- **Requires:** `b` is not zero (D-2341).
- **Panics:** when `b` is zero. A call of `div` or `rem` by name, or through a function value, fails the **Requires** line, located at the start of the path that names the function (D-2787, D-2954). `/` and `%` check no clause and panic with `division by zero`, as they do on `Int`, located where `/` or `%` on `Int` would be, at the start of the operator expression. Through a `Div` or `Rem` bound the panic is `division by zero` too, located in the standard library (§11.6, D-2520).

```cheby
test "div truncates and rem keeps the dividend's sign" {
  let big = bigint::pow(bigint::from_int(10), 25)
  let seven = bigint::from_int(7)
  assert bigint::show(big / seven) == "1428571428571428571428571"
  assert big % seven == bigint::from_int(3)
  assert -big / seven == -(big / seven)
  assert -big % seven == bigint::from_int(-3)
  assert big % -seven == bigint::from_int(3)
  assert bigint::from_int(-7) / bigint::from_int(2) == bigint::from_int(-3)
}
```

### `floor_div` and `modulo`

```cheby
pub fn floor_div(a: BigInt, b: BigInt) -> BigInt
  requires b != from_int(0)
pub fn modulo(a: BigInt, b: BigInt) -> BigInt
  requires b != from_int(0)
```

Return `a / b` rounded toward negative infinity and its remainder, which has the sign of `b`, as in `std::int` (D-1056, D-2108).

- **Requires:** `b` is not zero (D-2341).
- **Panics:** when `b` is zero. The call fails the **Requires** line, located at the start of the path that names the function, also for one named as a value (D-2520, D-2787, D-2954).

```cheby
test "floor_div and modulo round toward negative infinity" {
  let big = bigint::pow(bigint::from_int(10), 25)
  let seven = bigint::from_int(7)
  assert bigint::floor_div(-big, seven) == -(big / seven) - bigint::from_int(1)
  assert bigint::modulo(-big, seven) == bigint::from_int(4)
  assert bigint::floor_div(bigint::from_int(-7), bigint::from_int(2)) == bigint::from_int(-4)
  assert bigint::modulo(bigint::from_int(7), bigint::from_int(-2)) == bigint::from_int(-1)
  assert bigint::floor_div(-big, seven) * seven + bigint::modulo(-big, seven) == -big
}
```

### `checked_div`, `checked_rem`, `checked_floor_div` and `checked_modulo`

```cheby
pub fn checked_div(a: BigInt, b: BigInt) -> Result<BigInt, Nil>
pub fn checked_rem(a: BigInt, b: BigInt) -> Result<BigInt, Nil>
pub fn checked_floor_div(a: BigInt, b: BigInt) -> Result<BigInt, Nil>
pub fn checked_modulo(a: BigInt, b: BigInt) -> Result<BigInt, Nil>
```

Return `Ok` of `div`, `rem`, `floor_div` and `modulo` (D-309, D-2108).

- **Fails:** `Err(Nil)` when `b` is zero.

```cheby
test "checked division reports a zero divisor" {
  let zero = bigint::from_int(0)
  let big = bigint::pow(bigint::from_int(3), 50)
  assert bigint::checked_div(big, zero) == Err(Nil)
  assert bigint::checked_rem(big, zero) == Err(Nil)
  assert bigint::checked_floor_div(big, zero) == Err(Nil)
  assert bigint::checked_modulo(big, zero) == Err(Nil)
  assert bigint::checked_div(big, big) == Ok(bigint::from_int(1))
}
```

### `neg` and `abs`

```cheby
pub fn neg(n: BigInt) -> BigInt
pub fn abs(n: BigInt) -> BigInt
```

Return `-n` and `n` without its sign. `neg` makes `BigInt` satisfy `Neg`.

```cheby
test "neg and abs flip and drop the sign" {
  let big = bigint::pow(bigint::from_int(2), 64)
  assert bigint::neg(bigint::neg(big)) == big
  assert bigint::abs(bigint::neg(big)) == big
  assert bigint::abs(bigint::from_int(-5)) == bigint::from_int(5)
  assert bigint::neg(bigint::from_int(0)) == bigint::from_int(0)
}
```

### `pow`

```cheby
pub fn pow(n: BigInt, exponent: Int) -> BigInt
```

Returns `n` to the power `exponent`, by squaring.

- **Clamps:** a negative `exponent` counts as `0`, so the result is `1` (D-298, D-2108).
- **Panics:** `out of memory` before any work when the result could not be allocated (D-642).

```cheby
test "pow multiplies repeatedly" {
  let below_zero = -2
  assert bigint::show(bigint::pow(bigint::from_int(2), 100)) == "1267650600228229401496703205376"
  assert bigint::pow(bigint::from_int(-3), 3) == bigint::from_int(-27)
  assert bigint::pow(bigint::from_int(0), 0) == bigint::from_int(1)
  assert bigint::pow(bigint::from_int(10), below_zero) == bigint::from_int(1)
}
```

### `gcd` and `lcm`

```cheby
pub fn gcd(a: BigInt, b: BigInt) -> BigInt
pub fn lcm(a: BigInt, b: BigInt) -> BigInt
```

Return the greatest common divisor and the least common multiple, which are never negative, as in `std::int`: `gcd(0, 0)` is `0`, and `lcm` is `0` when either value is (D-1606, D-2108).

```cheby
test "gcd and lcm reach any size" {
  let big = bigint::pow(bigint::from_int(6), 40)
  let both = bigint::pow(bigint::from_int(2), 40)
  assert bigint::gcd(big, bigint::pow(bigint::from_int(4), 30)) == both
  assert bigint::gcd(bigint::from_int(-12), bigint::from_int(18)) == bigint::from_int(6)
  assert bigint::gcd(bigint::from_int(0), bigint::from_int(0)) == bigint::from_int(0)
  assert bigint::lcm(bigint::from_int(-4), bigint::from_int(6)) == bigint::from_int(12)
  assert bigint::lcm(big, bigint::from_int(0)) == bigint::from_int(0)
}
```
