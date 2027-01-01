#!/usr/bin/env python3
"""Times every benchmark in Loquat and in Python, and checks that both agree.

Usage: cargo build --release && python3 benchmarks/run.py
"""

import pathlib
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).parent
LOQUAT = HERE.parent / "target/release/loquat"
ROUNDS = 3


def best_time(command):
    """Returns the output and the fastest of a few runs, in seconds."""
    best, output = float("inf"), None
    for _ in range(ROUNDS):
        start = time.perf_counter()
        output = subprocess.run(command, check=True, capture_output=True, text=True).stdout
        best = min(best, time.perf_counter() - start)
    return output, best


print(f"Python {sys.version.split()[0]}, best of {ROUNDS} runs\n")
print("| Benchmark | Loquat | Python | Speedup |")
print("| --- | ---: | ---: | ---: |")
for program in sorted(HERE.glob("*.loq")):
    output, ours = best_time([LOQUAT, program])
    expected, theirs = best_time([sys.executable, program.with_suffix(".py")])
    assert output == expected, f"{program.stem}: {output!r} != {expected!r}"
    print(f"| {program.stem} | {ours:.2f} s | {theirs:.2f} s | {theirs / ours:.1f}x |")
