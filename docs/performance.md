# Bloody Tools performance

## Speculative pre-warming

A correct guess saved 370.0 ms (95.3%) of waiting on the slow server and 68.1 ms (79.6%) on the faster one. These are medians of paired differences. The [benchmark](../examples/prewarm.rs) uses synthetic peers. The faster case approximates a prepared server's startup delay.

Each case alternated eight lazy and eight pre-warmed sessions on Windows 11 with a Ryzen 7 9800X3D. Both sides used the same release binary, one live slot and the same catalog. Each session asked for help by name, paused, then called the tool once. Times are medians in milliseconds. Brackets show the minimum and maximum. Session time runs from launch through EOF and exit, including the pause. Launches count peers across eight sessions. Windows Job Objects measure peak commit and combined user and kernel CPU for the worker and peers.

| Case | Help | Blocked call | Session | Launches | Peak MiB | CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Slow, lazy | 0.055 | 389.0 [386.0, 395.5] | 897.4 [894.7, 904.1] | 8 | 50.9 | 85.9 |
| Slow, pre-warmed | 0.053 | 18.3 [17.0, 23.7] | 530.6 [525.7, 544.6] | 8 | 50.9 | 117.2 |
| Faster, lazy | 0.045 | 85.6 [85.1, 90.0] | 296.8 [291.3, 302.8] | 8 | 26.9 | 78.1 |
| Faster, pre-warmed | 0.045 | 17.8 [17.0, 20.5] | 227.8 [223.2, 236.2] | 8 | 26.9 | 109.4 |
| Wrong server, lazy | 0.049 | 390.1 [385.0, 398.1] | 501.7 [492.6, 522.5] | 8 | 50.9 | 93.8 |
| Wrong server, pre-warmed | 0.052 | 386.1 [383.6, 396.0] | 497.0 [490.8, 507.5] | 16 | 51.0 | 125.0 |

The slow peer touched 48 MiB and slept 350 ms during initialization. The faster peer touched 24 MiB and slept 50 ms. The pauses of 450 and 150 ms let both finish startup. Savings depend on how much startup fits in that pause. The real call still checks the launch and waits for the reply.

For a wrong guess, help selected A and the call needed B after 50 ms. Both peers used the slow profile. Evicting A cost an extra launch per session. The paired savings ranged from -7.5 to 11.8 ms, so the run showed no clear latency benefit.

The 5 ms peer touched 4 MiB. With four help requests separated by idle expiry, it launched twice at the default `min_cold_ms` of 20. Startup includes process creation, so counts vary. At 150 ms it launched once. Both tests set the miss limit to 10. With the slow peer, a 150 ms idle limit and the default three-miss limit, the fourth request started nothing.

All 48 calls returned the expected input and PID. The run found no errors or leftover peers. With four synthetic servers, all 12 backend queries ranked the intended server first and started it. None of the 32 native or negative queries started a server. Repeating the physical memory and source search queries produced no launches. Neither did `echo`, which matched two servers for one slot.

To repeat on Windows, run these commands from the repository root.

```powershell
cargo build --release --locked -j 2 --bin bloody-tools --example prewarm
.\target\release\examples\prewarm.exe .\target\release\bloody-tools.exe 8
```

On Linux and macOS, use the same build command and run `./target/release/examples/prewarm ./target/release/bloody-tools 8`. These platforms report elapsed time without Windows job counters. The optional pair count defaults to 8 and accepts even numbers from 4 to 32.

## Bloody Tools 0.4.0 on Windows

