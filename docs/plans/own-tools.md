# Own tools plan: first tool and cross-platform Blood builds

## 1. First tool: start with Memory in Blood, not Files

**Recommendation:** Start with **Memory** (`@modelcontextprotocol/server-memory`) in Blood. Do not build a Blood Files stand-in for `@modelcontextprotocol/server-filesystem` first.

### Why Files is not the right first Blood tool

Brisk already ships native Rust workspace commands inside `brisk` (`ls`, `find`, `du`, `grep`, `read`, `stat`, `count`, `hash`, `diff`, `edit`, `write`) with zero extra process overhead and containment rules already implemented and tested in `src/workspace.rs` and `src/change.rs` (component-by-component traversal, `FILE_ATTRIBUTE_REPARSE_POINT` / `FILE_FLAG_OPEN_REPARSE_POINT` on Windows, `O_NOFOLLOW | O_NONBLOCK` on Unix, `GetFinalPathNameByHandleW` + `same_file` verification, Windows reserved-name and `:` alternate-data-stream rejection, and atomic `ReplaceFileW` staging).

A stand-in for `@modelcontextprotocol/server-filesystem` (18 tools) would add three things Brisk's native commands do not cover today:

1. Exact official tool names and schemas for clients migrating directly from `@modelcontextprotocol/server-filesystem` (`read_file`, `read_text_file`, `read_media_file`, `read_multiple_files`, `write_file`, `append_file`, `edit_file`, `create_directory`, `list_directory`, `list_directory_with_sizes`, `directory_tree`, `move_file`, `copy_file`, `delete_file`, `delete_directory`, `search_files`, `get_file_info`, `list_allowed_directories`).
2. Multiple allowed root directories in one server (`list_allowed_directories`), instead of Brisk's single `--root`.
3. Operations Brisk's native commands omit: `read_media_file`, `read_multiple_files`, `append_file`, `create_directory`, `move_file`, `copy_file`, `delete_file`, `delete_directory`, `directory_tree`, and `list_directory_with_sizes`.

Building that in Blood first has a poor risk-to-value ratio:

- **High security surface on a pre-alpha compiler:** Blood 0.0.23 is pre-alpha with experimental Windows support. Its `std.sys.Fs` provides `stat` (`lstat`), `resolve`, and `OpenHow.*NoFollow` (`O_NOFOLLOW` on Unix; `FILE_FLAG_OPEN_REPARSE_POINT` on Windows), which guard the final path component, but it does not provide handle-relative directory walks or Windows junction, alternate-data-stream, and reserved-device-name hardening out of the box. Re-implementing `src/workspace.rs` in pre-alpha Blood invites subtle bypasses; delegating the hard containment layer back to Rust leaves little reason to split the tool into Blood.
- **Low net-new value:** Coding agents already have built-in file tools and Brisk's own native Rust file commands.
- **Memory note:** The memory saving comes from removing Node and Python, not from choosing Blood over Rust. In the Windows 3-tool benchmark, Rust used less private memory than Blood in every run (0.7 MiB waiting vs 2.2 MiB for Blood; official server: 70.6 MiB plain `node`, 152 MiB via `npx`).

### Why Memory should be first

- **Net-new capability:** Brisk has no knowledge-graph memory tool today. Replacing `@modelcontextprotocol/server-memory` (114.6 MiB median private memory waiting via `npx`) adds a new capability without duplicating native Rust commands.
- **Small, well-scoped surface:** 9 tools (`create_entities`, `create_relations`, `add_observations`, `delete_entities`, `delete_observations`, `delete_relations`, `read_graph`, `search_nodes`, `open_nodes`) backed by one JSONL file (`MEMORY_FILE_PATH`).
- **Minimal filesystem security risk:** One configured file path validated at startup—no user-supplied path traversal, recursive directory deletion, or cross-directory moves. It cleanly proves Blood's `mcp` + `mcp.stdio` packages, upstream MIT license notices (`anomalyco/blood`), Brisk's `blood/` launch integration, and multi-platform builds end-to-end before taking on more complex tools.

### What to do about Files later

If drop-in `@modelcontextprotocol/server-filesystem` compatibility or the missing file operations (`create_directory`, `move_file`, `copy_file`, `delete_file`, `delete_directory`, `append_file`) are needed later, either add the missing commands directly to Brisk's Rust core (sharing `src/workspace.rs` with zero extra process) or ship a small Rust compatibility binary that reuses `src/workspace.rs`.

---

## 2. Building Blood programs for Linux and macOS

**Recommendation:** Use **free GitHub Actions runners** on this public repository (`ubuntu-24.04` for Linux x86-64 and `macos-15` for Apple Silicon macOS arm64), fetching a version-pinned `anomalyco/blood` release archive verified against its SHA-256 digest. Keep an Apple Silicon Mac as an optional local check/fallback for macOS builds, and keep Windows x64 builds local (with optional CI parity on `windows-latest` later).

