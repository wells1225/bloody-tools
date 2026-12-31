# Bloody Tools 0.2.0 performance

Ten alternating calls to Gateway and Repo Warden took **48.6% less time** with the new local profile. Median peak committed memory for the Bloody Tools process group fell **30.9%**. Both measurements include specialist work. These figures apply to this Windows machine and these requests.

## What changes when you switch

The local profile supplies most of the speedup. It runs both servers on Node 26 with a [compile cache](backends.md#speed-up-node-startup) for each. Using the 0.2.0 executable with the original 0.1.0 catalog took 1500.19 [1466.98, 1593.58] ms for ten alternating calls across 16 workflows. The cache holds compiled code. Each request still reads current data and passes live schema checks.

Keep related calls together when order permits. Direct connections are faster for constant alternation because both servers stay open. Bloody Tools closes the previous process before launching the next one.

The tables give medians and observed ranges in brackets. A workflow starts the processes, initializes MCP, lists tools, then validates ten live responses. Alternating mode switches nine times. Grouped mode calls one server five times before switching to the other.

| Profile | Alternating, ms | Grouped, ms |
| --- | ---: | ---: |
| Bloody Tools 0.1.0 | 1506.26 [1484.34, 1609.43] | 323.30 [308.42, 332.87] |
| Bloody Tools 0.2.0 with compiled code | 774.32 [737.45, 831.21] | 178.58 [169.86, 202.30] |
| Both direct servers open | 195.38 [188.87, 210.92] | 195.82 [188.71, 208.33] |

Each per-call timing starts at the request write and ends after the complete reply. The first call of each workflow is excluded. Each cell includes 72 calls. The direct row includes requests to an already open server.

| Profile | Return to Gateway, ms | Return to Warden, ms |
| --- | ---: | ---: |
| Bloody Tools 0.1.0 | 130.06 [124.26, 155.51] | 167.50 [161.65, 198.91] |
| Bloody Tools 0.2.0 with compiled code | 71.52 [67.95, 87.66] | 77.84 [73.14, 116.85] |
| Both direct servers open | 2.32 [1.99, 9.85] | 0.85 [0.76, 4.22] |

With two **empty caches**, ten alternating calls took 1020.03 [1008.95, 1108.20] ms over six workflows. First use of Gateway took 167.80 [123.19, 255.96] ms. First use of Warden took 183.18 [147.06, 207.93] ms. A first request can be slower than before. Normal indexing filled the two cache directories with 1,969,608 bytes on this PC. Bloody Tools' executable sizes in bytes were windows-x64 1,913,856, linux-x86_64 2,323,184, linux-aarch64 1,916,040. The optional engine and caches are separate.

### Memory and CPU

Private memory covers the Bloody Tools or direct server processes and their descendants, including hidden console hosts. These are live snapshots in MiB. Eight separate runs sampled discovery and activity after five requests per server. Six runs also sampled Bloody Tools 5.6 seconds after the last reply, beyond the five-second idle limit.

| Profile | At discovery | Gateway active | Warden active | After idle |
| --- | ---: | ---: | ---: | ---: |
| Bloody Tools 0.1.0 | 1.14 [1.14, 1.20] | 45.18 [44.62, 45.84] | 51.49 [50.54, 51.81] | 1.26 [1.24, 1.30] |
| Bloody Tools 0.2.0 with compiled code | 1.16 [1.10, 1.16] | 35.29 [34.82, 35.96] | 37.38 [36.93, 37.59] | 1.01 [1.00, 1.05] |
| Both direct servers open | 92.98 [91.59, 95.06] | 93.94 [92.95, 94.57] | 93.85 [92.80, 94.44] | Kept open |

Each Bloody Tools session had zero specialist children at discovery, one during calls, and zero after the idle timeout. Windows also reclaims unused heap pages after an idle shutdown. The idle check starts no extra monitor.

To check variation at discovery, a separate test rotated four configurations. Across 96 fresh launches each, median private memory just after listing was 1,172 KiB for 0.1.0, 1,208 KiB for 0.2.0 with the original catalog, 1,188 KiB for the new profile and 1,120 KiB with browsing enabled. The ranges overlap. None of these 384 listings started a specialist or renderer.

For alternating Bloody Tools runs, the median peak Windows job commit changed from 53.70 [53.14, 54.72] MiB to 37.10 [36.69, 37.77] MiB. Starting with empty compile caches raised the new profile's peak to 50.72 [50.16, 51.98] MiB. CPU time summed over job members changed from 2773.44 [2578.12, 3296.88] to 890.62 [765.62, 1015.62] ms with populated caches. CPU time can exceed elapsed time when threads run on several cores. The job observed Bloody Tools and its descendants through shutdown. A console created before job assignment can fall outside that counter. Use the snapshots above for comparisons with direct servers.

### Test conditions

The Windows 11 x64 host used a Ryzen 7 9800X3D and 32 GiB of RAM. The tests used pipes, synthetic workspaces, and the configured T3 Tool Gateway and Repo Warden source trees. Existing client sessions and unrelated services were outside the measurements.

- The baseline used the 0.1.0 executable and saved catalog. Direct and baseline calls used Node 26.14.0 for Gateway and Node 24.20.0 for Warden. The new local profile uses Node 26.14.0 for both, as required by Warden, with a separate cache per server. The comparison measures the combined change.
- The request pair was a Gateway `tool_search` for `screen recording` with a limit of three, and `warden_list_learnings` in a temporary repository. Each response matched both the expected fields and a known direct response digest. No real action or write was requested.
- Sixteen cycles rotated profile order and balanced the starting server. Each profile ran both request orders. Memory checks and first-use tests ran separately. All 1,420 calls returned the expected data, including 160 alternating calls using the new executable with the old catalog. File caches and background CPU load were uncontrolled. An empty Node cache does not imply a cold disk.
- [Switch and memory results](results/switches-0.2.0.json) include the versioned executable and catalog digests, sample counts, ranges, and CPU measurements.

## Browser cost

Without `--browser`, no renderer is available. With the flag, discovery starts no engine. Each page call runs a new [Blood Browser](browser.md) 0.1.12 process. The engine exited before the next request in the observed session.

For a synthetic page with a JavaScript-updated heading, the median start-to-reply time through a running MCP session was 18.21 [17.49, 20.23] ms over 21 text calls. Five PNG calls took 94.90 [91.90, 106.94] ms. The same session used 8364 KiB of private memory while waiting on a loopback response and 1412 KiB after the final screenshot. The waiting sample is not a peak.

In a separate direct engine test, five text launches peaked at a median 7.3 MiB of committed memory for the renderer. Five 960 by 540 screenshots peaked at 106.7 MiB. Smaller viewports gave similar peaks. Text is the default. Complex pages, JavaScript, network access, and fonts can change both cost and behavior. The response limit does not cap the engine's RAM.

See the [session measurements](results/browser-0.2.0.json) and [viewport measurements](results/viewport-0.1.12.json). The page fixture used no live site or credentials.

## Native commands and MCP

The following Windows runs use the release executable without the external accounting job. Each case had a separate first run and 45 checked trials. The timer includes process startup, response, and exit. The last column is the highest observed process working set, which includes shared pages.

| Checked operation | Median ms | Range ms | Peak KiB |
| --- | ---: | ---: | ---: |
| Version and exit | 4.401 | 4.173 to 5.382 | 4696 |
| Read one JSON field | 4.703 | 4.444 to 6.400 | 5068 |
| Find the last line in 64 MiB | 15.921 | 14.814 to 22.825 | 5092 |
| Read line 524,288 | 13.277 | 11.905 to 18.327 | 5076 |
| Count 131,071 JSON elements | 10.023 | 9.263 to 12.218 | 7880 |
| Skip 262,144 malformed records | 5.819 | 5.337 to 6.921 | 5088 |
| Count 2,048 small files | 12.952 | 11.837 to 17.463 | 5496 |
| Search 2,048 small files | 59.856 | 56.584 to 77.382 | 5308 |
| Count one matching record in 64 MiB | 70.390 | 66.480 to 95.368 | 5064 |
| Node 26 reads one JSON field | 26.247 | 24.208 to 33.064 | 51440 |
| GNU grep finds the same last line | 46.565 | 44.680 to 65.130 | 8068 |

The 64 MiB log contains 524,288 fixed-size records. The last record matches. The 2,048-file tree contains 64 matches and excluded decoys. Every command returned the expected output. The separate `rpc` session ran 4,500 checked JSON lookups. Its median was 84.5 microseconds and its 95th percentile was 149.9 microseconds.

Each MCP mode used 45 fresh sessions. The first call includes initialization, listing, and a JSON lookup. Each session then made 100 more lookups. The two repeat columns give microseconds over 4,500 requests. The final column gives the median working set after the repeated calls.

| Profile | Mode | Tools | List bytes | First ms | Repeat median µs | Repeat p95 µs | Idle KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Native | Compact | 2 | 800 | 4.076 | 98.5 | 155.4 | 4896 |
| Native | Full | 11 | 9214 | 4.231 | 86.8 | 166.1 | 4948 |
| Indexed | Compact | 20 | 13288 | 4.511 | 89.1 | 168.1 | 5284 |
| Indexed | Full | 51 | 35328 | 4.886 | 88.0 | 159.6 | 5244 |

The indexed profile held 18 specialist method schemas and 22 cached Gateway actions. These native measurements launched no specialist. See the [recorded native trials](results/windows-x64-0.2.0.jsonl) and [previous release measurements](performance-0.1.0.md).

## Repeat the native tests

From the [source package](build.md), run the commands below. Supply a trusted catalog in `BLOODY_TOOLS_MEASURE_CATALOG` for the indexed MCP modes. Append the absolute paths to Node and GNU grep, in that order, for the reference cases.

```sh
cargo build --release --locked -j 2 --bin bloody-tools --example measure
./target/release/examples/measure ./target/release/bloody-tools 45
```

On Windows, run `.\target\release\examples\measure.exe .\target\release\bloody-tools.exe 45`. Set `BLOODY_TOOLS_COMPARE_BIN` to alternate with another executable of the same Bloody Tools version. That mode skips the MCP matrix. For specialist tests, use the request sequence and sampling intervals above with the same catalog permissions and workspace fixture.

The Linux x86-64 and ARM64 checks used networkless QEMU guests with one virtual CPU. Separate 256 MiB guests checked the core, the optional renderer and the process-wait fallback with `pidfd_open` unavailable. A 512 MiB guest for each architecture also checked both Node servers, cache population, relaunches, browser switching, changed data, and idle shutdown. Emulation establishes compatibility. Measure latency on the intended server.
