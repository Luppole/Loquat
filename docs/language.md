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
- [Types](#types)
- [Generators](#generators)
- [Errors](#errors)
- [Modules](#modules)
- [Tests](#tests)
- [Layout](#layout)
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

A list can also be made from a loop. More `for` and `if` parts can follow, and
each one is nested in the one before it.

```loq
print([n * n for n in 1..=5])   # prints: [1, 4, 9, 16, 25]
print([c for c in "a-b-c" if c != "-"])   # prints: ["a", "b", "c"]
let grid = [[0.0 for x in 0..3] for y in 0..2]
print(grid)   # prints: [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]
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

## Structs

A struct lists its fields. Its name is the function that makes one. Names of types
start with a capital letter.

```loq
struct Vec(x, y) {
    fn zero() => Vec(0, 0)
    fn length(self) => sqrt(self.x ** 2 + self.y ** 2)
    fn +(self, other) => Vec(self.x + other.x, self.y + other.y)
}
let v = Vec(3, 4)
v.x += 3
print(v, v.y)   # prints: Vec(x: 6, y: 4) 4
print(Vec(3, 4).length(), Vec.zero())   # prints: 5.0 Vec(x: 0, y: 0)
print(Vec(1, 2) + Vec(3, 4))   # prints: Vec(x: 4, y: 6)
```

Methods take `self` first. Functions without `self` are called on the type. A
method named after an operator defines that operator.

A method remembers its object, so `let length = v.length` gives a function that
can be called later.

Two or more indexes in brackets call the method `at`, and an assignment to them calls
`set`, with the new value last.

```loq
struct Board(width: int, cells: [int]) {
    fn at(self, x: int, y: int) -> int => self.cells[y * self.width + x]
    fn set(self, x: int, y: int, value: int) { self.cells[y * self.width + x] = value }
}
let board = Board(3, [0] * 9)
board[1, 2] = 5
board[1, 2] += 1
print(board[1, 2])   # prints: 6
```

## Enums and match

An enum is a value that is one of several variants. Variants can hold fields.

```loq
enum Shape {
    Circle(radius)
    Rect(width, height)
    Empty

    fn area(self) => match self {
        Circle(r) => pi * r ** 2
        Rect(w, h) => w * h
        Empty => 0
    }
}
print(Rect(2, 3).area(), Empty)   # prints: 6 Empty
```

The compiler checks that a `match` on an enum covers every variant. Adding a
variant later points out each place that has to handle it:

```loq
enum Light { Red, Yellow, Green }
fn next(light) => match light {   # error: does not cover `Yellow`
    Red => Green
    Green => Red
}
```

## Patterns

| Pattern | Matches |
| --- | --- |
| `1`, `"hi"`, `nil` | that value |
| `1..10`, `1..=9` | a number in the range |
| `name` | anything, and names it |
| `_` | anything |
| `[a, b]`, `[first, ..rest]` | a list |
| `{name, age: 18..=99}` | a map or a struct with these fields |
| `Circle(r)` | that struct or variant |
| `Shape` | any variant of the enum |
| <code>1 &#124; 2</code> | either side |

An `if` after a pattern adds a condition.

```loq
fn describe(value) => match value {
    0 => "zero"
    1 | 2 | 3 => "small"
    [] => "empty"
    [only] => "just {only}"
    [first, .., last] => "{first} to {last}"
    {name} => "called {name}"
    n if type(n) == "int" and n < 0 => "negative"
    _ => "something else"
}
print(describe(2), describe(-5))   # prints: small negative
print(describe([1, 2, 3]), describe({name: "Noa"}))   # prints: 1 to 3 called Noa
```

`let`, `for` and parameters take patterns too:

```loq
let [x, y, ..others] = [1, 2, 3, 4]
let {name, age: years} = {name: "Noa", age: 30}
print(x, y, others, name, years)   # prints: 1 2 [3, 4] Noa 30

let ages = {Dan: 41, Noa: 30}
print(ages.entries().map(fn([who, age]) => "{who}: {age}"))   # prints: ["Dan: 41", "Noa: 30"]
```

## Types

Types are optional. Write them after a colon, and the type of a result after `->`.

```loq
struct Body(mass: float, name: string?)

fn mean(xs: [float]) -> float => sum(xs) / len(xs)

print(mean([1, 2, 6]))   # prints: 3.0
print(Body(5, nil))   # prints: Body(mass: 5.0, name: nil)
let steps: [int] = []
steps.push(4)
```

| Type | Values |
|---|---|
| `int`, `float`, `bool`, `string` | as the name says |
| `[float]`, `[[int]]` | a list whose items all have the type |
| `Body`, `Shape` | a struct or an enum |
| `string?` | a string or `nil` |
| `list`, `map`, `range`, `function`, `nil` | any value of that kind |
| `any` | everything, as without a type |

A variable with a type only ever holds values of that type. An int turns into a
float where a float is wanted. Anything else is an error.

```loq
fn half(n: float) -> float => n / 2
print(half(3))   # prints: 1.5
print(try { half("x") } catch e { e.message })   # prints: `n` must be a float, found a string
```

A list that was used as `[float]` stays a list of floats. Ints in it become
floats, and putting in anything else is an error. A copy is free again.

## Fast functions

A function with types for all its parameters runs as machine code if it can. Write
`fast fn` to be sure: then the program doesn't start if something in the function
needs the interpreter, and the error says what.

```loq
fast fn count_primes(limit: int) -> int {
    let composite = [false] * (limit + 1)
    var count = 0
    for n in 2..=limit {
        if composite[n] { continue }
        count += 1
        for m in (n * n..=limit).step(n) { composite[m] = true }
    }
    count
}
print(count_primes(1_000_000))   # prints: 78498
```

Machine code works with ints, floats, bools, lists of them, and structs whose
fields have such types. It can call other functions with types. It cannot use
strings, maps, `match`, `try`, functions as values, or global variables except
numbers declared with `let`.

```loq
fast fn label(n: int) -> int {
    let names = {}   # error: machine code cannot use maps
    n
}
```

Fast functions give the same results and the same errors as the interpreter: an
int that overflows and an index out of range still stop the program.
`loquat check --json file.loq` tells for every function with types whether it runs
as machine code, and why not. The playground runs everything in the interpreter.

## Generators

A function that contains `yield` is a generator. It runs only as far as somebody
asks for values, so it can be endless.

```loq
fn naturals() {
    var n = 0
    while true { yield n; n += 1 }
}
let squares = naturals() |> map(fn(n) => n * n)
print(squares |> filter(fn(n) => n % 2 == 1) |> take(4))   # prints: [1, 9, 25, 49]
```

`map` and `filter` of a generator are generators too. Use `take` or `take_while`
to end them, `list` to collect everything, and `next` to get one value. After the
last value, `next` gives `nil`.

## Errors

`throw` throws any value, and `try` gives either the value of its block or that of
the `catch` block.

```loq
fn parse(text) => try { int(text) } catch { 0 }
print(parse("12"), parse("twelve"))   # prints: 12 0

fn withdraw(balance, amount) {
    if amount > balance { throw Error("not enough money") }
    balance - amount
}
try {
    withdraw(10, 50)
} catch e {
    print("failed: {e.message}")   # prints: failed: not enough money
}
```

Mistakes at run time, such as dividing by zero, throw an `Error` with a `message`.
An error that nobody catches ends the program and shows where it came from:

```text
error: cannot divide a string by an int
 --> prices.loq:1:15
  |
1 | fn half(n) => n / 2
  |               ^^^^^
stack trace, innermost call first:
  in half at prices.loq:1:15
  in map at <prelude>:20:34
  in <script> at prices.loq:4:7
```

## Modules

`import` runs another file once and gives access to its top level. The path is
relative to the file that imports it, and leaves out `.loq`.

```loq
import "shapes"
import "shapes" as s
print(shapes.circle(3))   # prints: Circle(r: 3)
print(s.total())   # prints: 1
```

Modules whose path starts with `std/` come with the language, such as
`import "std/linalg"`. The [library reference](library.md#modules-for-calculations)
lists them.

## Tests

Tests live next to the code they check. `loquat test file.loq` runs them, and a
normal run skips them.

```loq
fn slug(title) => title.lower().split().join("-")

test "titles become slugs" {
    assert slug("Hello World") == "hello-world"
    assert slug("") == "", "an empty title is fine"
}
```

A failed `assert` shows both sides:

```loq
assert 1 + 1 == 3   # error: with 2 on the left and 3 on the right
```

## Layout

`loquat fmt file.loq` lays out a program in the standard style. It keeps your
line breaks and comments, and fixes the indentation, the spaces and the empty
lines. `loquat fmt --check folder` only reports the files that would change.

## Operators

From the ones that bind tightest to the loosest:

| Operators | Meaning |
| --- | --- |
| `f(x)` `xs[i]` `x.name` | call, index, field or method |
| `**` | power, groups from the right. An int needs an exponent of 0 or more |
| `-x` | negation |
| `*` `/` `//` `%` | multiply, divide, divide and round down, remainder |
| `+` `-` | add, subtract. `+` also joins strings and lists |
| `..` `..=` | range without and with its end |
| `==` `!=` `<` `<=` `>` `>=` `in` `not in` | comparison |
| `not` | logical not |
| `and` | logical and |
| `or` | logical or |
| <code>&#124;></code> | pipe |

Comparisons cannot be chained: write `a < b and b < c`.
