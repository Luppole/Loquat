#!/usr/bin/env python3
"""Times every benchmark in Loquat, Python and C, and checks that they agree.

The programs in this folder have no types and run in the interpreter. The ones
in `fast` are typed and run as machine code.

Usage: cargo build --release && python3 benchmarks/run.py
"""

import math
import pathlib
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).parent
LOQUAT = HERE.parent / "target/release/loquat"
ROUNDS = 5


def best_time(command, rounds=ROUNDS):
    """Returns the output and the fastest of a few runs, in seconds."""
    best, output = float("inf"), None
    for _ in range(rounds):
        start = time.perf_counter()
        output = subprocess.run(command, check=True, capture_output=True, text=True).stdout
        best = min(best, time.perf_counter() - start)
    return output, best


def check(name, ours, theirs):
    if ours != theirs and not math.isclose(float(ours), float(theirs), rel_tol=1e-9):
        sys.exit(f"{name}: {ours!r} is not {theirs!r}")


def interpreted():
    print("| Benchmark | Loquat | Python | Loquat is |")
    print("| --- | ---: | ---: | ---: |")
    for program in sorted(HERE.glob("*.loq")):
        output, ours = best_time([LOQUAT, program])
        expected, python = best_time([sys.executable, program.with_suffix(".py")])
        check(program.stem, output, expected)
        print(f"| {program.stem} | {ours:.2f} s | {python:.2f} s | {python / ours:.1f}x as fast |")


def compiled():
    print("| Benchmark | Loquat | C (`gcc -O2`) | Python | Loquat is |")
    print("| --- | ---: | ---: | ---: | ---: |")
    with tempfile.TemporaryDirectory() as folder:
        for program in sorted((HERE / "fast").glob("*.loq")):
            binary = pathlib.Path(folder) / program.stem
            source = program.with_suffix(".c")
            subprocess.run(["gcc", "-O2", source, "-o", binary, "-lm"], check=True)
            output, ours = best_time([LOQUAT, program])
            expected, c = best_time([binary])
            check(program.stem, output, expected)
            expected, python = best_time([sys.executable, program.with_suffix(".py")], rounds=1)
            check(program.stem, output, expected)
            print(
                f"| {program.stem} | {ours:.3f} s | {c:.3f} s | {python:.1f} s "
                f"| {python / ours:.0f}x as fast as Python |"
            )


print(f"Python {sys.version.split()[0]}, best of {ROUNDS} runs\n")
interpreted()
print()
compiled()
