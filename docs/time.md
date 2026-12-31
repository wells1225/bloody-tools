# Bloody Tools Time (`bloody-tools-time`)

`bloody-tools-time` is a small, standalone MCP server built for Bloody Tools in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It is a drop-in stdio stand-in for `mcp-server-time` 2026.12.25 (by the Model Context Protocol project) with the entire IANA time zone database compiled into read-only program data, so it needs no Python runtime or third-party packages and returns the same answers on Windows, Linux, and macOS.

## What it does

It exposes the three read-only tools from `mcp-server-time` 2026.12.25 with the same names, descriptions, input and output JSON Schemas, annotations, compact JSON replies, and `structuredContent`:

- `get_current_time`: current wall time, ISO 8601 timestamp (whole seconds), day of week, and summer-time flag (`is_dst`) for any of the 598 IANA time zones (defaulting to the detected or configured local time zone).
- `convert_time`: converts a 24-hour time (`HH:MM`, `HH:MM:SS`, or `HH:MM:SS.ffffff` with 1 to 6 fractional digits, including short `strptime` forms such as `9:5`) on a given `YYYY-MM-DD` date (or today in the source zone when omitted or `null`) across years `1` to `9999`. Refuses skipped spring-forward times, reports both occurrences (`later_occurrence`) on ambiguous fall-back times, preserves historical offsets with seconds (such as pre-1900 LMT), matches `iso_timestamp` precision and `time_difference` formatting, and implements the official negative-DST `is_dst` rule (Ireland, Morocco Ramadan, Windhoek, Vilnius 1998, Pyongyang 2018).
- `get_time_ago`: subtracts whole non-negative `days_ago`, `hours_ago`, `minutes_ago`, and `seconds_ago` from the current UTC instant (not the local wall clock), with strict integer validation and overflow protection before year 1.

## How to turn it on

Run `bloody-tools setup` in a terminal:

- **If you do not have a Time server yet:** choose **Time (included with Bloody Tools, no Python needed)** from the numbered list, select the tools you want (`get_current_time`, `convert_time`, `get_time_ago`), and confirm with `y`.
- **If you already use `uvx mcp-server-time` or `python -m mcp_server_time` (also `python3` or `py`):** select your existing entry and answer `y` when setup asks `Use Bloody Tools' own Time for this? It gives the same answers and needs no Python. [y/N]`. Any `--local-timezone NAME` option is passed on unchanged; if `bloody-tools-time` rejects the name, setup keeps the official server instead.
- **In scripts:** pick `time` directly with `bloody-tools setup --pick time=get_current_time,convert_time,get_time_ago`, or pass `--own-tools` to switch an existing official entry.

## How to start and build

Start over stdio:

```sh
bloody-tools-time
bloody-tools-time --local-timezone America/New_York
bloody-tools-time --transport stdio
bloody-tools-time --version
```

When `--local-timezone` is omitted, `bloody-tools-time` checks `TZ` (if it names one of the 598 IANA zones, with optional leading `:`, or on Linux/macOS an existing absolute path into a zoneinfo tree), then the OS local time zone: Windows `GetDynamicTimeZoneInformation` mapped via the embedded Windows-to-IANA list; Linux `/etc/timezone` reconciled with `/etc/localtime` (resolved path first, plain link target second — keeping `/etc/timezone` when both map to the same embedded zone data and trusting `/etc/localtime` when they disagree; when `/etc/localtime` is a plain copy without a name, `/etc/timezone` decides, also when it is stale, matching `tzlocal`); macOS `/etc/localtime` (resolved path first, plain link target second); falling back to `UTC`. It never fails to start because of a host setting. An invalid `--local-timezone` exits non-zero with a single error line on stderr. On Linux, `bloody-tools-time` opens only `/proc/self/environ` once at startup and `/etc/timezone` (plus reading `/etc/localtime` link metadata), with no sockets.

Build shipped binaries with `BLOOD_CPU=generic` and `--release` (from `tools/`):

```sh
BLOOD_CPU=generic BLOOD_JOBS=2 blood build bloody_tools_time.main --release -o ../target/bloody-tools-time.exe
```

Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## Embedded time zone data and how to refresh it

`tools/time/tzdata_gen.blood` is generated directly from pinned PyPI packages and stored as read-only program data (`.rodata`, never copied to the heap at startup):

