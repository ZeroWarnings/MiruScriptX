# Operators

## Arithmetic

```
print(7 + 2)    // 9
print(7 - 2)    // 5
print(7 * 2)    // 14
print(7 / 2)    // 3     integer division truncates
print(7 % 2)    // 1     remainder
print(7.0 / 2)  // 3.5   a float operand gives float division
```

Two integers produce an integer. If either operand is a float, the result is a
float. Dividing or taking the remainder by zero is an error.

## Comparison

Comparisons produce a boolean:

```
print(1 < 2)      // true
print(2 <= 2)     // true
print(3 > 5)      // false
print(1 == 1.0)   // true    numbers compare across int and float
print("a" == "a") // true
print(1 != 2)     // true
```

Strings compare in dictionary order, so `"apple" < "banana"` is true.

## Logical

`&&` (and), `||` (or), and `!` (not). Both `&&` and `||` short-circuit, meaning
the right side is only evaluated when it is needed:

```
print(true && false) // false
print(false || true) // true
print(!true)         // false
```

## Bitwise

These work on the bits of an integer:

```
print(12 & 10)   // 8     and: the bits set in both
print(12 | 10)   // 14    or: the bits set in either
print(12 ^ 10)   // 6     xor: the bits set in only one
print(~5)        // -6    not: every bit inverted
print(1 << 4)    // 16    shift left
print(-8 >> 1)   // -4    shift right, which keeps the sign
```

Use them to keep several yes or no answers in one integer:

```
let can_read = 1 << 0
let can_write = 1 << 1

let allowed = can_read | can_write
if allowed & can_write != 0 { print("you can write") }

allowed = allowed & ~can_write     // take one away
print(allowed)                     // 1
```

Use `|` and not `+` to set a flag. The two agree only while the bit is not yet
set: `1 | 1` is still `1`, and `1 + 1` is a different flag.

Only integers have bits here, so a float is an error, even `2.0`. So is a
boolean: that is what `&&` and `||` are for. A shift takes a width from 0 to 63.
A left shift that would lose a bit is an overflow error, like every other
integer operation, so mask the number first if you want the high bits gone:

```
let hash = 9000000000000012345
print((hash & 65535) << 5)   // 395040, where hash << 5 is an error
```

## String concatenation

`+` joins two strings. To join a string with a number, convert the number first
with `str`:

```
let n = 3
print("you have " + str(n) + " messages")
```

## Precedence

From loosest to tightest: `||`, then `&&`, then `==` and `!=`, then the
other comparisons, then `|`, `^`, `&`, the shifts, then `+` and `-`, then `*`,
`/`, and `%`, then the prefix operators `-`, `!`, and `~`, then calls and
indexing. The bitwise operators bind tighter than the comparisons, unlike in C,
so `flags & 4 != 0` tests the flag. Use parentheses when in doubt:

```
print(2 + 3 * 4)   // 14
print((2 + 3) * 4) // 20
```

---
Previous: [Data types](05-data-types.md) | Next: [Control flow](07-control-flow.md)
