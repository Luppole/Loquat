# Contributing

You need a current [Rust](https://rustup.rs). The playground also needs Node.js
and `rustup target add wasm32-unknown-unknown`.

```sh
cargo test                                 # everything
cargo run -- test examples                 # the tests inside the examples
cargo clippy --all-targets -- -D warnings
cargo fmt
```

[docs/internals.md](docs/internals.md) explains how the code is organized.

Most tests are Loquat programs in `crates/loquat/tests/programs`. A comment says
what each line does:

```loq
print(1 + 1)   # prints: 2
print(cuont)   # error: undefined
```

The code in `docs/language.md` and `docs/library.md` is tested in the same way.
A new library function needs a line in `docs/library.md`, or a test fails.

To work on the playground:

```sh
node web/build.mjs
python3 -m http.server --directory web/dist
```

When a change is about speed, run `python3 benchmarks/run.py` before and after it.
