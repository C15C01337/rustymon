#!/usr/bin/env python3
"""Time paused replay in a real Linux pseudo-terminal using the synthetic five-minute trace."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
from statistics import median
import subprocess
import tempfile
import time

import smoke_tui
from rewind_demo import write_demo

CASES = {
    "default": (["--seek", "latest"], "29.5s", 60),
    "row_cap": (["--seek", "latest", "--history", "600"], "52.5s", 106),
    "long": (["--seek", "latest", "--history", "600", "--history-rows", "200000"], "4m59.5s", 600),
    "last_spike": (["--seek", "last-spike"], "29.5s", 60),
}


def measure(binary, demo, case):
    args, span, count = CASES[case]
    smoke_tui.binary = str(binary)
    started = time.perf_counter_ns()
    with smoke_tui.session("--replay", demo, *args) as tui:
        tui.expect_words(b"Replay paused")
        elapsed_ms = (time.perf_counter_ns() - started) / 1e6
        tui.expect_words(f"rewind {span}".encode())
        tui.expect(f"{count}/{count}".encode())
        if case == "row_cap":
            tui.expect_words(b"row cap")
        if case == "last_spike":
            for label in [b"CPU 06", b"3m00s before end", b"09:42:00", b"worker-pool"]:
                tui.expect_words(label)
        status = Path(f"/proc/{tui.process.pid}/status").read_text()
        rss_kib = int(re.search(r"VmRSS:\s*(\d+)", status)[1])
        tui.send(b"q")
    return {"open_ms": round(elapsed_ms, 2), "rss_kib": rss_kib}


def benchmark(demo, binary, runs, compare):
    # The timer includes process startup, data loading and the first TUI draw.
    # No terminal emulator rasterization or monitor sampling delay is included.
    os.environ["NO_COLOR"] = "1"
    builds = {"current": binary}
    if compare:
        builds["comparison"] = compare
    tests = [(build, case) for build in builds for case in CASES
             if build == "current" or case == "row_cap"]
    results = {
        "machine": platform.machine(), "os": platform.system(), "terminal": "140x32, NO_COLOR=1",
        "demo_bytes": demo.stat().st_size, "demo_sha256": hashlib.sha256(demo.read_bytes()).hexdigest(),
        "cases": {}, "runs": runs, "warmups": 1,
    }
    for build, case in tests:
        key = f"{build}.{case}"
        results["cases"][key] = {"args": CASES[case][0], "samples": []}
    for i in range(runs + 1):
        # Rotate order to spread any startup or contention cost.
        for build, case in tests:
            sample = measure(builds[build], demo, case)
            if i:
                results["cases"][f"{build}.{case}"]["samples"].append(sample)
        tests.append(tests.pop(0))
    for key, case in results["cases"].items():
        case["median"] = {field: median(v[field] for v in case["samples"]) for field in ("open_ms", "rss_kib")}
    # Confirm the independent time-based lookup in batch mode.
    cmd = [binary, "--replay", demo, "--ago", "3m", "--json", "--sort", "rise", "--limit", "1"]
    row = json.loads(subprocess.check_output(cmd, timeout=30))
    worker = row["processes"][0]
    if (row["timestamp_ms"], worker["pid"], worker["cpu_delta"]) != (1786614120000, 4010, 75):
        raise RuntimeError("batch lookup failed to identify the simulated spike")
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?", default=Path("target/release/rustymon"))
    parser.add_argument("--runs", type=int, default=5, help="timed trials per case after one warmup")
    parser.add_argument("--compare", type=Path, help="optional earlier build with seek support for the capped case")
    parser.add_argument("--changing-io", action="store_true", help="change 288 workers' read counters every sample")
    options = parser.parse_args()
    if options.runs < 1:
        parser.error("use at least one timed trial")
    with tempfile.TemporaryDirectory(prefix="rustymon-rewind-") as folder:
        path = Path(folder) / "rewind-demo.jsonl"
        write_demo(path, options.changing_io)
        result = benchmark(path, options.binary, options.runs, options.compare)
        result["changing_io"] = options.changing_io
        print(json.dumps(result, indent=2))