### Why cross-compiling from Windows x64 does not work

Tested locally with a minimal hello-world Blood program (`std.sys.Stdio.write_out("hello from blood\n")`) using Blood `0.0.23` (`#5451f8f8`) and Clang `23.1.7` (`BLOOD_CC` set):

| Target | Command | Result |
| --- | --- | --- |
| Windows x64 (native) | `blood build --release -o hello.exe` | **Passed** (`100,352` bytes). Running `hello.exe` exited `0` and printed `hello from blood`. |
| Linux x86-64 glibc | `blood build --release --target x86_64-unknown-linux-gnu -o hello-linux-gnu` | **Failed** (exit `1`): `error: native link failed` / `clang: error: unable to execute command: program not executable` (no Linux linker or glibc sysroot). |
| Linux x86-64 musl | `blood build --release --target x86_64-unknown-linux-musl -o hello-linux-musl` | **Failed** (exit `1`): `missing musl CRT or static libc for x86_64-unknown-linux-musl: install musl-dev (Debian/Ubuntu) or set BLOOD_MUSL_SYSROOT...` |
| macOS arm64 | `blood build --release --target aarch64-apple-darwin -o hello-macos-arm64` | **Failed** (exit `1`): `error: native link failed` / `clang: error: unable to execute command: program not executable` (no Apple SDK, Darwin linker, or `codesign`). |

Upstream `anomalyco/blood` (`docs/targets.md` and `tools/build-macos-tarball.sh`) confirms this: macOS arm64 builds require macOS with Xcode Command Line Tools (`clang`, `strip`, `codesign`, `otool`, macOS 15.0 deployment floor), and Linux builds require Linux Clang/lld plus glibc or a musl sysroot. Because the Linux server allows no builds, native CI runners are the cleanest source for Linux and macOS binaries.

### GitHub Actions build path

- **Cost and availability:** This repository is public (`visibility: public`), so GitHub-hosted `ubuntu-24.04` and `macos-15` runners are free.
- **Pinned upstream toolchains:** `anomalyco/blood` publishes prebuilt archives and `SHA256SUMS.txt` for `linux-x86_64`, `linux-arm64`, `macos-arm64`, and `windows-x86_64`. Release `v0.0.23` (matching the local Windows compiler) is pinned by SHA-256 in `.github/workflows/blood-hello.yml`. (Note: `v0.0.26` is also published if we decide to upgrade and re-pin across all platforms.)
- **Linux (`ubuntu-24.04`):** Install `clang`, `lld`, `musl-dev`, `binutils`, and `file`. Build and run a native glibc binary (recording `readelf -V` `GLIBC_*` requirements, since `ubuntu-24.04` has glibc 2.39 while `docs/blood.md` documents glibc 2.34+ for bundled tools) and also test `--target x86_64-unknown-linux-musl` so we know whether static musl eliminates the glibc floor. Release builds for older x86-64 CPUs should also check `BLOOD_CPU=generic` / baseline flags and `-Wl,-z,nopack-relative-relocs` as upstream does.
- **macOS (`macos-15`):** Apple Silicon runner with Xcode Command Line Tools preinstalled. Build natively with `blood build --release`, run `strip -x`, ad-hoc sign with `codesign --force --sign -`, verify with `codesign --verify --strict` and `otool -L` (expecting only `libSystem`), and run the binary on the runner.

A self-contained proof workflow is included on this branch at `.github/workflows/blood-hello.yml`. It builds and runs the same hello-world Blood program on `ubuntu-24.04` and `macos-15` once pushed with owner approval.

### Proven vs still unproven

**Proven now:**
- Hello-world Blood program checks (`blood check`), builds (`blood build --release`, `100,352` bytes), and runs (`hello from blood`, exit `0`) natively on Windows x64 with Blood `0.0.23` and Clang `23.1.7`.
- Cross-linking `x86_64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, and `aarch64-apple-darwin` from Windows x64 fails at the native link step with the exact errors above.
- This repository is public, and `anomalyco/blood` `v0.0.23` publishes `linux-x86_64`, `linux-arm64`, `macos-arm64`, and `windows-x86_64` archives with verified `SHA256SUMS.txt` digests.

**Still unproven (requires owner approval to push the branch or run on a Mac):**
- Running `.github/workflows/blood-hello.yml` live on GitHub's `ubuntu-24.04` and `macos-15` runners (not pushed per task limits).
- Whether Blood `0.0.23` `--target x86_64-unknown-linux-musl` links and runs cleanly with Ubuntu 24.04's `musl-dev`, and what minimum `GLIBC_*` version a native `ubuntu-24.04` build requires.
- Running the compiled Linux x86-64 and macOS arm64 hello-world binaries on real Linux and Apple Silicon macOS systems (including verifying `otool -L` links only `libSystem`).
- Building a Blood program that links `mcp` and `mcp.stdio` (not just `std.sys.Stdio`) on Linux and macOS with Blood `0.0.23`.
