# Own tools plan: first tool and cross-platform Blood builds

## 1. First tool: start with Memory in Blood, not Files

**Decision:** Build **Memory** (`@modelcontextprotocol/server-memory` 2.2.4) in Blood first, as `bloody-tools-memory` under `tools/memory/`.

### Why Memory first instead of Files

- Bloody Tools already ships native Rust workspace commands (`ls`, `find`, `du`, `grep`, `read`, `stat`, `count`, `hash`, `diff`, `edit`, `write`) inside `bloody-tools` with zero extra process overhead and tested containment in `src/workspace.rs` and `src/change.rs`.
- A drop-in `@modelcontextprotocol/server-filesystem` (18 tools) would duplicate most of that work while pushing a large path-containment surface (multi-root access, symlinks, Windows junctions, alternate data streams, reserved names, TOCTOU swaps) onto pre-alpha Blood `0.0.23`. In the Windows 3-tool benchmark, Rust used less private memory than Blood in every run (`0.7 MiB` vs `2.2 MiB` waiting; official server: `70.6 MiB` plain `node`, `152 MiB` via `npx`). The memory saving comes from removing Node and Python, not from choosing Blood over Rust.
- **Memory** adds a capability Bloody Tools lacks today, replaces a `114.6 MiB` (`npx`) Node server, and covers 9 tools over one configured JSONL file (`MEMORY_FILE_PATH`).
- **Data safety is the first requirement:** `bloody-tools-memory` must preserve unreadable lines, unknown record types, extra fields, and exact bytes (never replacing invalid UTF-8); save via exclusive temp file + flush + rename (retrying rename briefly on Windows and preserving permission bits on Linux/macOS while refusing read-only targets); and implement the official `<file>.lock` / `<file>.lock.break` protocol (real PID liveness checks, 30-second staleness) so Blood and official Node processes can safely share one memory file. Prove the lock standalone against the official `withFileLock` before writing tool code.

## 2. Building Blood programs for Linux and macOS (Blood 0.0.23)

Stay pinned on **Blood 0.0.23** (no GitHub Actions workflow needed):

- **Windows x64:** Native `blood build --release` with Blood `0.0.23` and Clang (`BLOOD_CC`).
- **Linux x86-64 (static musl from Windows x64):** Works directly from Windows x64 using Blood `0.0.23`, Clang, `rust-lld.exe` placed on `PATH` as `ld.lld.exe`, and `BLOOD_MUSL_SYSROOT` populated with Rust's `x86_64-unknown-linux-musl` `self-contained` CRT/libc files (`crt1.o`, `crti.o`, `crtn.o`, `crtbegin.o`, `crtbeginT.o`, `libc.a`, etc.) plus empty `!<arch>\n` stubs for `libm.a`, `libgcc.a`, `libgcc_eh.a`, `libpthread.a`, `libdl.a`, `librt.a`, and `libutil.a`. Without `libm.a`, Blood reports a misleading missing-CRT error. Set `BLOOD_CPU=generic` for baseline x86-64 compatibility and build with `blood build --release --target x86_64-unknown-linux-musl -o OUT`.
- **macOS arm64:** Built natively on Apple Silicon macOS with Xcode Command Line Tools (`blood pkg fetch` before the first build when packages like `mcp` are used, then `blood check`, `blood build --release`, `strip -x`, `codesign --force --sign -`, `codesign --verify --strict`; minimum macOS 15.0, links only `libSystem`).

Published `anomalyco/blood` `v0.0.23` archive SHA-256 digests (`SHA256SUMS.txt`):

- `blood-0.0.23-linux-x86_64.tar.gz`: `22bc7b4896607dfc0d69dab91db54416b94367b81646e77d12054f682866ec9a`
- `blood-0.0.23-macos-arm64.tar.gz`: `f211878a859e2c230a952092a10b07979783afc18d68ab321f4ea927c3e34355`
- `blood-0.0.23-windows-x86_64.zip`: `5db3eb5c56217271f373b0000e5e6f8943a2eb22bf043af9d9da8aa95a2869dc`
