# Loquat for language models

Everything needed to write correct and fast Loquat, on one page. `loquat guide`
prints this text, so it can go straight into a prompt. Every example here runs as
part of the tests.

Loquat is an expression language with braces, `#` comments and no semicolons.
Work like this:

1. Put heavy calculations into `fast fn`, with a type for every parameter.
2. Run `loquat check --json file.loq`. It lists all mistakes at once, with a `hint`
   and sometimes a `replacement` for the marked text.
3. Run `loquat test file.loq` for the `test` blocks, and `loquat file.loq` for the
   program. `loquat run --json file.loq` writes errors as JSON.

## The language in one example

```loq
let limit = 3                       # fixed
var total = 0                       # can change
for i in 0..limit { total += i }    # 0, 1, 2. `0..=3` includes the 3
for i in (0..10).step(5) { total += i }
for i, name in ["a", "b"] { total += i }
while total > 9 { total -= 1 }
print("total is {total}")           # prints: total is 9

let size = if total > 5 { "big" } else { "small" }   # `if` is an expression
let squares = [n * n for n in 0..5 if n % 2 == 0]    # lists from loops
let ages = {ann: 31, "bo b": 4}                      # a map with string keys
ages["cy"] = 7
print(size, squares, ages.ann, "bo b" in ages, ages.get("di", 0))   # prints: big [0, 4, 16] 31 true 0

fn greet(name, greeting = "Hi") => "{greeting} {name}"
fn clamp(x, low, high) {
    if x < low { return low }
    min(x, high)                    # the last expression is the result
}
print(greet("Ann"), clamp(12, 0, 10))   # prints: Hi Ann 10

struct Point(x: float, y: float) {
    fn +(self, o: Point) -> Point => Point(self.x + o.x, self.y + o.y)
    fn length(self) -> float => sqrt(self.x ** 2 + self.y ** 2)
}
print((Point(1, 2) + Point(2, 2)).length())   # prints: 5.0

enum Shape { Circle(radius), Rect(width, height) }
fn area(shape) => match shape {
    Circle(r) => pi * r ** 2
    Rect(w, h) if w == h => w * w
    Rect(w, h) => w * h
}
print(area(Rect(2, 3)))             # prints: 6

let result = try { [1, 2][5] } catch e { e.message }
print(result)                       # prints: index 5 is out of bounds for 2 items
print([3, 1, 2] |> sort |> map(fn(x) => x * 10))   # prints: [10, 20, 30]

test "area" { assert area(Rect(2, 2)) == 4 }
```

## Numbers

- `int` has 64 bits. Overflow is an error and never wraps around.
- `/` always gives a float. `//` and `%` round down, also for negative numbers.
- `**` of two ints is an int, and the exponent must not be negative.
- Bits: `bit_and(a, b)`, `bit_or`, `bit_xor`, `shift_left(a, n)`, `shift_right(a, n)`.
- `abs min max floor ceil round sqrt exp log sin cos tan atan2(y, x) random()
  random_int(low, high) seed(n) pi inf nan` are always there, without an import.
- Convert with `int(x)`, `float(x)` and `str(x)`. `fixed(x, 2)` rounds into text.

```loq
print(7 / 2, 7 // 2, -7 // 2, -7 % 3, 2 ** 10, 2.0 ** -1)   # prints: 3.5 3 -4 2 1024 0.5
```

## Fast functions

A `fast fn` runs as machine code, close to the speed of C. If something in it
can't, the program doesn't start, and the error says what to change.