Set [`max_live`](backends.md#lifecycle-and-trust-boundaries) to 2 if you switch often between Gateway and Warden. After both servers started, switching took about as long as calling the same server again. Grouped calls showed little difference.

These medians come from 16 matched pairs per workload on Windows 11. Both limits used the same release build, prepared Node 26.14.0 servers and populated compile caches. The [switch benchmark](../examples/switches.rs) ran with extra timing and Windows job counters. It rotated the starting server and profile order. Ten-call times include startup, MCP discovery and reply checks. Repeat switches cover calls 3 through 10. Brackets show their full range.

| Measure | `max_live` 1 | `max_live` 2 |
| --- | ---: | ---: |
| First call | 46.87 ms | 47.02 ms |
| Repeat switch | 42.31 ms [37.43, 55.86] | 1.79 ms [0.71, 3.18] |
| Ten alternating calls | 447.59 ms | 120.97 ms |
| Ten grouped calls | 117.07 ms | 120.89 ms |
| Peak job commit | 28.51 MiB | 56.71 MiB |
| Processes created | 13 | 6 |
| Shutdown after EOF | 5.44 ms | 6.21 ms |

The memory, process and shutdown rows use the alternating workload. Job commit after the last reply rose from 28.31 to 56.53 MiB. After 5.6 idle seconds, only Bloody Tools remained in all 10 extra pairs. Median commit was 1,054 KiB at both limits.

With two seconds between calls, repeat switches fell from 46.55 to 2.23 ms across six pairs of four calls. With eight seconds between calls, both limits needed cold starts. The five-second idle timers had expired. Medians were 52.4 and 51.0 ms across five pairs.

### One JSON lookup

On Windows 11 x64 with a Ryzen 7 9800X3D and 32 GiB of RAM, reading `/build/name` from a small JSON file took a median **5.24 ms** with Bloody Tools and **29.07 ms** with Node 24.20.0. Each program ran once before 45 checked trials that included startup, output and exit. A running `bloody-tools rpc` session returned the same field in a median **165 µs** across 4,500 checked requests.

## Two servers launched with `npx`

On a Windows 11 x64 PC with a Ryzen 7 9800X3D and 32 GiB of RAM, [setup](setup.md) indexed `echo` from `@modelcontextprotocol/server-everything` 2.5.1 and `read_graph` from `@modelcontextprotocol/server-memory` 2.2.4. These tests used Node 24.20.0, npm 11.19.0 and a populated npm cache.

### Idle memory on 0.5.0

Three sets of direct connections and three Bloody Tools sessions ran side by side, each using the same two tools. After listing tools, nothing called them again. Each sample included the whole process tree. Figures are medians of the three sets, with the range in brackets.

| Time after listing | Two direct servers, eight processes | Bloody Tools and its console host |
| --- | ---: | ---: |
| 3 seconds | 332.1 MiB [331.2, 332.7] | 2.17 MiB [2.16, 2.19] |
| 60 seconds | 259.6 MiB [259.6, 261.7] | 2.04 MiB [2.04, 2.05] |

Direct servers release some memory after starting, so the one-minute figure describes servers left idle. Bloody Tools listed the selected tools without starting either server. To save that memory, the client must stop launching the original servers separately.

### Switching and memory on 0.4.0

The results below were measured on 0.4.0. On that version, five alternating pairs sampled three seconds after listing tools gave 332.0 MiB for the direct connections and 2,172 KiB for Bloody Tools and its console host.

Setup set `max_live` to 2. Both servers stayed open after their first calls. Changing only that setting to 1 saved memory but required a fresh launch on every switch.

| Measure | One server open | Two servers open |
| --- | ---: | ---: |
| First call to each server, median | 850 ms | 807 ms |
| Repeat switch, median | 813.18 ms | 0.52 ms |
| Repeat switch, full range | 744.05 to 959.54 ms | 0.35 to 1.01 ms |
| Private memory after work, full range | 151.3 to 182.7 MiB | 333.0 to 334.4 MiB |

Four matched pairs rotated the profile order and starting server. Each session checked eight replies. Calls three through eight gave 24 repeat switches per setting. Memory includes Bloody Tools, server processes and console hosts three seconds after the last call. With one server open, the total depended on which server ran last.

In a separate session with both servers open, ten immediate repeats of the same tool took a median 0.52 ms. After 64 seconds without a request, both servers had closed. Their next calls took 971 ms and 915 ms. Closing the session left no helpers running.

## Bloody Tools 0.3.0 results

**Use the [prepared Gateway and Warden profile](prepare.md) for faster switching.** With the browser and all four data tools available, median switch time fell from **89.51 to 49.85 ms** on the Windows test PC. That is **44.3% less time**. Median peak memory committed by the Windows job fell **23.5%**, from 37.34 to 28.56 MiB. The add-ons were enabled for these measurements. Their separate execution costs appear below.

## Which profile to use

Each run starts the process or processes, initializes MCP, lists tools, and verifies ten replies. Alternating work switches nine times. Grouped work sends five calls to one server and five to the other. The per-switch column excludes the first call. Times are medians in milliseconds. Brackets show observed ranges for the alternating runs.

| Profile | One switch | Ten alternating calls | Ten grouped calls | Peak job commit, MiB |
| --- | ---: | ---: | ---: | ---: |
| Bloody Tools 0.2.0 | 89.51 | 905.27 [850.51, 987.41] | 204.43 | 37.34 |
| 0.3.0 executable, 0.2.0 catalog | 88.13 | 902.31 [858.97, 966.78] | — | 37.13 |
| 0.3.0 prepared | 49.20 | 519.80 [490.52, 549.63] | 135.78 | 28.57 |
| 0.3.0 prepared with both add-ons | 49.85 | 524.19 [480.55, 688.98] | 136.16 | 28.56 |
| Both direct servers open | 2.42 | 204.66 [194.22, 290.96] | 207.52 | 94.05 |

The prepared profile cut total alternating time by at least 30% in all 24 paired comparisons with 0.2.0, with and without the add-ons. With both add-ons, the median was 42.1% lower in the matched run and 32.3% below the [earlier 774.32 ms measurement](performance-0.2.0.md). Nineteen of the 24 runs with both add-ons beat the fixed 542.02 ms target. Individual calls vary with system load.

If your client can group requests, the prepared profile finished the grouped workload fastest. The direct connections won on constant alternation because they keep both Node processes alive. Bloody Tools 0.3.0 kept at most one active specialist. The binary-only control shows how much the saved launch configuration matters.

### What changed

The [preparation helper](prepare.md) builds one CommonJS entry point per server using Bun. The servers run on Node 26. Each launch verifies a fingerprint of the original sources and built entry point and checks live tool schemas. On supported Windows machines, the prepared profile also reuses one private hidden console across successive specialists. The median number of processes created in the alternating job fell from 22 to 13. Summed CPU time fell from 1,016 to 578 ms with both add-ons enabled.

The two prepared scripts occupied 1,160,472 bytes on disk. Their populated Node caches used 340,712 bytes, compared with 1,969,608 bytes of caches alone for 0.2.0. Both profiles also require Node and the original server directories. The cache stores compiled code. Every call executes against current input.

With empty compilation caches, the ten-call median fell from 1,248.13 to 552.95 ms and peak job commit from 50.94 to 28.71 MiB across eight trials each. Empty Node caches do not imply an empty operating system file cache.

### Per-direction switch times

Each direction has 108 measured calls per profile. The pooled 95th percentile uses 216 calls. For the direct pair the client changes connections and both servers stay open.

| Profile | To Gateway, ms | To Warden, ms | Pooled p95, ms |
| --- | ---: | ---: | ---: |
| Bloody Tools 0.2.0 | 85.96 | 92.67 | 106.35 |
| 0.3.0 executable, 0.2.0 catalog | 84.69 | 91.27 | 107.55 |
| 0.3.0 prepared | 50.72 | 47.29 | 58.07 |
| 0.3.0 prepared with both add-ons | 51.12 | 47.40 | 62.18 |
| Both direct servers open | 2.62 | 0.90 | 9.52 |

The per-direction improvement depends on the reference run. With both add-ons, the matched comparison saved 40.5% going to Gateway and 48.9% going to Warden. Compared with the [older 71.52 and 77.84 ms medians](performance-0.2.0.md), the respective savings were 28.5% and 39.1%. The 30% target applies to switching across the workload. Individual directions and trials can vary.

### Memory while active and idle

These are process-tree private bytes at specific moments. The peak column above uses a separate Windows job counter over the whole alternating workflow, including shutdown. Windows can create a console before the client attaches the job. Tree samples include visible descendants at each checkpoint. Working sets include shared pages and can overcount them when added across processes.

| Profile | Discovery, KiB | Gateway active, MiB | Warden active, MiB | After idle, KiB |
| --- | ---: | ---: | ---: | ---: |
| Bloody Tools 0.2.0 | 1,184 | 35.38 | 37.43 | 1,052 |
| 0.3.0 prepared | 1,000 | 29.39 | 28.55 | 970 |
| 0.3.0 prepared with both add-ons | 1,092 | 29.41 | 28.67 | 960 |
| Both direct servers open | 94,940 | 93.84 | 93.76 | — |

The 0.3.0 catalog keeps small immutable objects in compact arrays of fields. A separate set of 96 fresh listings per Bloody Tools profile started zero specialists. Median discovery through the client took 14.63 ms for 0.2.0, 14.68 ms for prepared 0.3.0 and 15.42 ms with both add-ons advertised. The direct discovery figure uses the ten resource runs. Active and idle figures use ten runs per profile, with idle sampled after 5.6 seconds. Bloody Tools had no Node process at discovery or after idle. Direct sessions kept both servers active and were closed after the active samples.

With both add-ons, active working sets fell from 76.04 to 69.67 MiB for Gateway and 77.55 to 68.61 MiB for Warden. Median idle working set was effectively unchanged at 5,426 KiB versus 5,428 KiB. The largest alternating peak job commit seen with both add-ons was 28.74 MiB, below the smallest observed 0.2.0 peak of 36.69 MiB.

Idle private allocations varied. The ten 0.2.0 samples ranged from 1,020 to 1,064 KiB. Prepared 0.3.0 ranged from 928 to 1,036 KiB, or 936 to 1,280 KiB with both add-ons. Nine of the ten all-tools samples were at or below 976 KiB. The 1,280 KiB sample had only Bloody Tools running and a 5,432 KiB working set. The lower median and switching peak do not guarantee a smaller idle allocation in every process.

A follow-up checked 12 more matched pairs at both 5.6 and 8 seconds after the last call. All specialists had exited in every sample. Median private allocation fell from 1,066 to 970 KiB. Two of the twelve all-tools sessions reached 1,276 and 1,284 KiB, above the older profile's 1,124 KiB high. Both had a working set of 5,432 KiB. Median working set was 5,428 KiB with all tools and 5,434 KiB with 0.2.0. The [raw follow-up samples](results/switches-0.3.0.json) distinguish private committed memory from resident pages.

## Test conditions

- Windows 11 x64, Ryzen 7 9800X3D, 32 GiB RAM. Measurements use synthetic repositories. No desktop action or change to an actual repository was requested.
- Both Bloody Tools profiles use Node 26.14.0 for both specialists, five seconds of idle retention and separate compilation caches. Direct connections use the configured commands, Node 26.14.0 for Gateway and Node 24.20.0 for Warden.
- The live requests are Gateway `tool_search` for `screen recording` with a limit of three, and `warden_list_learnings` for a synthetic workspace. The harness checked fields and direct-response hashes on every call. It compared all 18 specialist methods and 22 cached Gateway actions across catalogs.
- The main comparison checked 2,720 responses across alternating, grouped, empty-cache and resource runs. Profile order rotated, starting servers were balanced and each session ran on its own. Background CPU load and file caches varied. Switch timing starts with the request write and ends at the complete reply. Workflow timing includes validation of the tenth response and excludes final shutdown.
- [Summary with digests, ranges and sample counts](results/switches-0.3.0.json) · [All 136 alternating trials](results/switch-trials-0.3.0.csv) · [Prior results](performance-0.2.0.md)

## Linux in isolated guests

Both Linux builds ran on QEMU with one emulated CPU, 512 MiB of memory, no network and Node 26.14.0. Each guest indexed the same four specialist methods in the original and prepared profiles. A four-pair MCP comparison verified 80 responses. A separate set of 80 JSON-lines requests measured peak memory in eight fresh cgroups, each with a 192 MiB ceiling. The first server and the order of profiles were balanced.

| Guest | Median switch, 0.2.0 to 0.3.0 | Reduction | Median cgroup peak, 0.2.0 to 0.3.0 |
| --- | ---: | ---: | ---: |
| Linux x86-64 | 1,123.44 to 488.56 ms | 56.5% | 25.76 to 18.21 MiB |
| Linux ARM64 | 1,168.17 to 585.38 ms | 49.9% | 25.48 to 17.90 MiB |

The [guest measurements](results/linux-guests-0.3.0.json) cover this emulated workload only. CPU emulation makes absolute times much longer. Measure on the intended server before using the numbers for capacity planning. Neither guest paged or reported an out-of-memory kill. Every measured cgroup was empty after exit.

## Optional Blood tools

The four [data tools](blood.md) run a native process per call. The small-file comparison used 32 trials per tool per route, alternating whether direct or MCP ran first. A direct run includes opening the input and waiting for the executable to exit. An MCP run uses an initialized Bloody Tools process and includes validation, input piping, utility startup, cleanup and the response.

| Task | Program | Direct, ms | Bloody Tools MCP, ms |
| --- | --- | ---: | ---: |
| Statistics on three CSV rows | bcsv | 14.33 | 14.45 |
| Read one TOML port | btoml | 14.10 | 14.55 |
| Sort and deduplicate padded fields | bsort | 14.59 | 15.09 |
| Deduplicate objects by field | bjq | 14.15 | 14.23 |

Separate stress trials used 20 repetitions for each of eight cases. Median peak job commit was about 6 MiB for CSV statistics on 100,000 rows, 11.8 MiB for deduplicating 1 MiB of repeated lines, 14.1 MiB for a 240,007-byte TOML document, and 7.1 MiB for deduplicating a 240,003-byte JSON array. The expected over-budget cases returned `limit`. In two of 160 trials a Windows job still reported activity at process exit. No remaining process appeared on inspection. Every job reached zero within 18 ms.

The [browser](browser.md) has the largest optional memory cost. In a session with a synthetic page, median inline text extraction took 21.04 ms over 21 calls. Five 960 × 540 screenshots took a median 114.41 ms. The job peaked at **109.74 MiB**. A separate 334-call session switched among both servers, changed files, all four data tools, native operations, text extraction and screenshots. Its four idle samples each had 57 handles and no Node processes. At exit the job was empty.

[Data, browser and mixed-session results](results/add-ons-0.3.0.json) · [Browser viewport costs](results/viewport-0.1.12.json)

## Native tools and MCP

Each Bloody Tools 0.3.0 CLI case had one first run followed by 45 checked trials. Timings include process startup, response and exit. Peak working set is the median of the individual process peaks and includes shared pages. These standalone tests omit the outer job counters used in the specialist comparison.

| Operation | Median, ms | Peak working set, KiB |
| --- | ---: | ---: |
| Bloody Tools version | 4.91 | 4,684 |
| Bloody Tools JSON field | 5.39 | 5,048 |
| Node 26 JSON field | 31.36 | 51,360 |
| Bloody Tools search, last line of 64 MiB | 18.97 | 5,044 |
| GNU grep, same literal and file | 60.28 | 8,044 |
| Bloody Tools read, last line of 64 MiB | 15.78 | 4,992 |
| Bloody Tools JSON Lines filter and count | 92.08 | 5,044 |

The Windows reference used the local GNU grep from Git for Windows and Node's built-in JSON parser. These are equivalent lookup tasks. Output formatting and runtime initialization differ. A persistent Bloody Tools JSON-lines worker returned a JSON field in a median 82.3 µs over 4,500 requests.

| MCP configuration | Tools | Through listing, ms | Through first JSON call, ms | Repeated JSON call, µs |
| --- | ---: | ---: | ---: | ---: |
| Native compact | 2 | 4.29 | 4.48 | 84.6 |
| Native full | 11 | 4.51 | 4.74 | 84.6 |
| Prepared catalog, compact | 20 | 4.76 | 4.93 | 100.4 |
| Prepared catalog, full | 51 | 5.14 | 5.41 | 84.3 |

These MCP runs used 45 processes in each mode with 100 repeated calls per process. They exercised native JSON only. The catalog exposed the backend schemas without launching either specialist. The renderer and data utilities were off. See [native trial results](results/windows-x64-0.3.0.jsonl).

## Repeat the measurements

### Switching on your server

Build the source-only timing example. Supply the old executable and its indexed catalog, then the new executable and its [prepared catalog](prepare.md). Use only trusted programs and manifests. Both catalogs must expose `gateway__tool_search` and `warden__warden_list_learnings`. The example uses a temporary workspace and expects Gateway's three screen recording results in the order observed during this release. It stops if a reply differs.

```sh
cargo build --release --locked -j 2 --example switches
./target/release/examples/switches \
  /opt/bloody-tools-02/bloody-tools /etc/bloody-tools/old.json \
  /opt/bloody-tools-03/bloody-tools /var/lib/bloody-tools/profile-03/catalog.json 24
```

On Windows use `.\target\release\examples\switches.exe` with the same arguments. Choose 4 to 128 pairs in multiples of four. The benchmark rotates the starting server and profile. Keep all three pipes for the Windows hidden console path. Run under an external timeout if a faulty Bloody Tools executable could stall. The tool is for timing. Use Windows job counters or Linux cgroups separately to measure the whole process tree.

The independent 24-pair Windows run checked 480 replies. The per-switch median fell from 88.05 to 49.37 ms, and ten calls fell from 889.52 to 512.67 ms. Use the ten-call total as well as the pooled switch median when the two servers have different startup costs.

### Native operations

From the [source package](build.md), set `BLOODY_TOOLS_MEASURE_CATALOG` to an absolute catalog path for the indexed MCP modes. Append absolute paths to Node and GNU grep, in that order, to include reference cases.

```sh
cargo build --release --locked -j 2 --bin bloody-tools --example measure
./target/release/examples/measure ./target/release/bloody-tools 45
```

On Windows use `.\target\release\examples\measure.exe .\target\release\bloody-tools.exe 45`. Set `BLOODY_TOOLS_COMPARE_BIN` to alternate between two builds of the same version. That mode skips the MCP matrix.
