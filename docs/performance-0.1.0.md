# Bloody Tools 0.1.0 performance and reproduction

This page records the previous release. See [current results](performance.md) for Bloody Tools 0.2.0.

Reusing a `bloody-tools rpc` process took a median 0.1228 ms per JSON lookup across 4,500 sequential requests. The 95th percentile was 0.2161 ms. The range was 0.0769 to 0.4738 ms. A one-shot CLI command leaves no background process.

## Test conditions

These are native measurements on Windows 11 x64, Ryzen 7 9800X3D. The executable uses the Rust release profile and static MSVC runtime. Linux checks ran in emulated 256 MiB Alpine guests on both architectures. Emulation establishes functionality only. Measure on the target server before budgeting response time or memory.

| Binary | Uncompressed bytes |
| --- | ---: |
| Windows x64 | 1884160 |
| Linux x86-64 musl | 2284784 |
| Linux ARM64 musl | 1879872 |

## Fresh processes

Each sample starts a child, consumes its output, and waits for it to exit. The table shows 45 trials per case after a separate first run. The harness alternates the order. Files and executables can be warm in the OS cache. The first version request took 9.512 ms. The first JSON request took 7.800 ms. Neither measures a cold disk or first boot.

| Checked task | Median ms | Range ms | Highest peak KiB |
| --- | ---: | ---: | ---: |
| Version and exit | 5.285 | 4.719 to 7.175 | 4700 |
| Read one JSON field | 5.642 | 4.981 to 7.017 | 5056 |
| Find the last line in 64 MiB | 19.546 | 15.236 to 22.862 | 5108 |
| Read line 524,288 | 16.313 | 12.642 to 19.499 | 4992 |
| Count 2,048 files | 17.638 | 13.832 to 20.680 | 5468 |
| Search 2,048 small files | 81.080 | 65.564 to 89.622 | 5248 |
| Count 131,071 items in a dense JSON array | 13.293 | 11.107 to 14.840 | 7868 |
| Search past 262,144 malformed records | 7.437 | 6.053 to 9.156 | 5100 |
| Count one matching JSON record in 64 MiB | 97.509 | 81.964 to 105.972 | 5056 |
| Node, one JSON field | 35.780 | 32.762 to 100.951 | 55872 |
| GNU grep, same literal and line number | 64.237 | 53.223 to 155.133 | 8064 |

The 64 MiB fixture has 524,288 records of 128 bytes. Only the final record matches. The dense JSON document contains 131,070 small objects and a final null. The malformed log contains 262,144 invalid UTF-8 rows followed by one valid match. The small-file tree has 64 matching lines, plus deliberate decoys under ignore rules and a generated directory. Every invocation must return the expected result and exit successfully. Recorded failures were zero.

For a tiny lookup, the version-only time was 94% of the lookup time. That comparison includes executable startup, scheduling, pipe I/O, and teardown. For the JSONL scan, the median child CPU time was 93.750 ms. The scan parses every record on one thread. Windows CPU accounting here uses coarse ticks. A zero sample on a short call does not imply zero CPU use.

Node v24.20.0 reads the same JSON from disk with its built-in parser. GNU grep 3.0 from Git for Windows uses `-nF`. These references describe the commands installed on the test PC. The paths differ in runtime startup, packaging, and output formatting. They do not rank native Linux tools or all implementations.

## MCP sessions

The measured interval starts before spawning the process and ends at the first successful JSON lookup. It includes initialization and tool discovery. The client prebuilds requests and checks response bodies after timing. Idle KiB is the median Windows working set directly after the reply, with stdin still open. Working set includes resident shared pages. It is different from private allocation or peak usage.

| Mode | Listed names | List bytes | Median ms | Range ms | Idle KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native, compact | 2 | 800 | 4.981 | 4.331 to 5.912 | 4816 |
| Native, full | 11 | 9214 | 5.144 | 4.381 to 6.407 | 4932 |
| Indexed, compact | 20 | 13288 | 5.569 | 4.602 to 6.951 | 5212 |
| Indexed, full | 51 | 35328 | 6.112 | 5.136 to 7.212 | 5172 |

The indexed sample loaded five Gateway schemas, thirteen Warden schemas, and 22 cached Gateway actions. It made no specialist calls. An active specialist, Git child, or external daemon adds its own resource use. A catalog with different descriptions or schemas will have different costs. Compact discovery saves response bytes in both cases. Some timing ranges overlap.

## Repeated MCP requests

Each measured session made 100 more JSON lookups over the same pipes, for 4,500 timed requests per mode. Each request used a distinct ID. Timing starts at the write and ends after the reply is read. The client validates every response outside the timed interval. Percentiles use nearest rank. The last column shows the median working set after the repeated calls. The measured ranges overlap, so mode selection should depend on tool discovery needs.

