<div align="center">
  <img src="web/icon.svg" alt="" width="88">
  <h1>Loquat</h1>
  <p>A programming language for heavy calculations that is easy to write, for people and for language models.<br>Typed functions run as machine code, close to the speed of C.</p>
  <p><b><a href="https://luppole.github.io/Loquat/">Try it in the browser</a></b> · <a href="docs/language.md">Language guide</a> · <a href="#speed">Benchmarks</a> · <a href="https://github.com/Luppole/Loquat/releases/latest">Download</a></p>
</div>

![A recorded terminal session: a program that counts primes takes 2.4 seconds in Python and 0.1 seconds in Loquat, a check explains why a function cannot be machine code, and a program draws the Mandelbrot set](docs/images/demo.webp)

Typed functions take 1.1 to 2.8 times as long as the same program in C, and are 20 to 66 times as fast as Python. [See the benchmarks](#speed), and how to repeat them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/playground-dark.png">
  <img src="docs/images/playground-light.png" alt="The playground, with a program on the left and its bytecode on the right. The instruction under the pointer highlights its line.">
</picture>

```loq
enum Shape {
    Circle(radius)
    Rect(width, height)

    fn area(self) => match self {
        Circle(r) => pi * r ** 2
        Rect(w, h) => w * h
    }
}

[Circle(1), Rect(2, 3), Circle(2)]
    |> sort(fn(shape) => shape.area())
    |> map(fn(shape) => "{shape}: {shape.area() |> fixed(2)}")
    |> each(print)
```

Calculations go into `fast` functions. They become machine code, or the program
tells you why not before it starts:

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
print(count_primes(20_000_000))   # 1270607, after 0.1 seconds
```

## Made for language models

- **One page is enough.** `loquat guide` prints [the whole language](docs/llms.md), ready for a prompt.
- **One round shows every mistake.** `loquat check --json` lists them all with the position, a hint, and the text that fixes it where there is one.
- **Habits from other languages get an answer.** `def`, `range(n)`, `a ? b : c`, `i++` and about 50 others get an error that names the Loquat way.
- **Nothing is slow in secret.** A `fast` function that cannot be machine code is an error, with what to change.
- **Wrong results stop the program.** An int that overflows and an index out of range are errors, in machine code too.

```text
error: machine code cannot use maps, but `count` is a `fast` function
 --> words.loq:2:16
  |
2 |     let seen = {}
  |                ^^
  = hint: use a list, or a struct with typed fields
```

## What is in it

- **Types are optional.** Scripts need none, and `fn mean(xs: [float]) -> float` is checked and fast.
- **Modules for calculations.** Linear algebra, statistics, number theory and Fourier transforms come with the language.

- **Everything is an expression.** `if`, `match`, `try` and blocks all have a value.
- **Pipes and methods are the same thing.** `xs |> sort`, `xs.sort()` and `sort(xs)` all work.
- **`match` is checked.** Forget a variant of an enum, and the program does not compile.
- **Generators** are lazy and can be endless, and `map` and `filter` work on them.
- **Tests are part of the language.** `test "name" { assert ... }` sits next to the code it checks.
- **Errors explain themselves.** Each one shows the line, and a hint when there is one to give.

```text
error: this `match` does not cover `Yellow`
 --> light.loq:2:19
  |
2 | fn next(light) => match light {
  |                   ^^^^^^^^^^^^^
  = hint: add the missing arms, or a `_` arm for everything else
```

Behind it is a single-pass compiler that resolves every name, a virtual machine
that never recurses, a mark-and-sweep garbage collector, and a compiler for typed
functions that uses [Cranelift](https://cranelift.dev) to write machine code. The
interpreter has no dependencies and no `unsafe` code. [How Loquat works](docs/internals.md) tells the whole story.

## Get started

Download the program for Linux, macOS or Windows from the
[latest release](https://github.com/Luppole/Loquat/releases/latest), or install it with
[Rust](https://rustup.rs):

```sh
cargo install --git https://github.com/Luppole/Loquat loquat-cli
loquat                                # interactive prompt
loquat eval '1..=10 |> sum'           # 55
```

Or clone the repository and run an example:

```sh
git clone https://github.com/Luppole/Loquat && cd Loquat
cargo run --release -- examples/maze.loq
```

| Command | |
| --- | --- |
| `loquat file.loq` | runs a program |
| `loquat repl` | starts an interactive prompt |
| `loquat check file.loq` | looks for mistakes without running. With `--json`, for other programs |
| `loquat test folder` | runs the `test` blocks |
| `loquat fmt folder` | lays out programs in the standard style |
| `loquat disasm file.loq` | shows the bytecode |
| `loquat guide` | prints the language on one page |

## Learn it

- [Language guide](docs/language.md): the whole language on one page
- [Standard library](docs/library.md): every function, with examples
- [One page for language models](docs/llms.md), also good for people in a hurry
- [VS Code extension](editors/vscode): syntax highlighting
- [Examples](examples): a maze solver, a calculator, the Game of Life, the Mandelbrot set and a Brainfuck interpreter

The code in these documents runs as part of the tests, so it works as shown.

## Playground

**[Try Loquat in the browser](https://luppole.github.io/Loquat/)**

The interpreter also compiles to WebAssembly, 236 KB when compressed. The
playground runs programs in the browser, shows the bytecode of every line, and
packs programs into links without a server.

```sh
rustup target add wasm32-unknown-unknown
node web/build.mjs
python3 -m http.server --directory web/dist   # open http://localhost:8000
```

<img src="docs/images/maze.png" alt="The playground after running the maze example, which draws a maze and the way through it in color.">

## Speed

Typed functions are compiled to machine code. They take 1.1 to 2.8 times as long as
the same program in C, and are 20 to 66 times as fast as Python:

| Benchmark | Loquat | C (`gcc -O2`) | Python 3.13 |
| --- | ---: | ---: | ---: |
| sieve, one long list | 0.10 s | 0.09 s | 2.0 s |
| mandelbrot, float math | 0.12 s | 0.10 s | 2.4 s |
| nbody, structs in a list | 0.06 s | 0.04 s | 2.7 s |
| fib, recursive calls | 0.03 s | 0.02 s | 0.8 s |
| matmul, lists of rows | 0.04 s | 0.01 s | 0.9 s |
| matrix, the same with `std/matrix` | 0.02 s | 0.01 s | 1.6 s |

Code without types runs in the interpreter, which is about as fast as Python's:

| Benchmark | Loquat | Python 3.13 |
| --- | ---: | ---: |
| fib, recursive calls | 0.19 s | 0.19 s |
| nbody, float math on fields | 0.31 s | 0.28 s |
| sieve, list access | 0.29 s | 0.49 s |
| trees, allocating objects | 0.25 s | 0.52 s |
| words, strings and maps | 0.13 s | 0.12 s |

Best of 5 runs on a 2.3 GHz Xeon, including the time to start and to compile. The
programs are in [benchmarks](benchmarks), and `python3 benchmarks/run.py` repeats the
measurement.

## Use it from Rust

```rust
use loquat::{Engine, Host, Source};

struct Stdout;
impl Host for Stdout {
    fn write(&mut self, text: &str) {
        print!("{text}");
    }
}

let mut engine = Engine::new(Box::new(Stdout));
let value = engine.run(&Source::new("demo", "1..=10 |> sum")).unwrap();
assert_eq!(engine.repr(value), "55");
```

A program can only do what the `Host` allows. Without `read_file`, it cannot read
files.

## License

[MIT](LICENSE). The playground uses the fonts Spline Sans and Spline Sans Mono,
under the [SIL Open Font License](web/fonts/LICENSE).
