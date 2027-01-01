# The standard library

Everything here is available without an import. The tests run the examples on
this page, and check that no function is missing from it.

Each function can be called in three ways: `take(xs, 3)`, `xs.take(3)` and
`xs |> take(3)`. In the tables, `items` is anything that a `for` loop accepts: a
list, string, map, range or generator. `= x` marks a parameter that can be left
out.

- [Input and output](#input-and-output)
- [Values and conversion](#values-and-conversion)
- [Numbers](#numbers)
- [Sequences](#sequences)
- [Lists](#lists)
- [Strings](#strings)
- [Maps](#maps)
- [Ranges and generators](#ranges-and-generators)
- [Errors](#errors)

## Input and output

| Function | Result |
| --- | --- |
| `print(...)` | prints the values with spaces between them, and ends the line |
| `write(...)` | the same, without ending the line |
| `input(prompt = "")` | reads a line. `nil` at the end of the input |
| `read_file(path)` | the text of a file |
| `write_file(path, text)` | replaces the contents of a file |
| `args()` | the command line arguments after the name of the program |
| `clock()` | the time in seconds, for measuring how long something takes |

Programs in the playground have no files, arguments or input.

## Values and conversion

| Function | Result |
| --- | --- |
| `str(x)` | the text that `print` shows |
| `repr(x)` | the text that stands for the value in a program, with quotes around strings |
| `int(x)` | a whole number from a string, a float or a bool. Drops the fraction |
| `float(x)` | a float from a string or a number |
| `type(x)` | the name of the type, such as `"int"` or `"Point"` |
| `len(x)` | how many items or characters there are |
| `chr(n)` | the character with this Unicode number |
| `ord(c)` | the Unicode number of a character |
| `fixed(x, digits)` | a number as text with this many decimals |

```loq
print(int("42") + 1, float("2.5"), repr("hi"))   # prints: 43 2.5 "hi"
print(type(1), type(nil), type([]))   # prints: int nil list
print(pi |> fixed(2), ord("a"), chr(98))   # prints: 3.14 97 b
```

## Numbers

| Function | Result |
| --- | --- |
| `abs(x)` | the distance from zero |
| `floor(x)` `ceil(x)` | rounds down or up to an integer |
| `round(x, digits = 0)` | rounds to the nearest. Halves go away from zero |
| `sqrt(x)` `exp(x)` `log(x)` | square root, exponential and natural logarithm |
| `sin(x)` `cos(x)` `tan(x)` `atan2(y, x)` | trigonometry, in radians |
| `min(...)` `max(...)` | the smallest or largest argument, or item of a single list. `nil` if there is none |
| `random()` | a random float from 0 up to 1 |
| `random_int(low, high)` | a random integer, including both ends |
| `seed(n)` | makes the random numbers that follow repeatable |
| `bit_and(a, b)` `bit_or(a, b)` `bit_xor(a, b)` | bitwise operations |
| `shift_left(a, n)` `shift_right(a, n)` | shifts the bits |
| `pi` `inf` `nan` | 3.141592653589793, infinity, and the result of `0.0 / 0.0` |

```loq
print(round(2.5), round(pi, 4), floor(-2.5))   # prints: 3 3.1416 -3
print(max(3, 7, 5), min([4, 2]), bit_and(12, 10))   # prints: 7 2 8
```

## Sequences

`map` and `filter` of a generator give a generator. All other functions that
give several items give a list.

| Function | Result |
| --- | --- |
| `list(items)` | the items in a new list |
| `map(items, f)` | `f` of each item |
| `filter(items, keep)` | the items for which `keep` is true |
| `flat_map(items, f)` | the items of every `f(item)`, in one list |
| `each(items, f)` | calls `f` for each item |
| `reduce(items, start, f)` | combines the items with `f(total, item)` |
| `sum(items, start = 0)` `product(items)` | adds or multiplies the items |
| `count(items, matches = nil)` | how many items there are, or how many match |
| `any(items, matches)` `all(items, matches)` | whether some or every item matches |
| `find(items, matches)` | the first item that matches, or `nil` |
| `take(items, n)` `skip(items, n)` | the first `n` items, or the ones after them |
| `take_while(items, keep)` | the items before the first that `keep` refuses |
| `enumerate(items)` | pairs of index and item |
| `zip(a, b)` | pairs of items, as long as the shorter one |
| `sort(items, key = nil)` | the items in order, or in the order of `key(item)`. Equal items stay in order |
| `min_by(items, key)` `max_by(items, key)` | the item with the smallest or largest key |
| `unique(items)` | the items without repeats |
| `tally(items)` | a map from each item to how often it occurs |
| `group_by(items, key)` | a map from each key to a list of its items |
| `chunks(items, size)` | lists of `size` items. The last one can be shorter |
| `windows(items, size)` | every run of `size` neighbors |

```loq
let words = "the quick brown fox jumps over the lazy dog".split()
print(words.map(len).sum(), words.filter(fn(w) => len(w) > 4))   # prints: 35 ["quick", "brown", "jumps"]
print(words.sort(len).take(3), words.max_by(len))   # prints: ["the", "fox", "the"] jumps
print(words.tally().entries().find(fn([_, n]) => n > 1))   # prints: ["the", 2]
print(words.group_by(len).keys())   # prints: [3, 5, 4]
print(chunks(1..6, 2), windows(1..5, 3))   # prints: [[1, 2], [3, 4], [5]] [[1, 2, 3], [2, 3, 4]]
print([4, 5] |> reduce(100, fn(total, x) => total - x))   # prints: 91
```

## Lists

| Method | Result |
| --- | --- |
| `xs.push(...)` | adds items at the end |
| `xs.pop()` | removes the last item and gives it back. The list must not be empty |
| `xs.insert(i, x)` | puts an item at an index |
| `xs.remove(i)` | removes the item at an index and gives it back |
| `xs.extend(items)` | adds every item at the end |
| `xs.clear()` `xs.copy()` | empties the list, or copies it |
| `xs.contains(x)` `xs.index_of(x)` | whether an item is there, or where. `nil` if it is not |
| `xs.first()` `xs.last()` | the item at an end, or `nil` |
| `xs.reverse()` | a new list in the opposite order |
| `xs.join(separator = "")` | the items as one string |

```loq
let xs = [1, 2, 3]
xs.insert(0, 9)
print(xs.remove(1), xs, xs.index_of(3))   # prints: 1 [9, 2, 3] 2
print(xs.reverse().join("-"))   # prints: 3-2-9
```

## Strings

Strings never change. These methods give new ones.

| Method | Result |
| --- | --- |
| `s.upper()` `s.lower()` `s.trim()` | changes the case, or removes space around the text |
| `s.split()` `s.split(separator)` | a list of the words, or of the parts between separators |
| `s.lines()` `s.chars()` | a list of lines or characters |
| `s.replace(old, new)` | replaces every occurrence |
| `s.contains(part)` `s.index_of(part)` | whether a part is there, or where. `nil` if it is not |
| `s.starts_with(part)` `s.ends_with(part)` | compares an end of the string |
| `s.pad_left(width, fill = " ")` `s.pad_right(width, fill = " ")` | fills up to a width |

```loq
print("a-b-c".split("-"), " hi ".trim().upper())   # prints: ["a", "b", "c"] HI
print("7".pad_left(3, "0"), "loquat".index_of("q"))   # prints: 007 2
```

## Maps

| Method | Result |
| --- | --- |
| `m.get(key, default = nil)` | the value of a key, or the default |
| `m.has(key)` | whether the key is there, like `key in m` |
| `m.remove(key)` | removes a key and gives its value back, or `nil` |
| `m.keys()` `m.values()` `m.entries()` | lists of the keys, the values, or pairs of both |
| `m.clear()` `m.copy()` | empties the map, or copies it |

`m.name(...)` calls a method if there is one with this name, and otherwise the
function that the map holds under that key.

```loq
let stock = {apple: 3, pear: 0}
stock.remove("pear")
print(stock.entries(), stock.get("pear", "none"))   # prints: [["apple", 3]] none
print({get: 5}.get("other"), {twice: fn(n) => n * 2}.twice(4))   # prints: nil 8
```

## Ranges and generators

| Function | Result |
| --- | --- |
| `range.contains(x)` | whether a number is in the range, like `x in range` |
| `step(items, n)` | a generator of every `n`th item |
| `iterate(start, f)` | an endless generator: `start`, `f(start)`, `f(f(start))` and so on |
| `generator.next()` | the next value, or `nil` after the last |

```loq
print(0..10 |> step(4) |> list)   # prints: [0, 4, 8]
print(iterate(1, fn(x) => x * 2) |> take_while(fn(x) => x < 50))   # prints: [1, 2, 4, 8, 16, 32]
```

## Errors

`Error(message)` makes an error to `throw`. Errors of the language itself have the
same type, so `catch e { e.message }` works for both.
