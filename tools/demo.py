#!/usr/bin/env python3
"""Rebuild the simulated session. This script never inspects the running machine."""
import json
import math
from pathlib import Path

MIB = 1024 ** 2
START = 1786614000000
UPTIME = 561230
# PID, parent, name, age at start (negative means appears later), CPU, RSS MiB,
# threads, read KiB/s, write KiB/s
JOBS = [
    (1, 0, "systemd", 561228, 0, 14, 1, 0, 0),
    (3, 0, "kworker/0:0", 561227, 0, 0, 1, 0, 0),
    (7, 0, "irq/9-acpi", 561226, 0, 0, 1, 0, 0),
    (757, 1, "systemd-resolve", 561200, 0, 11, 1, 0, 0),
    (784, 1, "systemd-logind", 561199, 0, 4.6, 1, 0, 0),
    (810, 1, "systemd-udevd", 561193, 0, 12, 1, 0, 0),
    (826, 1, "postgres", 561190, 35, 1110, 24, 300, 2530),
    (875, 1, "redis-server", 561182, 6, 201, 6, 0, 0),
    (882, 1, "containerd", 561181, 0, 26, 23, 0, 0),
    (887, 1, "dbus-broker", 561173, 0, 2.4, 1, 0, 0),
    (932, 1, "cron", 560147, 0, 1.2, 1, 0, 0),
    (942, 1, "cupsd", 560136, 0, 5.7, 1, 0, 0),
    (1002, 1, "dbus-daemon", 560131, 0, 1.6, 1, 0, 0),
    (1048, 1, "NetworkManager", 560123, 0, 24, 1, 0, 0),
    (1201, 1, "chromium", 420100, 11, 840, 32, 0, 18),
    (1241, 1, "pipewire", 419999, 0, 12, 3, 0, 0),
    (1279, 1, "sshd", 412600, 0, 5.2, 1, 0, 0),
    (1332, 1, "nginx", 403003, 9, 19, 2, 0, 0),
    (1529, 1, "Xorg", 390070, 2, 65, 5, 0, 0),
    (1530, 882, "docker", 389020, 0, 43, 30, 0, 0),
    (2015, 2028, "clangd", 342001, 3, 138, 7, 0, 54),
    (2028, 1, "code", 342005, 2, 467, 19, 0, 0),
    (2404, 1, "alacritty", 330100, 1, 32, 3, 0, 0),
    (2426, 2028, "node", 330060, 25, 276, 11, 0, 0),
    (2479, 2404, "tmux: server", 320002, 0, 5.2, 1, 0, 0),
    (2485, 2479, "fish", 310100, 0, 8.3, 1, 0, 0),
    (2502, 2485, "git", -6.5, 0, 19, 1, 0, 0),
    (2512, 1, "python3", 308112, 23, 128, 8, 264, 0),
    (2548, 2512, "worker-pool", 308111, 3, 74, 5, 0, 0),
    (2970, 2404, "bash", 301100, 0, 5.8, 1, 0, 0),
    (3132, 2485, "journalctl", 290067, 0, 3.4, 1, 0, 0),
    (3760, 2970, "zstd", 1300, 63, 43, 4, 16800, 4234),
    (3761, 2970, "less", 1299, 0, 0.9, 1, 0, 0),
    (4308, 2485, "cargo", 752, 2.4, 62, 6, 0, 0),
    (4412, 4308, "rustc", 648, 148, 734, 12, 450, 7040),
    (4417, 4308, "rustc", 643, 112, 527, 9, 1280, 2850),
    (5023, 2485, "rustymon", 37, 1.1, 4.9, 4, 0, 0),
    (6101, 4308, "packager", -3, 8, 54, 3, 256, 144),
    (6120, 2426, "sync-helper", -8, 54, 97, 2, 18, 2176),
    (6123, 1201, "sh", -15, 2, 4, 1, 0, 0),
]
FINDINGS = {
    6101: [(6, "temp-image", 30, "Executable runs from a temporary directory")],
    6120: [(16, "shm-image", 65, "Executable runs from shared memory storage"),
           (34, "deleted-image", 25, "Executable is marked deleted while still running")],
    6123: [(30, "app-shell", 55, "A browser or document viewer directly started a shell")],
    2426: [(25, "deleted-image", 25, "Executable is marked deleted while still running")],
}
BURSTS = {6: 3, 10: 5, 13: 1, 18: 7, 21: 2, 26: 3, 30: 0, 33: 5, 37: 7, 41: 2, 44: 6, 47: 2}


