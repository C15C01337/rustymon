#!/usr/bin/env python3
"""Collect aggregate scan and TUI measurements on Linux without saving process names."""
import argparse
from collections import Counter
from contextlib import contextmanager
import json
import os
from pathlib import Path
import platform
import resource
import subprocess
import sys
import time


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def states():
    counts = Counter()
    for entry in Path("/proc").glob("[0-9]*/stat"):
        try:
            counts[entry.read_bytes().rsplit(b")", 1)[1].split()[0].decode()] += 1
        except (OSError, IndexError):
            continue
    return dict(counts)


def sample(binary, count, options):
    start = time.monotonic()
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = json.loads(command(binary, "--bench", str(count), "--json", *options))
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    result.update(
        wall_seconds=round(time.monotonic() - start, 5),
        user_seconds=round(usage.ru_utime - before.ru_utime, 5),
        system_seconds=round(usage.ru_stime - before.ru_stime, 5),
        version=command(binary, "--version"),
        options=options,
    )
    print(result["version"], *options, "p50", round(result["p50_us"], 2), "µs", file=sys.stderr, flush=True)
    return result


@contextmanager
def sleepers(count):
    children = []
    try:
        for _ in range(count):
            children.append(subprocess.Popen(["sleep", "600"]))
        if children:
            time.sleep(0.5)
        yield
    finally:
        for child in children:
            if child.poll() is None:
                child.terminate()
        for child in children:
            child.wait()


def measure(args):
    if platform.system() != "Linux":
        raise SystemExit("This comparison uses Linux procfs and PTYs.")
    result = dict(
        os=platform.system(),
        kernel=platform.release(),
        machine=platform.machine(),
        logical_cpus=os.cpu_count(),
        cpu_model=next((line.split(":", 1)[1].strip()
                        for line in Path("/proc/cpuinfo").read_text().splitlines()
                        if line.startswith("model name")), "unknown"),
        compiler=command("rustc", "--version"),
        process_states=states(),
    )
    modes = [[], ["--no-detect"], ["--fresh"], ["--no-io"], ["--workers", "2"], ["--cores"]]
    result["scans"] = [sample(args.binary, args.scans, mode) for mode in modes]
    if args.baseline:
        result["baseline"] = sample(args.baseline, args.scans, [])
    if args.extra_processes:
        with sleepers(args.extra_processes):
            extra = dict(sleepers=args.extra_processes, process_states=states())
            if args.baseline:
                extra["baseline"] = sample(args.baseline, args.scans, [])
            extra["scans"] = [sample(args.binary, args.scans, mode) for mode in [[], ["--workers", "2"]]]
            result["extra"] = extra
    if args.rounds:
        result["htop"] = command("htop", "--version")
        result["tui"] = dict(warmup=args.warmup, seconds=args.seconds, rounds=args.rounds,
                             interval_ms=args.interval, terminal="120x32", runs=[])
        print("Measuring TUI overhead in independent PTYs", file=sys.stderr, flush=True)
        script = Path(__file__).with_name("compare_tui.py")
        launch = [sys.executable, script, "--binary", args.binary, "--include-compact"]
        for option in ["rounds", "seconds", "warmup", "interval"]:
            launch += ["--" + option, str(getattr(args, option))]
        with subprocess.Popen(launch, text=True, stdout=subprocess.PIPE) as proc:
            for line in proc.stdout:
                run = json.loads(line)
                run["command"][0] = Path(run["command"][0]).name
                result["tui"]["runs"].append(run)
                print(run, file=sys.stderr, flush=True)
            if proc.wait() != 0:
                raise SystemExit("TUI measurement failed")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/x86_64-unknown-linux-musl/release/rustymon")
    parser.add_argument("--baseline", help="Optional prior version with --bench support")
    parser.add_argument("--scans", type=int, default=500)
    parser.add_argument("--extra-processes", type=int, default=0,
                        help="Also measure with this many temporary sleep processes (0–256)")
    parser.add_argument("--rounds", type=int, default=3, help="Set to 0 to skip htop comparison")
    parser.add_argument("--seconds", type=float, default=35)
    parser.add_argument("--warmup", type=float, default=5)
    parser.add_argument("--interval", type=int, default=500)
    args = parser.parse_args()
    if not 0 <= args.extra_processes <= 256 or args.rounds < 0 or args.warmup < 0 or args.seconds <= 0:
        parser.error("Check the process count, round count and timing arguments")
    print(json.dumps(measure(args), indent=2))
