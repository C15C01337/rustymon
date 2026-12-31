#!/usr/bin/env python3
"""Package prebuilt release targets from a clean Git checkout. Requires Python 3.11+."""
import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import time
import tomllib
import zipfile

TARGETS = {
    "linux-x86_64": "x86_64-unknown-linux-musl",
    "linux-arm64": "aarch64-unknown-linux-musl",
    "windows-x86_64": "x86_64-pc-windows-gnu",
}


def output(*args):
    return subprocess.check_output(args, text=True).rstrip("\n")


def notices(target, version, rust_docs, libc_notice):
    """Collect license texts for the locked normal dependency graph of this target."""
    meta = json.loads(output("cargo", "metadata", "--locked", "--offline",
                             "--format-version", "1", "--filter-platform", target))
    crates = {(p["name"], "v" + p["version"]): Path(p["manifest_path"]).parent
              for p in meta["packages"]}
    tree = output("cargo", "tree", "--locked", "--offline", "--target", target,
                  "--edges", "normal", "--no-dedupe", "--prefix", "none", "--format", "{p}")
    grouped = {}

    def add(title, path):
        body = path.read_text(encoding="utf-8").strip()
        grouped.setdefault(body, []).append(title)

    for line in sorted(set(tree.splitlines())):
        name, crate_version, *_ = line.split()
        if name == "rustymon":
            continue
        root = crates[name, crate_version]
        # The winapi import-library crate shares the winapi project's license.
        if name == "winapi-x86_64-pc-windows-gnu":
            root = next(path for (key, _), path in crates.items() if key == "winapi")
        texts = [f for f in root.iterdir() if f.is_file() and
                 f.name.lower().startswith(("license", "licence", "copying", "notice"))]
        if not texts:
            raise ValueError(f"Review missing licenses for {name} {crate_version}")
        for file in sorted(texts):
            add(f"{name} {crate_version}  /  {file.name}", file)
    for license_file in ["MIT.txt", "Apache-2.0.txt"]:
        add("Rust standard library  /  " + license_file, rust_docs / "licenses" / license_file)
    add("MinGW-w64" if "windows" in target else "musl libc", libc_notice)
    result = f"Third-party notices for RustyMon {version}\n\nIdentical license texts are grouped together.\n"
    for body, titles in grouped.items():
        separator = "=" * 78
        result += f"\n{separator}\n" + "\n".join(titles) + f"\n{separator}\n\n{body}\n"
    return result.encode()


def write_archive(path, files, timestamp):
    # Normalize owner and time fields, including the gzip header.
    def entries():
        for name, (body, mode) in sorted(files.items()):
            yield "rustymon/" + name, body, mode

    if path.suffix == ".zip":
        with zipfile.ZipFile(path, "w") as archive:
            for name, body, mode in entries():
                info = zipfile.ZipInfo(name, time.gmtime(timestamp)[:6])
                info.create_system = 3
                info.external_attr = (0o100000 | mode) << 16
                archive.writestr(info, body, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        with zipfile.ZipFile(path) as archive:
            for name, body, _ in entries():
                if archive.read(name) != body:
                    raise ValueError(f"ZIP verification failed for {name}")
    else:
        with path.open("wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=timestamp) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as archive:
                for name, body, mode in entries():
                    info = tarfile.TarInfo(name)
                    info.size, info.mode, info.mtime = len(body), mode, timestamp
                    archive.addfile(info, io.BytesIO(body))
        with tarfile.open(path, "r:gz") as archive:
            for name, body, mode in entries():
                if archive.extractfile(name).read() != body or archive.getmember(name).mode != mode:
                    raise ValueError(f"Tar verification failed for {name}")
    print(f"Verified {path.name}  ({len(files)} files, {path.stat().st_size:,} bytes)")


def package(args):
    if output("git", "status", "--porcelain"):
        raise SystemExit("Package from a clean Git checkout at the repository root")
    version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
    prefix = f"rustymon-{version}-"
    timestamp = int(output("git", "show", "-s", "--format=%ct", "HEAD"))
    docs = Path(output("rustc", "--print", "sysroot")) / "share/doc/rust"
    paths = output("git", "ls-files", "-z").rstrip("\0").split("\0")
    source = {p: (Path(p).read_bytes(), 0o755 if Path(p).stat().st_mode & 0o111 else 0o644)
              for p in paths}
    common = {name: entry for name, entry in source.items()
              if name in {"LICENSE", "README.md", "CHANGELOG.md"} or name.startswith(("docs/", "examples/"))}
    if args.rewind_demo:
        # Generate in isolation so a local live recording cannot be packaged.
        from rewind_demo import write_demo
        with tempfile.TemporaryDirectory() as directory:
            demo = Path(directory) / "rewind-demo.jsonl"
            write_demo(demo)
            common["examples/rewind-demo.jsonl"] = (demo.read_bytes(), 0o644)
    args.out.mkdir(exist_ok=True, parents=True)
    files = []
    for label, target in TARGETS.items():
        windows = "windows" in target
        executable = "rustymon.exe" if windows else "rustymon"
        content = common.copy()
        content[executable] = ((args.target_dir / target / "release" / executable).read_bytes(), 0o755)
        license_file = args.mingw_notice if windows else args.musl_notice
        content["notices/third-party.txt"] = (notices(target, version, docs, license_file), 0o644)
        content["notices/rust-standard-library.html"] = ((docs / "COPYRIGHT-library.html").read_bytes(), 0o644)
        path = args.out / (prefix + label + (".zip" if windows else ".tar.gz"))
        write_archive(path, content, timestamp)
        files.append(path)
    files.append(args.out / (prefix + "source.zip"))
    write_archive(files[-1], source, timestamp)
    sums = (hashlib.sha256(path.read_bytes()).hexdigest() + "  " + path.name + "\n" for path in files)
    (args.out / (prefix + "SHA256SUMS.txt")).write_text("".join(sums), encoding="ascii", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--musl-notice", required=True, type=Path, help="musl copyright and license text")
    parser.add_argument("--mingw-notice", required=True, type=Path, help="MinGW-w64 copyright and license text")
    parser.add_argument("--target-dir", type=Path, default=Path("target"))
    parser.add_argument("--out", type=Path, default=Path("target/dist"))
    parser.add_argument("--rewind-demo", action="store_true",
                        help="include a generated five-minute synthetic trace in each binary archive")
    package(parser.parse_args())
