<div align="center">
  <img src="web/icon.svg" alt="" width="88">
  <h1>Loquat</h1>
  <p>A small programming language with its own compiler, virtual machine and browser playground.<br>Written in Rust from scratch, with no dependencies.</p>
</div>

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

## What is in it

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
that never recurses, a mark-and-sweep garbage collector, and no `unsafe` code in
the interpreter. [How Loquat works](docs/internals.md) tells the whole story.

## Get started

With [Rust](https://rustup.rs) installed:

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
| `loquat check file.loq` | looks for mistakes without running |
| `loquat test folder` | runs the `test` blocks |
| `loquat fmt folder` | lays out programs in the standard style |
| `loquat disasm file.loq` | shows the bytecode |

## Learn it

- [Language guide](docs/language.md): the whole language on one page
- [Standard library](docs/library.md): every function, with examples
- [VS Code extension](editors/vscode): syntax highlighting
- [Examples](examples): a maze solver, a calculator, the Game of Life, the Mandelbrot set and a Brainfuck interpreter

The code in both documents runs as part of the tests, so it works as shown.

## Playground

The interpreter also compiles to WebAssembly, 173 KB when compressed. The
playground runs programs in the browser, shows the bytecode of every line, and
packs programs into links without a server.

```sh
rustup target add wasm32-unknown-unknown
node web/build.mjs
python3 -m http.server --directory web/dist   # open http://localhost:8000
```

<img src="docs/images/maze.png" alt="The playground after running the maze example, which draws a maze and the way through it in color.">

## Speed

Loquat is in the same range as CPython. It is twice as fast at allocating small
objects, about equal on calls and text, and 0.6 times as fast on `sieve`, which mostly
reads and writes a big list.

| Benchmark | Loquat | Python 3.13 | Speedup |
| --- | ---: | ---: | ---: |
| fib, recursive calls | 0.26 s | 0.26 s | 1.0x |
| nbody, float math on fields | 0.43 s | 0.40 s | 0.9x |
| sieve, list access | 1.12 s | 0.68 s | 0.6x |
| trees, allocating objects | 0.31 s | 0.70 s | 2.3x |
| words, strings and maps | 0.17 s | 0.17 s | 1.0x |

Best of 3 runs on a 2.1 GHz Xeon, including the time to start. The programs are in [benchmarks](benchmarks),
in both languages, and `python3 benchmarks/run.py` repeats the measurement.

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
