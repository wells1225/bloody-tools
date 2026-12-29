# Build and verify Brisk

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

The output is `target/release/brisk` or `target/release/brisk.exe`. The repository sets two build jobs and two test threads. On x64 MSVC, the project links the C runtime statically. A Windows release still uses Windows system DLLs.

Builders can run a single target, such as `cargo test --test workspace --locked -j 2 -- --test-threads=2`. The parent runs the combined suite. The backend tests use a synthetic stdio peer and a temporary directory. They do not need live specialists.

For the integration tests that expect a standalone binary, copy just the packaged executable to a directory without a `blood` folder. Set `BRISK_TEST_BIN` to that copy's absolute path. Use the smoke test below for the complete archive. Keep the binary and the test host on the same operating system and architecture. The suite creates isolated files and a temporary Git repository.

## Check bundled Memory, Sequential Thinking, and Time tools

On a fresh clone without built Blood MCP programs in `target/`, `cargo test --locked -j 2 --test setup -- --test-threads=2` prints a `SKIPPED:` line for the bundled setup tests and passes the rest of the suite.

To run the bundled setup tests (including real end-to-end persistence, idle close, and the 20-second lock-wait test), build `brisk-memory`, `brisk-thinking`, `brisk-time`, and `brisk-memory-lock-test` into `target/` (or another directory) and set `BRISK_OWN_TOOLS_DIR` to that directory's absolute path. When `BRISK_OWN_TOOLS_DIR` is set, the suite fails if any of those four binaries is missing (including `brisk-memory-lock-test` for the lock-wait test) so a verification run cannot skip by accident.

```sh
BRISK_OWN_TOOLS_DIR=/absolute/path/to/target cargo test --locked -j 2 --test setup -- --test-threads=2
```

## Check real Blood data utilities

Set `BRISK_TEST_BLOOD` to the absolute directory of the four [verified programs](blood.md). The optional test checks synthetic data through the CLI and both MCP modes.

```sh
cargo test --locked -j 2 --test sessions real_blood_data_tools -- --ignored --test-threads=2
```

For the optional Node profiles, see [Prepare faster Gateway and Warden launches](prepare.md). The build helper lives in the source package.

## Check a real Blood Browser

The default tests simulate the renderer to check errors, timeouts, and process cleanup. To exercise a [verified Blood Browser](browser.md), set `BRISK_TEST_BROWSER` to its absolute executable path. Run the optional test with the following command.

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

Use `target/TARGET/release/brisk` for the chosen target. Run the tests on matching Linux hardware or in an isolated guest. Cross-compilation alone does not check file behavior, process cleanup, or Git.

## Match the packaged release

The portable releases use explicit target triples. They remap Cargo registry source paths to `/cargo/registry/src` so compiled diagnostics omit the build account's home path. Windows also uses the MSVC linker's reproducible-build option. For a default Cargo home without spaces, these PowerShell commands reproduce the release settings in the current shell.

```powershell
$registry = Join-Path $env:USERPROFILE '.cargo\registry\src'
$map = "--remap-path-prefix=$registry=/cargo/registry/src"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static -C link-arg=/Brepro $map"
cargo build --locked --release -j 2 --target x86_64-pc-windows-msvc --bin brisk
```

For Linux cross-builds on this host, the equivalent variables are `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS` and `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS`. Set each to `$map` with the appropriate target standard library available. The build used Rust's bundled `rust-lld` linker. If using a separate local sysroot, include `--sysroot=PATH` in the corresponding flags.

Two builds of the Windows executable from different extraction paths on the test PC produced identical SHA-256 digests with these settings. Compiler, linker, target or dependency changes can produce a different digest. Archive timestamps and compression can also vary.

## Assemble and test a release

Use Python 3.11 or later. Run these commands from the source root. Put the trusted 0.4.0 core, data and browser archives for your system and their original `SHA256SUMS` in `inputs`. The packaging script verifies all three before reading them. It takes the dependency notices from the old core because the dependencies and Rust version are unchanged. Recheck those notices when either changes.

Build for the explicit target so the executable lands in `target/TARGET/release`. For Linux, use the static musl command above. For Mac, run this on Apple Silicon.

```sh
cargo build --release --locked -j 2 --target aarch64-apple-darwin --bin brisk
```

Put the built `brisk-memory`, `brisk-thinking`, and `brisk-time` binaries and their `SHA256SUMS` in `own-tools`. Use `<system>/<program>` (for example `windows-x64/brisk-memory.exe`, `linux-x86_64/brisk-memory`, `macos-arm64/brisk-memory`) whenever packaging for more than one system; a flat folder (`<program>` + `SHA256SUMS`) is accepted only when packaging for a single system. `--own-tools DIR` is required for building archives (`--verify-only` may omit it to check only the 0.4.0 inputs).

On Windows, use the MSVC build above. Replace `py -3.11` with your Python 3.11 interpreter if needed.

```powershell
py -3.11 scripts/package.py inputs windows-x64 --own-tools own-tools
py -3.11 scripts/smoke.py dist/0.5.0/brisk-0.5.0-windows-x64.zip
```

On Linux, run these commands.

```sh
python3 scripts/package.py inputs linux-x86_64 --own-tools own-tools
python3 scripts/smoke.py dist/0.5.0/brisk-0.5.0-linux-x86_64.tar.gz
```

On a Mac, run these commands.

```sh
python3 scripts/package.py inputs macos-arm64 --own-tools own-tools
python3 scripts/smoke.py dist/0.5.0/brisk-0.5.0-macos-arm64.tar.gz
```

Each packaging run writes a checksum list for the systems named in that invocation. To assemble one directory, collect the three builds under their respective targets and pass `windows-x64 linux-x86_64 macos-arm64` together. Use `--verify-only` to check inputs before building. The packager compares every file in the finished archive with the source bytes.

Use only a trusted build. The smoke test serves the release on localhost and runs the README command in a temporary home. It checks downloads, repeat installs, the printed commands, browser consent, MCP access to a second project, and process exit. It registers Brisk in temporary settings for each installed client. Choose one with `--client claude` or `--client codex`. Without either client it skips registration. No model request or login is needed.

The output directory includes both installers and their checksums. Use a fresh directory for each release. For a local install from disk, run `.\install.ps1 -Source .\dist\0.5.0` where scripts are allowed or `sh install.sh dist/0.5.0`. Both reuse a complete installation and leave incomplete folders alone.

## Check a package

Compare the archive SHA-256 with the matching entry in `SHA256SUMS`. On Linux, use `sha256sum ARCHIVE`. On Windows, use `Get-FileHash -Algorithm SHA256 -LiteralPath ARCHIVE`. For integrity against tampering, obtain the reference digest through a trusted channel.

Extract the archive into an empty private directory. Run `./brisk --version`, `./brisk grep timeout examples/events.jsonl`, and `./brisk rpc < examples/requests.jsonl`. On PowerShell use `Get-Content -Encoding UTF8 examples/requests.jsonl | .\brisk.exe rpc`. The third response contains `queue timeout`.

Only the executable is required for the native commands. Git and optional backend tools have separate requirements. See [performance and reproduction](performance.md) for the benchmark procedure.
