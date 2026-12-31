# Build and verify Bloody Tools

Use Rust 1.100 or newer and Git for the integration tests. The release was built with Rust 1.100.1. Windows uses the stable `ChildExt::main_thread_handle` API to put children in a cleanup job before they run.

## Build a native release

From the source directory, run the following commands with at most two workers.

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets -j 2
cargo clippy --locked --all-targets -j 2 -- -D warnings
cargo test --locked -j 2 --example prepare_node -- --test-threads=2
cargo test --locked -j 2 -- --test-threads=2
cargo build --locked --release -j 2
```

The output is `target/release/bloody-tools` or `target/release/bloody-tools.exe`. The repository sets two build jobs and two test threads. On x64 MSVC, the project links the C runtime statically. A Windows release still uses Windows system DLLs.

Builders can run a single target, such as `cargo test --test workspace --locked -j 2 -- --test-threads=2`. The parent runs the combined suite. The backend tests use a synthetic stdio peer and a temporary directory. They do not need live specialists.

For the integration tests that expect a standalone binary, copy just the packaged executable to a directory without a `blood` folder. Set `BLOODY_TOOLS_TEST_BIN` to that copy's absolute path. Use the smoke test below for the complete archive. Keep the binary and the test host on the same operating system and architecture. The suite creates isolated files and a temporary Git repository.

## Build the Blood programs

Use Blood 0.0.23, a compatible Clang installation and Python 3.11 or newer. Use a trusted local Git checkout or bare mirror of [anomalyco/blood at v0.0.23](https://github.com/anomalyco/blood/tree/f3fc22cb0beab5bef698feaf274a7d472deb61af) for `--source`. The helper reads the pinned `bfzf` and `pkg/fuzzy` source files directly from Git. It leaves the source checkout untouched.

The source repository pins dependencies in `tools/package.lock`. If they are missing from the local Blood cache, run `blood pkg fetch` in `tools` with the pinned compiler first. The build helper checks the dependencies offline, selects the generic CPU target and caps workers at two.

From the Bloody Tools root on Windows x64, use your compiler and source paths.

```powershell
$env:BLOOD_CC = "$HOME/.llvm/bin/clang.exe"
py -3.11 -B scripts/build_blood.py windows-x64 --compiler "$HOME/.blood/bin/blood.exe" --source C:/src/blood --out target/own-tools
```

On Linux x86-64, run the following command. On an Apple Silicon Mac, substitute `macos-arm64` for `linux-x86_64`. Use the native build toolchain for the target.

```sh
python3 -B scripts/build_blood.py linux-x86_64 --compiler "$HOME/.blood/bin/blood" --source /src/blood --out target/own-tools
```

Choose a new output folder for each build. It contains `bfzf`, `bloody-tools-yaml`, `bloody-tools-markdown`, `bloody-tools-memory`, `bloody-tools-thinking`, `bloody-tools-time` and `SHA256SUMS`. The [packager](#assemble-and-test-a-release) combines these with the original data utilities and Blood Browser.

For the native reader tests, run the following in `tools` with the pinned compiler and a separate store under `target`. Use the same commands with `markdown` in place of `yaml`.

```sh
export BLOOD_JOBS=2 BLOOD_THREADS=2
blood test yaml --db ../target/blood-check --list
blood test yaml --db ../target/blood-check --engine native
blood check yaml --db ../target/blood-check
blood lint yaml --db ../target/blood-check
```

## Check bundled Memory, Sequential Thinking, and Time tools

On a fresh clone without built Blood MCP programs in `target/`, `cargo test --locked -j 2 --test setup -- --test-threads=2` prints a `SKIPPED:` line for the bundled setup tests and passes the rest of the suite.

To run the bundled setup tests (including real end-to-end persistence, idle close, and the 20-second lock-wait test), build `bloody-tools-memory`, `bloody-tools-thinking`, `bloody-tools-time`, and `bloody-tools-memory-lock-test` into `target/` (or another directory) and set `BLOODY_TOOLS_OWN_TOOLS_DIR` to that directory's absolute path. When `BLOODY_TOOLS_OWN_TOOLS_DIR` is set, the suite fails if any of those four binaries is missing (including `bloody-tools-memory-lock-test` for the lock-wait test) so a verification run cannot skip by accident.

```sh
BLOODY_TOOLS_OWN_TOOLS_DIR=/absolute/path/to/target cargo test --locked -j 2 --test setup -- --test-threads=2
```

## Check real Blood data utilities

Set `BLOODY_TOOLS_TEST_BLOOD` to the absolute path of the extracted archive's `blood` directory. It must contain all seven [data programs](blood.md). The optional test checks synthetic data through the CLI and both MCP modes.

```sh
cargo test --locked -j 2 --test sessions real_blood_data_tools -- --ignored --test-threads=2
```

For the optional Node profiles, see [Prepare faster Gateway and Warden launches](prepare.md). The build helper lives in the source package.

## Check a real Blood Browser

The default tests simulate the renderer to check errors, timeouts, and process cleanup. To exercise a [verified Blood Browser](browser.md), set `BLOODY_TOOLS_TEST_BROWSER` to its absolute executable path. Run the optional test with the following command.

```sh
cargo test --locked -j 2 --test sessions real_blood_browser -- --ignored --test-threads=2
```

This test uses synthetic inline HTML. It checks JavaScript, a page with scripts disabled, compact and full MCP screenshots, and a switch back to native search.

## Build static Linux binaries

Use the matching Rust standard library for each target. With the musl targets available, a shell with Rust's bundled linker can run these commands.

```sh
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --release --locked -j 2 --target x86_64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --release --locked -j 2 --target aarch64-unknown-linux-musl
```

Use `target/TARGET/release/bloody-tools` for the chosen target. Run the tests on matching Linux hardware or in an isolated guest. Cross-compilation alone does not check file behavior, process cleanup, or Git.

## Match the packaged release

The portable releases use explicit target triples. They remap Cargo registry source paths to `/cargo/registry/src` so compiled diagnostics omit the build account's home path. Windows also uses the MSVC linker's reproducible-build option. For a default Cargo home without spaces, these PowerShell commands reproduce the release settings in the current shell.

```powershell
$registry = Join-Path $env:USERPROFILE '.cargo\registry\src'
$map = "--remap-path-prefix=$registry=/cargo/registry/src"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static -C link-arg=/Brepro $map"
cargo build --locked --release -j 2 --target x86_64-pc-windows-msvc --bin bloody-tools
```

For Linux cross-builds on this host, the equivalent variables are `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS` and `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS`. Set each to `$map` with the appropriate target standard library available. The build used Rust's bundled `rust-lld` linker. If using a separate local sysroot, include `--sysroot=PATH` in the corresponding flags.

Two builds of the Windows executable from different extraction paths on the test PC produced identical SHA-256 digests with these settings. Compiler, linker, target or dependency changes can produce a different digest. Archive timestamps and compression can also vary.

## Assemble and test a release

For publication, follow [Sign and verify native packages](signing.md) after preparing the inputs below. Apple Silicon releases require Developer ID signatures and notarization for all twelve programs. Release assembly rejects a missing or unsigned Mac receipt. Keep each native output in its own directory.

Use Python 3.11 or later. Run these commands from the source root. Put the [0.4.0 core, data and browser archives](downloads.md#bloody-tools-040) for your system and their original `SHA256SUMS` in `inputs`. The packaging script verifies each archive before reading it. It uses [THIRD-PARTY.txt](../THIRD-PARTY.txt) from this checkout and the Rust standard library notices in `licenses/` from the old core.

Before publishing, compare the dependency names and versions in `cargo tree --locked --target TARGET --edges normal,build` with the notices for each target. Verify that the decompressed `licenses/rust-std.html.gz` matches `share/doc/rust/COPYRIGHT-library.html` under `rustc --print sysroot`. Run `python3 -B scripts/test_package.py` to check the archive contents and permissions.

Build for the explicit target so the executable lands in `target/TARGET/release`. For Linux, use the static musl command above. For Mac, run this on Apple Silicon.

```sh
cargo build --release --locked -j 2 --target aarch64-apple-darwin --bin bloody-tools
```

Pass the [Blood build output](#build-the-blood-programs) with `--own-tools DIR`. One system can use a flat folder. For multiple systems, put each build under its system name and make a top-level `SHA256SUMS` with system-relative names such as `windows-x64/bfzf.exe` and `linux-x86_64/bloody-tools-yaml`. Only `--verify-only` can omit `--own-tools` to check just the 0.4.0 inputs.

On Windows, use the MSVC build above. Replace `py -3.11` with your Python 3.11 interpreter if needed.

```powershell
py -3.11 scripts/package.py inputs windows-x64 --own-tools target/own-tools
py -3.11 scripts/smoke.py dist/0.8.0/bloody-tools-0.8.0-windows-x64.zip
```

On Linux, run these commands.

```sh
python3 scripts/package.py inputs linux-x86_64 --own-tools target/own-tools
python3 scripts/smoke.py dist/0.8.0/bloody-tools-0.8.0-linux-x86_64.tar.gz
```

On a Mac, use the [Apple Silicon signing and smoke commands](signing.md#apple-silicon). Verify the notarization tickets before assembling the release.

Each packaging run writes a checksum list for the systems named in that invocation. To assemble one directory, collect the three builds under their respective targets and pass `windows-x64 linux-x86_64 macos-arm64` together. Use `--verify-only` to check inputs before building. The packager compares every file in the finished archive with the source bytes.

Use only a trusted build. The smoke test serves the release on localhost and runs the README command in a temporary home. It checks downloads, repeat installs, the printed commands, browser consent, MCP access to a second project, and process exit. It registers Bloody Tools in temporary settings for each installed client. Choose one with `--client claude` or `--client codex`. Without either client it skips registration. No model request or login is needed.

The output directory includes both installers and their checksums. Use a fresh directory for each build. To try a local build, unpack the archive and run the executable directly. For a local install from disk, run `.\install.ps1 -Source .\dist\0.8.0` where scripts are allowed or `sh install.sh dist/0.8.0`. Supplying the directory keeps the installer offline. Both installers reuse a complete installation of the same version and leave earlier versions alone.

## Check a package

Compare the archive SHA-256 with the matching entry in `SHA256SUMS`. On Linux, use `sha256sum ARCHIVE`. On Windows, use `Get-FileHash -Algorithm SHA256 -LiteralPath ARCHIVE`. For integrity against tampering, obtain the reference digest through a trusted channel.

Extract the archive into an empty private directory. Run `./bloody-tools --version`, `./bloody-tools grep timeout examples/events.jsonl`, and `./bloody-tools rpc < examples/requests.jsonl`. On PowerShell use `Get-Content -Encoding UTF8 examples/requests.jsonl | .\bloody-tools.exe rpc`. The third response contains `queue timeout`.

Only the executable is required for the native commands. Git and optional backend tools have separate requirements. See [performance and reproduction](performance.md) for the benchmark procedure.
