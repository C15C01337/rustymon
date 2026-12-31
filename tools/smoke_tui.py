#!/usr/bin/env python3
"""Exercise the real Linux TUI in a PTY. Only Python's standard library is needed."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time


class Session:
    def __init__(self, master, slave):
        self.master, self.slave = master, slave
        self.output = bytearray()
        self.process = None

    def resize(self, cols, rows):
        dims = struct.pack("HHHH", rows, cols, 0, 0)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, dims)
        if self.process is not None:
            self.process.send_signal(signal.SIGWINCH)

    def send(self, keys):
        self.output.clear()
        os.write(self.master, keys)

    def until(self, predicate, timeout=6.0):
        deadline = time.monotonic() + timeout
        while not predicate():
            if self.process.poll() is not None:
                self.drain()
                if predicate():
                    return
                raise RuntimeError(f"early exit {self.process.returncode}")
            if time.monotonic() > deadline:
                raise TimeoutError("TUI did not reach the expected state")
            self.drain(0.03)

    def drain(self, wait=0):
        if select.select([self.master], [], [], wait)[0]:
            self.output.extend(os.read(self.master, 65536))

    def settle(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.drain(0.02)

    def expect(self, text):
        self.until(lambda: text in self.output)

    def expect_words(self, text):
        # On a blank monochrome screen the backend moves past spaces by
        # column instead of emitting a literal space between words.
        self.until(lambda: text in re.sub(rb"\x1b\[\d+G", b" ", self.output))


@contextlib.contextmanager
def session(*args):
    master, slave = pty.openpty()
    before = termios.tcgetattr(slave)
    tui = Session(master, slave)
    try:
        tui.resize(140, 32)
        env = dict(os.environ, TERM="xterm-256color", LC_ALL="C.UTF-8")
        with subprocess.Popen([binary, *args], stdin=slave, stdout=slave, stderr=slave,
                              start_new_session=True, env=env) as p:
            tui.process = p
            try:
                tui.expect(b"\x1b[?1049h")
                tui.expect(b"RUSTYMON")
                assert not termios.tcgetattr(slave)[3] & termios.ICANON
                yield tui
                tui.until(lambda: p.poll() is not None)
                assert p.returncode == 0, p.returncode
                while select.select([master], [], [], 0)[0]:
                    tui.drain()
                assert b"\x1b[?1049l" in tui.output
                assert b"\x1b[?25h" in tui.output
                if "--no-mouse" not in args:
                    assert b"\x1b[?1000l" in tui.output
                assert before == termios.tcgetattr(slave), "raw mode was not restored"
            finally:
                if p.poll() is None:
                    p.kill()
    finally:
        os.close(master)
        os.close(slave)


def check_recording(path):
    def count():
        return path.read_bytes().count(b"\n")

    with session("-i", "125", "--record", path) as tui:
        pid = tui.process.pid
        tui.until(lambda: count() >= 2)
        tui.send(b"s")
        tui.expect(b"Listed")
        tui.send(b"s")
        tui.settle(0.05)
        tui.send(f"/pid:{pid}\r".encode())
        tui.expect(b"Listed")
        tui.send(b"wT")
        tui.expect(b"TID")
        tui.settle(0.35)
        tui.send(b" ")
        tui.expect(b"PAUS")  # The last E can be unchanged from REC.
        tui.settle(0.3)
        n = count()
        tui.settle(0.4)
        assert count() == n, "paused sampling kept running"
        # One scan can be in flight at pause. It is recorded but the paused
        # screen stays put. Consume that frame first if there is one.
        tui.send(b"\x1b[C")
        tui.expect(b"\x1b[?25l")
        tui.settle(0.35)
        assert count() in (n, n + 1)
        n = count()
        tui.send(b"\x1b[C")
        tui.until(lambda: count() == n + 1)
        tui.settle(0.25)
        assert count() == n + 1, "step should add exactly one sample"
        tui.resize(25, 5)
        tui.expect(b"resize to")
        tui.resize(80, 24)
        tui.expect(b"RUSTYMON")
        tui.send(b"?")
        tui.expect(b"Controls")
        tui.send(b"qq")
    frames = [json.loads(line) for line in path.read_bytes().splitlines()]
    assert any(f.get("thread_sample", {}).get("pid") == pid for f in frames)
    matches = [e for f in frames for e in f["events"] if e["kind"] == "watch"]
    assert len(matches) == 1 and matches[0]["process"]["pid"] == pid
    with session("--replay", path, "-i", "50", "--events", "-f", "event:watch") as tui:
        tui.expect(b"REPLAY")
        tui.expect(b"WATCH")
        tui.send(b"v")
        tui.expect(b"back")
        tui.send(b"q")


def check_review_and_spikes():
    demo = Path(__file__).resolve().parents[1] / "examples" / "demo.jsonl"
    with session("--replay", demo, "--cores", "-i", "50") as tui:
        tui.expect(b"RECENT SPIKES")
        tui.expect(b"END")
        tui.send(b",")
        # Cursor-addressed diffs can reuse unchanged letters in "step spikes".
        tui.expect(b"Space resumes")
        tui.send(b"v")
        tui.expect(b"PROCESS")
        tui.send(b"4")
        tui.expect(b"RECENT ALERTS")
        tui.expect(b"shm-image")
        tui.send(b"A")
        tui.expect(b"ALERT")
        tui.send(b"v")
        tui.expect(b"back")
        tui.send(b"q")


def check_seek():
    demo = Path(__file__).resolve().parents[1] / "examples" / "demo.jsonl"
    # Latest spike at or before 09:40:22.5 is on CPU 6, at 09:40:22.
    with session("--replay", demo, "--ago", "1s", "--seek", "last-spike", "-i", "100") as tui:
        for label in [b"PAUSED", b"CPU 06", b"09:40:22", b"rewind 22s", b"1.5s before end"]:
            tui.expect_words(label)
        tui.send(b"\x1b[D")
        tui.settle(0.25)
        tui.resize(132, 33)  # repaint the time label even for a one-digit change
        tui.expect(b"09:40:21")
        tui.send(b"v")
        tui.expect(b"PROCESS")
        tui.send(b" ")
        tui.expect(b"END")
        tui.send(b"q")
    with session("--replay", demo, "--seek", "last-alert", "--history-rows", "100") as tui:
        for label in [b"PAUSED", b"last alert", b"row cap", b"ALERT"]:
            tui.expect_words(label)
        tui.send(b"v")
        tui.expect(b"back")
        tui.send(b"q")


def check_disconnect():
    # No controlling tty means the kernel need not send SIGHUP. A paused UI
    # must still detect that its input vanished, even with no pending redraw.
    master, slave = pty.openpty()
    tui = Session(master, slave)
    try:
        tui.resize(100, 24)
        with subprocess.Popen([binary, "-i", "60000"], stdin=slave, stdout=slave,
                              stderr=slave, start_new_session=True) as p:
            try:
                tui.process = p
                tui.expect(b"RUSTYMON")
                tui.send(b" ")
                tui.expect(b"PAUS")
                os.close(master)
                master = None
                assert p.wait(timeout=3) == 0, "unclean terminal disconnect"
            finally:
                if p.poll() is None:
                    p.kill()
    finally:
        if master is not None:
            os.close(master)
        os.close(slave)


if __name__ == "__main__":
    binary = sys.argv[1] if len(sys.argv) > 1 else "target/release/rustymon"
    with tempfile.TemporaryDirectory() as directory:
        check_recording(Path(directory) / "recording.jsonl")
    with session("--no-mouse") as monitor:
        monitor.send(b"\x03")
    with session("--no-mouse") as monitor:
        monitor.process.terminate()
    check_review_and_spikes()
    check_seek()
    check_disconnect()
    print("PTY passed (branch, watch, threads, step, resize, replay, seek, rewind, row cap, cores, spikes, review, alerts, q, Ctrl+C, SIGTERM, disconnect)")