- **IANA Time Zone Database:** release `2026f` (from PyPI `tzdata` `2026.6`, 598 exact case-sensitive zone names, 345 unique TZif files, 17,085 transitions, 64 unique POSIX TZ footer rules).
- **Windows-to-IANA mapping:** 142 mappings from PyPI `tzlocal` `5.4.5` (`windows_tz.win_tz`, derived from Unicode CLDR `windowsZones.xml`).

To regenerate byte-identically from the pinned packages (in a Python 3.11+ environment with `tzdata==2026.6` and `tzlocal==5.4.5`):

```sh
PYTHONTZPATH="" python3 -X utf8 tools/time/gen_tzdata.py
```

To refresh to a newer `tzdata` or `tzlocal` release, install the new packages into a temporary virtual environment, run `PYTHONTZPATH="" python3 -X utf8 tools/time/gen_tzdata.py --allow-refresh`, update the pinned versions and SHA-256 hashes in `tools/time/gen_tzdata.py` and this document, rebuild, and re-run the test suite in `tools/time/tests/`.

## Differences from `mcp-server-time` 2026.12.25

1. **Server identity:** `initialize` reports `serverInfo` `{ "name": "bloody-tools-time", "version": "0.1.0" }`, and `--version` prints `bloody-tools-time 0.1.0 (compatible with mcp-server-time 2026.12.25)`.
2. **Always uses embedded IANA 2026f data:** `bloody-tools-time` never reads `/usr/share/zoneinfo` or `PYTHONTZPATH`, so summer-time and transition answers are identical across Windows, Linux, and macOS (avoiding macOS `rearguard` differences).
3. **Simpler local time zone detection than `tzlocal`:** Checks `TZ` (exact known IANA name with optional leading `:`, or on Linux/macOS an existing absolute path into a zoneinfo tree), then Windows `GetDynamicTimeZoneInformation` (`TimeZoneKeyName`, then `StandardName`) via the 142-entry `win_tz` table, Linux `/etc/timezone` reconciled with `/etc/localtime` (resolved path first, plain link target second — keeping `/etc/timezone`'s name when both point to the same embedded zone data and using `/etc/localtime` when they disagree; when `/etc/localtime` is a plain copy without a name, `/etc/timezone` decides, also when it is stale, as `tzlocal` does), macOS `/etc/localtime` (resolved path first, plain link target second), and finally `UTC`. Unlike `tzlocal`, it does not read `/etc/sysconfig/clock`, `/var/db/zoneinfo`, `/etc/conf.d/clock`, `timedatectl`, or hash a copied `/etc/localtime` without a zone name (returning `UTC` when neither `/etc/localtime` nor `/etc/timezone` gives a name), ignores unknown zone names rather than failing startup, and follows IANA-named POSIX zones in `TZ` such as `TZ=EST5EDT` (which `tzlocal` ignores in favor of the system zone).
4. **Stdio transport only:** `--transport stdio` (and `--transport=stdio`) is accepted; `--transport streamable-http` and unknown flags exit non-zero with a short message on stderr.
5. **Quiet, non-blocking stderr:** `bloody-tools-time` writes nothing to stderr and starts no writer thread on a healthy piped start (`bloody-tools-time 0.1.0 running on stdio` is printed only when stderr is a terminal). CLI startup errors (such as an invalid `--local-timezone`) go through the shared bounded background stderr writer thread (waiting at most 200 ms before exiting if stderr is full and unread), so an unread stderr pipe never blocks startup or exit while still printing the full error when stderr is read. Per-call tool errors are returned in MCP replies only, not logged to stderr.
6. **Closed stdout exit code:** Any failed write to stdout other than `WouldBlock` ends quietly with exit code `0`.
7. **Inbound message size limit:** Messages over `10 MiB` (`10,485,760` bytes) receive a JSON-RPC `-32600` error and the server continues answering.
8. **Supported MCP protocol versions:** Blood `mcp` 0.0.23 negotiates `2025-06-18`, `2025-11-25`, and `2026-07-28`. Older protocol versions are not supported, and `initialize` advertises `capabilities: { "tools": {} }` without empty `prompts` or `resources` sections.
9. **Unpaired UTF-16 surrogate escapes:** Unpaired `\uD800`..`\uDFFF` escapes in inbound JSON strings are replaced with `U+FFFD` (`\ufffd`) so the request receives an id-matched reply instead of an id-less parse error.
10. **Validation, unknown-tool, and unprintable non-ASCII error wording:** Schema/type validation errors return `isError: true` with concise one-line text instead of Pydantic's multi-line output, and unknown tool names return JSON-RPC `-32602` with `"unknown tool: <name>"` instead of `"Unknown tool: <name>"`. All `server.py` `ToolError` texts match, except that unprintable non-ASCII characters (such as `U+200B`) are printed as they are rather than escaped by Python's Unicode-version-dependent `repr()` table.
11. **`America/Godthab` / `America/Nuuk` `2023-10-28 23:00:00..23:59:59`:** In `tzdata 2026.6`, CPython's `zoneinfo` has a boundary bug at the zone's final transition (`2023-10-29T01:00:00Z`) where `utcoffset(fold=0)` falls through into the POSIX footer for 2023 and fails to round-trip its own `fromutc` output, causing `mcp-server-time` to report that real wall-clock hour as skipped. `bloody-tools-time` converts it cleanly to `2023-10-28T23:xx:xx-02:00` (`2023-10-29T01:xx:xx+00:00`).
12. **ASCII digits in `parse_time`:** `parse_time` accepts ASCII digits `0`–`9` only (not non-ASCII Unicode decimal digits).

## Measured performance (Windows x64)

Measured with `tools/time/tests/test_edge_and_perf.py` at commit `470dfb7`, alternating between `bloody-tools-time.exe` (generic `--release`, `1,109,504` bytes) and `mcp-server-time` 2026.12.25 started directly with the test environment's Python 3.11 (`PYTHONTZPATH=""`). Memory is **private memory** of the whole process tree excluding `conhost.exe` (with parent/child creation-time checking); the memory saving comes from removing Python and its packages.

| Metric | `bloody-tools-time` | Official 2026.12.25 (venv Python 3.11) |
| --- | ---: | ---: |
| Ready (median of 3) | 4.5 ms | 611.2 ms |
| Idle memory (10 s, private) | 2.23 MiB | 57.63 MiB |
| 5,000 calls (total) | 0.09 s | 6.01 s |
| Per-call latency (median / p95) | 0.017 / 0.022 ms | 1.175 / 1.718 ms |
| Private memory after 5,000 calls | 2.24 MiB | 57.84 MiB |

## Measured performance (Linux x86-64)

Measured on Ubuntu x86-64 at commit `3b7e22b` (**private memory**).

| Metric | `bloody-tools-time` | Official 2026.12.25 |
| --- | ---: | ---: |
| Ready | 0.9 ms | 864.0 ms |
| Idle memory (private) | 1.07 MiB | 73.62 MiB |
| After 5,000 calls (private) | 1.21 MiB | 73.82 MiB |
| One call (measured at `3c8cc3c`) | 0.014 ms | 1.277 ms |

## Measured performance (macOS arm64)

Measured on macOS 27.2.1 (arm64) with Python 3.11.17 at commit `3b7e22b` (**resident memory**, not directly comparable to the private-memory tables above).

| Metric | `bloody-tools-time` | Official 2026.12.25 (Python 3.11.17) |
| --- | ---: | ---: |
| Ready | 2.8 ms | 222.9 ms |
| Idle memory (resident) | 2.55 MiB | 71.08 MiB |
| After 5,000 calls (resident) | 2.64 MiB | 71.45 MiB |
| One call (measured at `3c8cc3c`) | 0.012 ms | 0.786 ms |

## Credit and notices

`bloody-tools-time` is made for Bloody Tools and implements the interface and behavior of `mcp-server-time` 2026.12.25 by the Model Context Protocol project (a Series of LF Projects, LLC, MIT License), embeds the public-domain IANA Time Zone Database (`2026f`, via PyPI `tzdata` `2026.6`, wrapper Apache License 2.0), and uses the Windows-to-IANA mapping from `tzlocal` `5.4.5` (MIT License) derived from Unicode CLDR `windowsZones.xml` (Unicode License V3). Full third-party notices — including Anomaly Blood (MIT) and musl libc (MIT, for Linux static builds) — are in `tools/time/NOTICES.txt`.
