#!/usr/bin/env python3
"""Measure the local Linux TUI overhead of RustyMon and htop in identical PTYs.

Run after a release build, on a quiet host. Uses only the Python standard library.
The screens are consumed, never saved. Each tool keeps its own default data sources.
"""
import argparse
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time


def counters(pid):
    stats = Path(f"/proc/{pid}/stat").read_bytes().rsplit(b")", 1)[1].split()
    seconds = sum(map(int, stats[11:13])) / os.sysconf("SC_CLK_TCK")
    rss = int(stats[21]) * os.sysconf("SC_PAGE_SIZE") / (1024**2)
    return seconds, rss


def drain(fd, process, duration):
    until = time.monotonic() + duration
    total = 0
    while (left := until - time.monotonic()) > 0:
        if process.poll() is not None:
            raise RuntimeError(f"{process.args} exited with code {process.returncode}")
        if select.select([fd], [], [], min(left, 0.25))[0]:
            total += len(os.read(fd, 65536))
    return total


def run(command, args):
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, TERM="xterm-256color", HOME=home, XDG_CONFIG_HOME=home,
                   HTOPRC=str(Path(home) / "htoprc"), LC_ALL="C.UTF-8")
        env.pop("NO_COLOR", None)
        master, slave = pty.openpty()
        try:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
            with subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave,
                                  env=env, start_new_session=True) as process:
                try:
                    drain(master, process, args.warmup)
                    before, _ = counters(process.pid)
                    start = time.monotonic()
                    written = drain(master, process, args.seconds)
                    elapsed = time.monotonic() - start
                    after, rss = counters(process.pid)
                    visible = sum(entry.name.isdigit() for entry in Path("/proc").iterdir())
                    os.write(master, b"q")
                    process.wait(timeout=3)
                    if process.returncode != 0 or written == 0:
                        raise RuntimeError(f"{command} did not refresh and exit normally")
                finally:
                    if process.poll() is None:
                        process.kill()
        finally:
            os.close(master)
            os.close(slave)
        print(json.dumps(dict(command=command, seconds=round(elapsed, 3),
                              visible_pids=visible, cpu_percent_one_core=round(100 * (after - before) / elapsed, 3),
                              final_rss_mib=round(rss, 2), terminal_bytes=written)), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/rustymon")
    parser.add_argument("--include-compact", action="store_true", help="Also measure RustyMon with --compact")
    parser.add_argument("--seconds", type=float, default=20)
    parser.add_argument("--warmup", type=float, default=3)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--interval", type=int, default=500, help="milliseconds, a multiple of 100")
    options = parser.parse_args()
    if options.interval % 100 or not 100 <= options.interval <= 60000:
        parser.error("interval must be a multiple of 100 ms, from 100 to 60000")
    commands = [[options.binary, "--interval", str(options.interval)],
                ["htop", "-d", str(options.interval // 100)]]
    if options.include_compact:
        commands.append([*commands[0], "--compact"])
    for _ in range(options.rounds):
        for cmd in commands:
            run(cmd, options)
        # Let each of the three modes go first once in a three-round run.
        commands = commands[1:] + commands[:1]
