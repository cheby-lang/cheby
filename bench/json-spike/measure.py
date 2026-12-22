#!/usr/bin/env python3
"""Times the variants of the JSON decoder spike (F3.1, D-2566) against Rust.

Each round runs every variant once, in an order that rotates from round to
round, so that a drift in the machine's speed reaches every variant alike.
Each run is timed from spawn to exit with `/usr/bin/time`, which also gives
the peak resident set. Every run's output must equal the expected output.
After the timed rounds, each Cheby variant runs once more with
CHEBY_RT_STATS=1 for the runtime's counters (D-635), and the Rust baseline
prints its own counts when it was built with the counting allocator.

    python3 measure.py --exe EXE --rust RUST --input json-bench.json \
        --reps 9 --rounds 10 --expected bench.out --out results.json
"""

import argparse
import json
import re
import statistics
import subprocess
import sys

VARIANTS = ["std", "a", "a-spans", "b", "value-std", "value-std-text",
            "value-b-tree", "value-b-text", "value-a-text"]


def run(command, env=None):
    """Runs `command` under /usr/bin/time, giving stdout, stderr and the times."""
    timed = ["/usr/bin/time", "-f", "TIME %e %U %S %M"] + command
    done = subprocess.run(timed, capture_output=True, text=True, env=env, check=False)
    if done.returncode != 0:
        sys.exit(f"{' '.join(command)} failed:\n{done.stderr}")
    lines = done.stderr.splitlines()
    wall, user, system, rss = lines[-1].split()[1:]
    return done.stdout, "\n".join(lines[:-1]), {
        "wall": float(wall), "cpu": float(user) + float(system), "rss_kb": int(rss)}


def counters(stderr):
    """The counters the runtime or the counting allocator printed."""
    found = {}
    for key, pattern in [("allocations", r"allocations\D*?(\d[\d,_]*)"),
                         ("peak_bytes", r"peak(?:_bytes)? (\d+)")]:
        match = re.search(pattern, stderr)
        if match:
            found[key] = int(re.sub(r"[,_]", "", match.group(1)))
    return found


def summary(values):
    ordered = sorted(values)
    return {"median": statistics.median(ordered), "min": ordered[0], "max": ordered[-1],
            "runs": values}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", required=True)
    parser.add_argument("--rust")
    parser.add_argument("--input", required=True)
    parser.add_argument("--reps", default="9")
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--variants", default=",".join(VARIANTS))
    parser.add_argument("--mode", default="full", choices=["full", "decode"])
    parser.add_argument("--also", action="append", default=[])
    parser.add_argument("--expected")
    parser.add_argument("--out")
    args = parser.parse_args()

    commands = {}
    for variant in args.variants.split(","):
        command = [args.exe, variant, args.input, args.reps]
        if args.mode == "decode":
            command.append("decode")
        commands[variant] = command
    for extra in args.also:
        name, target = extra.split("=", 1)
        exe, variant = target.rsplit(":", 1)
        commands[name] = [exe, variant, args.input, args.reps] + (
            ["decode"] if args.mode == "decode" else [])
    if args.rust and args.mode == "full":
        commands["rust"] = [args.rust, args.input, args.reps]
    expected = open(args.expected).read() if args.expected else None

    names = list(commands)
    times = {name: [] for name in names}
    for round_index in range(args.rounds):
        shift = round_index % len(names)
        for name in names[shift:] + names[:shift]:
            stdout, _, measured = run(commands[name])
            if expected is not None and stdout != expected:
                sys.exit(f"{name}: the output differs from {args.expected}")
            times[name].append(measured)
        print(f"round {round_index + 1} of {args.rounds}", file=sys.stderr)

    results = {}
    for name in names:
        env = None
        if name != "rust":
            env = {"CHEBY_RT_STATS": "1", "PATH": "/usr/bin:/bin"}
        _, stderr, _ = run(commands[name], env)
        results[name] = {
            "wall": summary([t["wall"] for t in times[name]]),
            "cpu": summary([t["cpu"] for t in times[name]]),
            "rss_kb": summary([t["rss_kb"] for t in times[name]]),
            "counters": counters(stderr),
        }

    rust = results.get("rust")
    print("| Variant | Wall, median (min-max) | CPU, median | vs Rust | Allocations | Peak RSS |")
    print("| --- | --- | --- | --- | --- | --- |")
    for name in names:
        r = results[name]
        ratio = ""
        if rust:
            ratio = f"{r['wall']['median'] / rust['wall']['median']:.2f}"
        allocations = r["counters"].get("allocations", "")
        print(f"| {name} | {r['wall']['median']:.2f} s ({r['wall']['min']:.2f}-{r['wall']['max']:.2f}) "
              f"| {r['cpu']['median']:.2f} s | {ratio} | {allocations} "
              f"| {r['rss_kb']['median'] / 1024:.0f} MB |")
    if args.out:
        with open(args.out, "w") as out:
            json.dump(results, out, indent=1)


if __name__ == "__main__":
    main()
