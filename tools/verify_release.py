#!/usr/bin/env python3
"""Exercise our packaged binaries on x86-64 Linux using Wine and QEMU. Run only on trusted builds."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile


def extract(archive, folder):
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as zipped:
            zipped.extractall(folder)
    else:
        with tarfile.open(archive) as tar:
            tar.extractall(folder, filter="data")
    return folder / "rustymon"


def require(result, message):
    if not result:
        raise RuntimeError(message)


def check_windows_console(folder):
    """Require exactly one x64 console executable in the Windows package."""
    path = folder / "rustymon.exe"
    executables = [p for p in folder.rglob("*") if p.suffix.lower() == ".exe"]
    require(executables == [path], f"Unexpected Windows executables: {executables}")
    data = path.read_bytes()
    require(len(data) >= 64 and data[:2] == b"MZ", "Invalid Windows executable")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    optional = pe + 24
    require(len(data) >= optional + 70 and data[pe:pe + 4] == b"PE\0\0", "Invalid PE header")
    require(struct.unpack_from("<H", data, pe + 4)[0] == 0x8664 and
            struct.unpack_from("<H", data, optional)[0] == 0x20B, "Expected Windows x64")
    # IMAGE_SUBSYSTEM_WINDOWS_CUI is a console program.
    require(struct.unpack_from("<H", data, optional + 68)[0] == 3, "Expected a console executable")


def read_rows(command, cwd, *args):
    data = subprocess.check_output([*command, *args, "--json"], cwd=cwd, timeout=60)
    return [json.loads(line) for line in data.splitlines()]


def verify(options, folder):
    version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
    prefix = f"rustymon-{version}-"
    manifest = (options.dist / (prefix + "SHA256SUMS.txt")).read_text()
    builds = {
        "linux-x86_64": ["./rustymon"],
        "linux-arm64": [options.qemu, "./rustymon"],
        "windows-x86_64": [options.wine, "./rustymon.exe"],
    }
    roots = {}
    for label in [*builds, "source"]:
        suffix = ".tar.gz" if label.startswith("linux") else ".zip"
        archive = options.dist / (prefix + label + suffix)
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        require(f"{digest}  {archive.name}" in manifest.splitlines(), f"Invalid hash for {archive}")
        roots[label] = extract(archive, folder / label)
    source, native = roots["source"], roots["linux-x86_64"]
    print("All four archive hashes verified", flush=True)
    check_windows_console(roots["windows-x86_64"])
    print("Windows package contains one x64 console executable", flush=True)

    baseline = None
    for label, exe in builds.items():
        cwd = roots[label]
        for name in ["LICENSE", "README.md", "CHANGELOG.md", "docs/dashboard.png", "docs/cores.png",
                     "docs/review.png", "docs/usage.md", "docs/rewind.md", "docs/rewind-incident.png",
                     "examples/demo.jsonl", "examples/rules.json"]:
            require((source / name).read_bytes() == (cwd / name).read_bytes(), f"{label} mismatch in {name}")
        require((cwd / "notices/third-party.txt").stat().st_size > 0, f"No notices for {label}")
        info = subprocess.check_output([*exe, "--version"], cwd=cwd, text=True, timeout=60).strip()
        require(info == f"rustymon {version}", f"Unexpected version {info}")
        live = read_rows(exe, cwd, "--once", "-i", "200", "--limit", "3", "--record", "live.jsonl")
        require(len(live) == 1 and live[0]["processes"], f"{label} sample is empty")
        host = live[0]["host"]
        require(host["memory_total"] > 0 and host["cores"] and "detection" in host, f"{label} host metrics")
        require(live[0]["processes"][0]["cpu_percent"] is not None, f"{label} missing CPU rate")
        replay = read_rows(builds["linux-x86_64"], native, "--replay", cwd / "live.jsonl", "--limit", "3")
        require(replay == live, f"{label} failed cross-platform recording round trip")
        record = subprocess.run([*exe, "--record-dir", "history", "--record-mib", "8", "--count", "3",
                                 "--interval", "100"], cwd=cwd, stdout=subprocess.PIPE, timeout=60, check=True)
        require(not record.stdout, f"{label} rolling capture wrote to stdout")
        tail = read_rows(exe, cwd, "--replay", "history", "--seek", "latest", "--limit", "2")
        all_rows = read_rows(builds["linux-x86_64"], native, "--replay", cwd / "history", "--limit", "2")
        require(len(all_rows) == 3 and tail == all_rows[-1:], f"{label} rolling capture round trip")
        recorded = read_rows(exe, cwd, "--replay", "history", "--info")
        require(len(recorded) == 1 and recorded[0]["first_ms"] == all_rows[0]["timestamp_ms"]
                and recorded[0]["last_ms"] == tail[0]["timestamp_ms"]
                and 0 < recorded[0]["bytes"] <= 8 * 1024 ** 2, f"{label} rolling coverage")

        rules = read_rows(exe, cwd, "--list-rules", "--rules", "examples/rules.json")
        require({"service-shell", "sustained-worker"} <= {r["rule"] for r in rules}, f"{label} policy")
        demo = ["--replay", "examples/demo.jsonl"]
        threads = read_rows(exe, cwd, *demo, "--threads", "4412")
        spikes = read_rows(exe, cwd, *demo, "--spikes")
        alerts = read_rows(exe, cwd, *demo, "--events", "--filter", "event:alert")
        review = read_rows(exe, cwd, *demo, "--suspicious", "--filter", "risk>=70")
        require(len(threads) == 48 and len(threads[-1]["thread_sample"]["entries"]) == 12,
                f"{label} thread history")
        require(any(s["core"] == 6 and s["cpu_percent"] == 89 for s in spikes), f"{label} missing spike")
        require(len(alerts) == 5 and alerts[-1]["new_rules"] == ["deleted-image"], f"{label} alerts")
        require(review[-1]["processes"][0]["assessment"]["score"] == 90, f"{label} review")
        incident = read_rows(exe, cwd, *demo, "--ago", "1s", "--seek", "last-spike", "--cores")
        require(len(incident) == 1 and incident[0]["spikes"][0]["core"] == 6, f"{label} time seek")
        long_demo = "examples/rewind-demo.jsonl"
        if (native / long_demo).is_file():
            info = read_rows(exe, cwd, "--replay", long_demo, "--info")
            require(len(info) == 1 and info[0]["span_ms"] == 300_000, f"{label} demo coverage")
            hit = read_rows(exe, cwd, "--replay", long_demo, "--seek", "last-spike",
                            "--sort", "rise", "--limit", "1")
            require(len(hit) == 1 and hit[0]["timestamp_ms"] == 1786614120000
                    and hit[0]["processes"][0]["pid"] == 4010
                    and hit[0]["host"]["spikes"][0]["cpu_percent"] == 95, f"{label} rewind incident")
        results = (threads, spikes, alerts, review, incident)
        if baseline is None:
            baseline = results
        require(results == baseline, f"{label} disagrees on the demo session")
        print(f"{label} passed live and rolling capture, seek, replay, policy, threads, spikes, alerts and review",
              flush=True)

    subprocess.run([sys.executable, "tools/smoke_tui.py", native / "rustymon"],
                   cwd=source, timeout=90, check=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(folder / "target"))
    subprocess.run(["cargo", "test", "--locked", "--offline", "--quiet"], env=env, cwd=source, check=True)
    print("Packaged terminal and clean source build passed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", type=Path, default=Path("target/dist"))
    parser.add_argument("--wine", default="wine")
    parser.add_argument("--qemu", default="qemu-aarch64")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rustymon-release-") as temp:
        verify(args, Path(temp))
