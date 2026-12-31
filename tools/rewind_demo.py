#!/usr/bin/env python3
"""Generate five simulated minutes with 300 processes and one known CPU spike."""
import argparse
import json
import math
from pathlib import Path

from demo import START, UPTIME, MIB, process

# Start at 09:40, spike on CPU 6 at 09:42, inspect at 09:45 UTC.
SPIKE = 240
WORKER = 4010


def session(changing_io=False):
    active = [
        (1, "systemd", 0), (826, "postgres", 36), (875, "redis-server", 22),
        (882, "containerd", 9), (887, "dbus-broker", 3), (1279, "sshd", 1),
        (1332, "nginx", 29), (2150, "python3", 17), (3001, "node", 26),
        (4000, "job-server", 11), (WORKER, "worker-pool", 15), (5023, "rustymon", 2),
    ]
    jobs = active + [(6000 + i, f"idle-worker-{i:03d}", 0) for i in range(300 - len(active))]
    rows = []
    for pid, name, _ in jobs:
        parent = 0 if pid == 1 else 4000 if pid == WORKER or pid >= 6000 else 1
        data = (pid, parent, name, UPTIME - pid, 0, 6 if pid >= 6000 else 80, 1, 0, 0)
        rows.append(process(0, data, {}))
    for tick in range(601):
        # A consumer may retain earlier frames. Do not mutate their counters.
        rows = [dict(p, io_bytes=p["io_bytes"].copy()) for p in rows]
        events = []
        for p, (pid, _, base) in zip(rows, jobs):
            p["age_secs"] = UPTIME - pid + tick // 2
            if not base:
                if changing_io and pid >= 6000:
                    # Stress history storage with the same row count and CPU
                    # readings but a different I/O counter in every snapshot.
                    p["io_bytes"]["read"] = tick * 512
                    p["io_bytes_per_sec"] = {"read": 1024, "write": 0}
                continue
            cpu = round(base * (1 + 0.19 * math.sin(tick * .21 + pid)), 1)
            if pid == WORKER:
                cpu = 90 if tick == SPIKE else 15
            p["cpu_delta"] = round(cpu - p["cpu_percent"], 1) if tick else None
            p["cpu_time_us"] += int(cpu * 5000)
            p["cpu_percent"] = cpu
            p["state"] = "running" if cpu > 30 else "sleeping"
            io = {"read": int(2048 * cpu), "write": int(6000 * cpu)}
            p["io_bytes_per_sec"] = io
            for field, rate in io.items():
                p["io_bytes"][field] += rate // 2
            if cpu >= 80:
                events.append({"kind": "cpu", "process": p})

        total = sum(p["cpu_percent"] for p in rows)
        six = 95 if tick == SPIKE else 20 if tick == SPIKE - 1 else round(22 + 9 * math.sin(.33 * tick), 1)
        # Balance the remaining load across the seven other CPUs.
        waves = [8 * math.sin(tick * .18 + i * math.tau / 7) for i in range(7)]
        cores = [round((total - six) / 7 + v, 1) for v in waves]
        cores.insert(6, six)
        spikes = [{"core": 6, "previous_percent": 20, "cpu_percent": 95}] if tick == SPIKE else []
        host = {
            "cpu_percent": round(total / 8, 1), "core_ids": list(range(8)),
            "cores": cores, "spikes": spikes, "uptime_secs": UPTIME + tick // 2,
            "memory_total": 16 * 1024 * MIB, "memory_used": 6490 * MIB,
            "skipped": 0, "io_enabled": True, "cached_exits": 0,
        }
        yield {"version": 2, "platform": "linux", "timestamp_ms": START + 500 * tick,
               "interval_ms": 500, "scan_us": 4100 + tick % 13 * 10, "host": host,
               "processes": rows, "events": events}


def write_demo(path, changing_io=False):
    path.parent.mkdir(exist_ok=True, parents=True)
    with path.open("x", encoding="utf-8", newline="\n") as file:
        for frame in session(changing_io):
            print(json.dumps(frame, separators=(",", ":")), file=file)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path, nargs="?", default=Path("target/rewind-demo.jsonl"))
    parser.add_argument("--changing-io", action="store_true", help="change the idle workers' read counters every sample")
    options = parser.parse_args()
    path = options.path
    write_demo(path, options.changing_io)
    print(f"Created {path} with 601 synthetic snapshots ({path.stat().st_size:,} bytes)")
