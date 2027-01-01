# How Loquat works

The interpreter is one Rust crate, `crates/loquat`, with no dependencies and no
`unsafe` code. A program goes through four steps:

```text
text ──lexer──▶ tokens ──parser──▶ syntax tree ──compiler──▶ bytecode ──vm──▶ result
```

| File | Job |
| --- | --- |
| `lexer.rs` | splits text into tokens. Strings with code inside become nested tokens |
| `parser.rs`, `ast.rs` | build the syntax tree, by recursive descent and precedence climbing |
| `compiler.rs`, `globals.rs` | resolve names, check the program and write bytecode |
| `bytecode.rs` | the instructions, and the listing of `loquat disasm` |
| `vm.rs` | runs the bytecode |
| `heap.rs`, `value.rs`, `map.rs` | values, objects and the garbage collector |
| `natives.rs`, `prelude.loq` | the standard library, in Rust and in Loquat |
| `engine.rs`, `host.rs` | the interface for programs that embed Loquat |
| `diagnostic.rs` | errors with the source line and a hint |

`crates/loquat-cli` is the command line tool, and `crates/loquat-wasm` with `web`
is the playground.

## The compiler does the checks

The compiler makes one pass over the syntax tree. It knows every name of the
program, the library and the imported modules, so a variable becomes a slot
number. The virtual machine never looks up a variable by name. It also means
that misspelled names, assignments to a `let`, calls with the wrong number of
arguments and a `match` that misses a variant are found before the program runs.

`loquat disasm` shows the result. This function:

```loq
fn total(xs) {
    var sum = 0
    for x in xs { if x > 10 { sum += x } }
    sum
}
```

becomes the instructions below. The columns are the index, the line and the
instruction.

```text
0000    2  Int 0
0001    |  SetLocal 1
0002    3  GetLocal 0
0003    |  Iterate 2
0004    |  Next pair: false, slot: 2, exit: 13
0005    |  SetLocal 4
0006    |  SkipIf local 4 Greater 10
0007    |  Jump 12
0008    |  GetLocal 1
0009    |  GetLocal 4
0010    |  Add
0011    |  SetLocal 1
0012    |  JumpBack 4
0013    4  GetLocal 1
0014    5  Return
```

The machine has a stack. Every function has a fixed block of slots for its
variables at the bottom of its part, and works above it. An instruction takes 8
bytes. Common pairs have an instruction of their own, such as `SkipIf` above,
which compares a variable with a constant without touching the stack.

## Closures copy

A function that uses a variable from outside copies it when the function is
created. For a `let` nobody can tell, because it never changes. A `var` that an
inner function mentions is kept in a small object on the heap instead, and the
functions share a reference to it. The compiler knows which ones these are
before it writes the function, so other variables stay on the stack.

## No recursion in the machine

A Loquat call pushes a frame to a list and continues the same Rust loop. Library
functions that call back, such as `map` and `sort` with a key, are written in
Loquat in `prelude.loq`, so Rust code never calls back into the machine.

That gives three things. Endless recursion ends with a normal error instead of a
crash. A generator can stop in the middle of any expression, because saving its
frame and its part of the stack is enough. And the garbage collector can run
between two instructions, when every live value is in a place that it knows.

Calls in tail position replace the frame instead of pushing one. `try` costs
nothing when no error happens: each function has a table of the ranges that are
covered by a `catch`, and only a thrown error looks at it.

## Values and memory

A value is 16 bytes: nothing, a bool, an integer, a float, or the index of an
object. Objects live in one big vector, and refer to each other by index. Rust
cannot follow those references, and it does not need to. The collector marks
what it reaches from the stack, the frames and the globals, and then puts every
other slot on a free list.

The collector runs when the program has allocated as much as survived the last
time, so its cost stays in proportion to the work.

A missing root in a collector shows up as a rare and strange bug. So the tests
run every program a second time, with a collection at every opportunity, and
compare the results.

## The playground

`crates/loquat-wasm` compiles the interpreter to WebAssembly. It exports three
functions and imports four, and passes text as a pointer and a length, so it
needs no generated bindings. `web/worker.js` runs it in a worker. Stop ends the
worker, which works for any program, however stuck.
