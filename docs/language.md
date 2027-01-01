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
