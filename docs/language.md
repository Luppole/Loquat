# The Loquat language

This guide covers the whole language. Every example on this page runs as part
of the tests, and the `# prints:` comments show what each line prints. Paste
any of them into the playground to try it.

- [Values](#values)
- [Variables](#variables)
- [Strings](#strings)
- [Blocks and conditions](#blocks-and-conditions)
- [Loops and ranges](#loops-and-ranges)
- [Lists and maps](#lists-and-maps)
- [Functions](#functions)
- [Pipes and methods](#pipes-and-methods)
- [Structs](#structs)
- [Enums and match](#enums-and-match)
- [Patterns](#patterns)
- [Generators](#generators)
- [Errors](#errors)
- [Modules](#modules)
- [Tests](#tests)
- [Operators](#operators)

## Values

```loq
print(42, 1_000_000, 0xff, 0b101)   # prints: 42 1000000 255 5
print(3.5, 1e3)   # prints: 3.5 1000.0
print(true, false, nil)   # prints: true false nil
print("text", [1, 2], {a: 1}, 1..4)   # prints: text [1, 2] {a: 1} 1..4
```

Integers have 64 bits. A result that does not fit is an error, and never wraps
around. `/` always gives a float, and `//` divides and rounds down.

```loq
print(7 / 2, 6 / 2)   # prints: 3.5 3.0
print(7 // 2, -7 // 2)   # prints: 3 -4
print(-7 % 3, 2 ** 10)   # prints: 2 1024
print(1 == 1.0)   # prints: true
print(9223372036854775807 + 1)   # error: too large
```

Only `false` and `nil` count as false in a condition. `0`, `""` and `[]` count
as true.

A `#` starts a comment that runs to the end of the line.

## Variables

`let` declares a variable that cannot be assigned again. Use `var` for one that
can.

```loq
let name = "Noa"
var visits = 1
visits += 1
print(name, visits)   # prints: Noa 2
```

The compiler checks names before the program starts, and suggests a fix:

```loq
let name = "Noa"
name = "Dan"   # error: declare it with `var name`
```

```loq
let count = 1
print(cuont)   # error: did you mean `count`?
```

Variables live until the end of their block, and an inner block can reuse a name.

`let` fixes the variable and not the value, so a list in a `let` can still grow.

## Strings

Braces in a string hold code. Escape them with `\{` and `\}`.

```loq
let fruit = "loquat"
print("{fruit.upper()} has {len(fruit)} letters")   # prints: LOQUAT has 6 letters
print("\{not code\}", "tab\tquote\"", "\u{1F34A}")   # prints: {not code} tab	quote" 🍊
```

Indexes and lengths count characters, and negative indexes count from the end.

```loq
let word = "héllo"
print(word[1], word[-1], word[1..3], len(word))   # prints: é o él 5
print("ell" in "hello", "ab" * 3)   # prints: true ababab
```

## Blocks and conditions

Blocks, `if`, `match` and `try` are expressions. The value of a block is its
last expression.

```loq
let n = 7
let size = if n > 5 { "big" } else if n > 2 { "medium" } else { "small" }
let area = {
    let side = 4
    side * side
}
print(size, area)   # prints: big 16
```

`and`, `or` and `not` combine conditions. `and` and `or` give one of their two
sides, which is handy for defaults: `name or "nobody"`.

Statements end at the end of a line. To continue one on the next line, end the
line with an operator or leave a bracket open. A line can also start with `|>`,
`and` or `or`.

## Loops and ranges

```loq
for i in 0..3 { write(i, "") }
for i in 1..=3 { write(i, "") }
print()   # prints: 0 1 2 1 2 3

var n = 1
while true {
    n *= 2
    if n < 50 { continue }
    break
}
print(n)   # prints: 64
```

A `for` loop goes over lists, strings, maps, ranges and generators. With two
variables, it also gives the index, or the key of a map.

```loq
for i, letter in "ab" { write(i, letter, "") }
for key, value in {x: 1, y: 2} { write(key, value, "") }
print()   # prints: 0 a 1 b x 1 y 2
```

## Lists and maps

```loq
let xs = [1, 2, 3]
xs.push(4)
xs[0] = 10
print(xs, xs[-1], xs[1..3], len(xs))   # prints: [10, 2, 3, 4] 4 [2, 3] 4
```

Maps keep the order in which keys were added. A plain word before the colon is
a string key. Any value can be a key, including lists and structs.

```loq
let prices = {apple: 3, "dried fig": 5}
prices.pear = 2
prices["plum"] = 4
print(prices.apple, prices["dried fig"])   # prints: 3 5
print("kiwi" in prices, prices.get("kiwi", 0))   # prints: false 0

let board = {}
board[[1, 2]] = "rook"
print(board[[1, 2]])   # prints: rook
```

Reading a key that is not there is an error. Use `get` when it may be missing.

Two lists, maps or structs are equal when their contents are.

The [library reference](library.md) lists everything that works on them.

## Functions

```loq
fn area(width, height = width) {
    width * height
}
fn double(x) => x * 2
let triple = fn(x) => x * 3
print(area(3), area(3, 4), double(5), triple(5))   # prints: 9 12 10 15
```

A function gives the value of its last expression, or that of `return`. The
default of a parameter can use the parameters before it.

Functions are values, and they can use the variables around them:

```loq
fn counter() {
    var n = 0
    fn() { n += 1; n }
}
let next = counter()
next()
print(next(), next())   # prints: 2 3
```

Functions at the top level can be called before the line that declares them. A call
in tail position, which is the last thing a function does, uses no stack:

```loq
fn sum_to(n, total = 0) {
    if n == 0 { return total }
    sum_to(n - 1, total + n)
}
print(sum_to(100_000))   # prints: 5000050000
```

## Pipes and methods

`x |> f(y)` means `f(x, y)`. It turns nested calls into a list of steps.

```loq
1..=10
    |> filter(fn(n) => n % 2 == 1)
    |> map(fn(n) => n ** 2)
    |> sum
    |> print   # prints: 165
```

Library functions also work as methods, and methods of built-in types also work
as functions, so choose what reads best:

```loq
print([3, 1, 2].sort(), sort([3, 1, 2]))   # prints: [1, 2, 3] [1, 2, 3]
print("a,b".split(","), "a,b" |> split(","))   # prints: ["a", "b"] ["a", "b"]
```