```loq
fast fn simulate(steps: int, dt: float) -> float {
    var x = 1.0
    var v = 0.0
    for _ in 0..steps {
        v -= x * dt
        x += v * dt
    }
    x
}

fast fn multiply(a: [[float]], b: [[float]]) -> [[float]] {
    let n = len(a)
    let out = [[0.0] * n for _ in 0..n]     # not [[0.0] * n] * n, which repeats one row
    for i in 0..n {
        for k in 0..n {
            for j in 0..n { out[i][j] += a[i][k] * b[k][j] }
        }
    }
    out
}

struct Particle(x: float, v: float, alive: bool)
fast fn move(particles: [Particle], dt: float) {
    for p in particles {
        p.x += p.v * dt                     # changes the struct in the list
        if p.x > 10 { p.alive = false }
    }
}

let particles = [Particle(0, 1, true), Particle(9, 30, true)]
move(particles, 0.1)
print(particles[1].alive, multiply([[1, 2], [3, 4]], [[1, 0], [0, 1]]))   # prints: false [[1.0, 2.0], [3.0, 4.0]]
```

What a fast function can use:

- Values of type `int`, `float`, `bool`, lists of them such as `[float]` and
  `[[int]]`, and structs whose fields all have such types.
- `if`, `while`, `for` over ranges and lists, `break`, `continue`, `return`,
  lists from loops, all operators, and the functions under Numbers.
- On lists: `xs[i]`, `xs[a..b]`, `xs + ys`, `[0.0] * n`, `len`, `sum`, `min`, `max`,
  `x in xs`, `.push .pop .insert .remove .extend .clear .copy .reverse .sort`.
- Other functions with types, also of imported modules, and methods of its structs.
- `throw Error("text")`, without values in the text.

It can't use strings, maps, `nil`, `match`, `try`, generators, functions as values
or global variables, except numbers declared with `let`. Do those in a normal `fn`
that calls the fast one. Two more rules:

- Every parameter needs a type. The type of the result is optional, but a recursive
  function needs it.
- An empty list needs a type unless the function pushes to it: `let xs: [float] = []`.

To make it faster still: let the innermost loop go along a row (`a[i][j]` over `j`), and
keep numbers in lists or structs with types instead of maps. For large matrices use
`std/matrix`. Indexes that grow evenly, such as `xs[2 * i + k]`, cost no check in an
innermost `for i in a..b`.

## Ready made

```loq
import "std/linalg"
import "std/stats"
import "std/numbers"
import "std/signal"
print(linalg.solve([[2, 0], [0, 4]], [1, 1]))   # prints: [0.5, 0.25]
print(stats.median([5, 1, 3]), numbers.primes(12))   # prints: 3.0 [2, 3, 5, 7, 11]
```

- `linalg`: `zeros identity add subtract scale transpose multiply apply dot norm solve
  least_squares inverse determinant eigen`, on lists of rows
- `matrix`, for large matrices: `zeros identity from_rows solve inverse determinant`, and on
  a `matrix.Matrix`: `m[i, j]`, `m[i, j] += x`, `m.rows`, `m.columns`, `a * b` (the product),
  `a + b`, `a - b`, `.scale .transpose .apply .row .column .to_rows .copy`
- `stats`: `mean median quantile variance deviation covariance correlation fit_line
  histogram random_normal`
- `numbers`: `gcd lcm is_prime primes factors divisors power_mod multiply_mod factorial
  binomial`
- `signal`: `fft inverse_fft real magnitudes convolve moving_average`

## Coming from another language

| Not this | But this |
| --- | --- |
| `def f(x):` `function f(x)` | `fn f(x) { ... }` |
| `range(n)` `range(a, b, 2)` | `0..n` `(a..b).step(2)` |
| `a if c else b` `c ? a : b` | `if c { a } else { b }` |
| `lambda x: x + 1` `x => x + 1` | `fn(x) => x + 1` |
| `&&` `||` `!` `None` `True` | `and` `or` `not` `nil` `true` |
| `xs.append(x)` `xs.length` | `xs.push(x)` `len(xs)` |
| `xs[1:3]` | `xs[1..3]` |
| `(a, b)` | `[a, b]`, or a struct |
| `i++` `a ^ b` `a << b` | `i += 1` `bit_xor(a, b)` `shift_left(a, b)` |
| `'text'` `f"{x}"` | `"text"` `"{x}"` |
| `import math; math.sqrt(x)` | `sqrt(x)` |
| `raise` `except` | `throw` `catch e` |
| `class A:` with `__init__` | `struct A(field, other) { ... }` |