def process(t, job, old):
    pid, ppid, name, age, base, rss, threads, read, write = job
    phase = (pid % 23) * 0.7
    scale = 1 + 0.30 * math.sin(t * 0.47 + phase) + 0.16 * math.cos(phase + t * 1.2)
    cpu = base * scale * (0.78 + 0.24 * math.sin(t * 0.35 - 0.8))
    if pid == 4412 and t in BURSTS:
        cpu += 89
    cpu = round(cpu, 1)
    growth = int(MIB * (0.8 + math.sin(t * 0.4 + phase) * 1.5)) if base >= 20 else 0
    if t in [10, 30] and pid == 4417:
        growth += 21 * MIB
    bandwidth = {"read": int(read * 1024 * scale), "write": int(write * 1024 * scale)}
    counters = {k: old.get("io_bytes", {}).get(k, 0) + v // 2 for k, v in bandwidth.items()}
    row = {
        "pid": pid, "ppid": ppid, "start_id": int((UPTIME - age) * 100), "name": name,
        "state": "running" if cpu >= 40 else "sleeping", "threads": threads,
        "priority": 20, "session": 1 if age < 400000 else 0, "age_secs": int(age + t / 2),
        "cpu_time_us": old.get("cpu_time_us", int(max(0, age) * base * 1000)) + int(cpu * 5000),
        "rss_bytes": old.get("rss_bytes", int(rss * MIB)) + growth,
        "virtual_bytes": int((2.5 * rss + 128) * MIB) if rss else 0, "handles": None,
        "io_bytes": counters, "cpu_percent": cpu, "rss_delta": growth, "io_bytes_per_sec": bandwidth,
    }
    if old:
        row["cpu_delta"] = round(cpu - old["cpu_percent"], 1)
    hits = [{"rule": rule, "score": score, "reason": reason}
            for start, rule, score, reason in FINDINGS.get(pid, []) if t >= start]
    if hits:
        row["assessment"] = {"score": sum(h["score"] for h in hits), "findings": hits}
    return row


def threads(p):
    result = {"pid": 4412, "start_id": p["start_id"], "entries": []}
    for i, weight in enumerate([.13, .19, .21, .18, .10, .06, .05, .04, .02, .01, .005, .005]):
        result["entries"].append({
            "tid": 4412 if i == 0 else 5502 + i, "name": "rustc" if i == 0 else f"worker-{i}",
            "state": "running" if i == 2 else "sleeping", "priority": 20, "start_id": p["start_id"] + i,
            "cpu_time_us": int(p["cpu_time_us"] * weight), "cpu_percent": round(p["cpu_percent"] * weight, 1),
        })
    return result


def loads(t, total):
    # Distribute total process CPU over eight logical processors. Keep the
    # injected burst and its preceding low reading fixed while balancing.
    cores = [total / 8 + 21 * math.sin(t * .33 + i * .79)
             + 13 * math.cos(t * .87 + i * .59) for i in range(8)]
    cores = [min(100, max(0, n)) for n in cores]
    burst = 82 + (t * 7 + 3) % 19
    quiet = 12 + (t * 11) % 31
    fixed = {BURSTS[k]: v for k, v in ((t, burst), (t + 1, quiet)) if k in BURSTS}
    for i, v in fixed.items():
        cores[i] = v
    for _ in range(10):
        change = total - sum(cores)
        modify = [i for i in range(8) if i not in fixed and
                  ((change > 0 and cores[i] < 100) or (change <= 0 and cores[i] > 0))]
        for i in modify:
            cores[i] = min(100, max(0, cores[i] + change / len(modify)))
    return [round(min(100, max(0, n)), 1) for n in cores]


def events(old, rows, t):
    for pid, p in rows.items():
        before = old.get(pid, {})
        if t and not before:
            yield {"kind": "seen", "process": p}
        if before.get("assessment") != p.get("assessment"):
            existing = [h["rule"] for h in before.get("assessment", {}).get("findings", [])]
            new_rules = [h["rule"] for h in p["assessment"]["findings"] if h["rule"] not in existing]
            yield {"kind": "alert", "process": p, "new_rules": new_rules}
        if t and before:
            if p["rss_delta"] >= 16 * MIB:
                yield {"kind": "growth", "process": p}
            if before["cpu_percent"] < 80 <= p["cpu_percent"]:
                yield {"kind": "cpu", "process": p}
            if sum(before["io_bytes_per_sec"].values()) < 10 * MIB <= sum(p["io_bytes_per_sec"].values()):
                yield {"kind": "io", "process": p}
        if before.get("cpu_percent", 0) < 105 <= p["cpu_percent"]:
            yield {"kind": "watch", "process": p}
    for pid in old.keys() - rows.keys():
        yield {"kind": "gone", "process": old[pid]}


def session():
    old, previous = {}, []
    for t in range(48):
        rows = {job[0]: process(t, job, old.get(job[0], {})) for job in JOBS
                if job[3] + t / 2 >= 0 and not (job[0] == 2502 and t >= 38)}
        cores = loads(t, sum(p["cpu_percent"] for p in rows.values()))
        spikes = [{"core": i, "previous_percent": prev, "cpu_percent": cur}
                  for i, (cur, prev) in enumerate(zip(cores, previous)) if cur >= 75 and cur - prev >= 30]
        checked = len(rows) - 2
        host = {
            "cpu_percent": round(sum(cores) / 8, 1), "core_ids": list(range(8)), "cores": cores,
            "spikes": spikes, "memory_used": int(9.6 * 1024 ** 3) + sum(p["rss_bytes"] for p in rows.values()),
            "memory_total": 32 * 1024 ** 3, "uptime_secs": UPTIME + t // 2,
            "skipped": 0, "cached_exits": 0, "io_enabled": True,
            "detection": {"checked": checked, "paths": checked - 1, "rules": 6,
                          "flagged": sum("assessment" in p for p in rows.values()),
                          "cached": max(0, len(old) - 3)},
        }
        yield {"version": 2, "platform": "linux", "timestamp_ms": START + t * 500, "interval_ms": 500,
               "scan_us": 980 + int(124 * math.sin(t)), "host": host, "processes": list(rows.values()),
               "events": list(events(old, rows, t)), "thread_sample": threads(rows[4412])}
        old, previous = rows, cores


if __name__ == "__main__":
    out = Path(__file__).resolve().parents[1] / "examples" / "demo.jsonl"
    with out.open("w", encoding="utf-8", newline="\n") as file:
        for frame in session():
            print(json.dumps(frame, separators=(",", ":")), file=file)