| Mode | Median µs | p95 µs | p99 µs | Max µs | Idle KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native, compact | 139.000 | 244.800 | 364.500 | 497.900 | 4884 |
| Native, full | 122.800 | 224.500 | 327.600 | 468.800 | 4932 |
| Indexed, compact | 143.500 | 244.700 | 357.600 | 492.700 | 5224 |
| Indexed, full | 147.700 | 246.400 | 370.900 | 584.100 | 5168 |

## Timing variation

The [first 15-trial sample](results/windows-x64-first15.jsonl) of this same executable recorded a 6.121 ms median fresh JSON lookup. Compact MCP took 4.978 ms through its first call and 0.1104 ms for a repeated lookup. The tables above use a follow-up with 45 trials per case to better sample this variation. Host load was uncontrolled. Allow for scheduling and disk-cache differences when sizing a server.

A separate 21-trial run alternated this build and an earlier build before the Windows recovery work on the same data. The version-only medians were 5.398 and 6.250 ms respectively. All nine pairs of time ranges overlapped. This comparison does not isolate any single source change. It omits Git and active specialist calls.

## Linux package checks

The x86-64 and ARM64 checks boot a 256 MiB Alpine guest with one virtual CPU and no network. They extract the tarball, compare its executable to the release hash, and run the native version and JSON Lines commands in a chroot containing only the package. The integration tests use the extracted executable. Their temporary Git fixture uses the guest's Git installation.

A separate cgroup v2 check sets a 32 MiB memory limit. It searches a 64 MiB log, selects the final line, counts filtered records, and exercises a dense JSON array and three nested ignore files. The log is created outside the constrained group. This checks streaming behavior with a pre-existing file. It does not measure the cost of creating the file or all file cache on the host.

## Repeat the test

Use the source tree, build the release and benchmark, and run the harness on the same native host as the executable.

```sh
cargo build --release --locked -j 2 --bin bloody-tools --example measure
./target/release/examples/measure ./target/release/bloody-tools 45
```

On Windows use `.\target\release\examples\measure.exe .\target\release\bloody-tools.exe 45`. Append the absolute paths to Node and GNU grep, in that order, for the reference tasks. The harness creates a temporary fixture and removes it at exit. Allow disk space for the 64 MiB file and the small-file tree.

Set `BLOODY_TOOLS_MEASURE_CATALOG` to an indexed catalog to sample both native and indexed MCP startup. Use `BLOODY_TOOLS_COMPARE_BIN` to compare another Bloody Tools binary in alternating order. The comparison run skips the MCP matrix. The harness writes JSON lines to stdout. The [recorded run](results/windows-x64.jsonl) contains first calls, trial counts, CPU time, wall time, and peak working set.

## Choices supported by experiments

Earlier paired trials informed these changes. They use their own builds and machine load. Compare each pair within the same run.

- Kept size optimization. Eleven trials had overlapping time ranges for the two profiles, and `opt-level = "s"` saved 459,776 bytes at that revision.
- Counted top-level matches without building the whole JSON object. Thirteen alternating trials reduced median 64 MiB count time from 267.2 ms to 110.7 ms. The ranges were 203.2 to 299.8 ms and 91.7 to 137.5 ms. The parser still validates each value.
- Reused directory entry types and checked Windows file handles on open. Eleven alternating trials reduced median discovery time from 54.1 to 14.3 ms. The ranges were 47.6 to 69.7 ms and 11.8 to 17.0 ms. Median tree search time fell from 140.5 to 70.0 ms in that run.
- Skipped unselected subtrees when counting a dense JSON array. In eleven trials, median peak working set fell from 94,212 to 7,812 KiB. Median duration fell from 45.8 to 10.1 ms. The parser still validates unselected fields.
- Counted malformed rows within each block that contained no literal matches. Eleven trials reduced median time on the mixed log from 255.0 to 6.5 ms. The ranges were 216.5 to 264.5 ms and 5.6 to 8.0 ms.
- Borrowed complete JSON Lines records from the input buffer and compared string filters before allocating values. Seventeen alternating trials reduced the median for the 64 MiB count from 92.7 to 67.7 ms. The ranges were 90.3 to 125.4 ms and 67.0 to 93.7 ms.
- Processed large ignore files in ordered groups. With three nested files containing 3,000 wildcard rules each, median peak working set fell from 83,824 to 7,868 KiB in nine pairs. Timing ranges overlapped. Large sets of patterns that match anywhere may take longer to process.
- Tested fully piped hidden Windows launches separately. An earlier build retained a private console host in all seven launches, using a median of 7,472 KiB in that extra process. After releasing only private consoles with three piped handles, none of seven launches retained that process. The tables above measure Bloody Tools itself. Managed Windows children use a separate hidden console while active so ordinary helpers can inherit it. That extra process is outside these native and discovery measurements.
