# Building RustyMon

## Native build

Use Rust 1.89 or newer and run the following from the project root. This builds for your current Linux or Windows host.

```sh
cargo test --locked
cargo build --release --locked
```

The executable is `target/release/rustymon` or `target\release\rustymon.exe`. The MSVC toolchain needs Visual Studio C++ build tools and the Windows SDK. A release build uses thin LTO, one code generation unit and stripped symbols. RustyMon needs no configuration file or helper service.

## Cross-build the published targets

The following commands assume an x86-64 Linux Rust host with rustup, a C linker, MinGW-w64 for x86-64 and Rust documentation installed. The ARM64 build uses Rust's bundled linker. Use an appropriate cross-linker if your distribution packages that tool separately.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnu
rustup component add rust-docs rustfmt clippy
cargo fetch --locked
cargo build --locked --release --target x86_64-unknown-linux-musl
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"
cargo build --locked --release --target aarch64-unknown-linux-musl
cargo build --locked --release --target x86_64-pc-windows-gnu
```

## Verification

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --target x86_64-unknown-linux-musl
python3 tools/smoke_tui.py target/x86_64-unknown-linux-musl/release/rustymon
NO_COLOR=1 python3 tools/smoke_tui.py target/x86_64-unknown-linux-musl/release/rustymon
cargo clippy --locked --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

For native Windows tests, run `cargo test --locked` from a Windows checkout. The following optional checks run on a Linux host with Wine, QEMU user emulation and the MSVC Rust target installed. Substitute the name of the local Wine executable.

```sh
rustup target add x86_64-pc-windows-msvc
cargo check --locked --all-targets --target x86_64-pc-windows-msvc
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine64-stable cargo test --locked --target x86_64-pc-windows-gnu -- --test-threads=1
qemu-aarch64 target/aarch64-unknown-linux-musl/release/rustymon --once --json --limit 3
```

On Linux, the PTY test sends real key presses, resizes the terminal and checks watch, review, spike, recording and replay paths. It also checks cleanup on quit, Ctrl+C, SIGTERM and terminal disconnection. See [performance.md](performance.md) for measurement instructions.

## Recreate the screenshot session

The [demo generator](https://github.com/C15C01337/rustymon/blob/v0.2.0/tools/demo.py) writes simulated process, thread, CPU and rule data. Run `python3 tools/demo.py` to regenerate `examples/demo.jsonl`. The screenshots use a UTF-8 xterm with direct color, DejaVu Sans Mono at 12 points and a 146×34 cell window.

```sh
target/release/rustymon --replay examples/demo.jsonl
```

At 09:40:22 UTC in the replay, CPU 6 rises from 20% to 89%. Press **Space** to pause and **←** or **→** to select sample 45. Press **5** and select CPU 2 for the Cores view, **4** for Review and **Enter** for the lineage panel. Press **1**, **Home** and **T** to inspect the threads of PID 4412.

## Package a release

Run from a clean Git checkout after building all three targets at the same commit. The packager uses Python 3.11+, Git, Cargo's offline dependency metadata and the installed Rust documentation. Supply the copyright and license notices for the musl and MinGW-w64 versions you distribute. On Debian-family systems they can be found in the corresponding packages' `usr/share/doc` directories.

```sh
python3 tools/package.py \
  --musl-notice /usr/share/doc/musl/copyright \
  --mingw-notice /usr/share/doc/mingw-w64-x86-64-dev/copyright
(cd target/dist && sha256sum -c rustymon-0.2.0-SHA256SUMS.txt)
```

The script creates two Linux tarballs, a Windows ZIP, a ZIP of tracked sources and a SHA-256 manifest under `target/dist/`. It normalizes entry timestamps and checks archive contents after writing. Binary packages include the license, notices, screenshots, guides, demo and example policy.

Verify the trusted packages on x86-64 Linux with Python 3.12+, QEMU user emulation and Wine. The checker runs all three binaries, compares the demo outputs, replays each live capture on Linux, tests the packaged terminal and builds the extracted source using a separate Cargo target directory.

```sh
python3 tools/verify_release.py --wine wine64-stable
```

The [distribution branch](https://github.com/C15C01337/rustymon/tree/dist) holds the verified archives, keeping compiled executables out of the source branch.
