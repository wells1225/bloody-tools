# Isolate Brisk's web tools

The experimental `--sandbox-web-tools` flag isolates the native browser and
scraper on Linux and Windows. It is **off by default**. Brisk adds no approval
dialogs or background service. No additional programs are required for isolation.

Keep using [trusted browser pages](browser.md) and [public scrape URLs](scrape.md)
under an isolated, low-privilege account. Both tools can still send data over
the network.

## Threat model

A page can supply JavaScript, subresources, redirects, and malformed content to
the unaudited Blood Browser. Firecrawl Blood processes remote documents and uses
pre-alpha TLS. Assume either child can run attacker-controlled native code.
Protect the user's files, the workspace, Brisk's configuration, and credentials
even if a parser fails. The parent, kernel, system runtime paths, temporary
directory parent, and operator-selected executables must be trusted. A hostile
local administrator, kernel exploit or compromised parent process is outside
this model.

Brisk already clears the environment, sets a private working directory, limits
output and time, and manages process lifetime. A child can still open an absolute
path with the user's permissions by default. Blood's compile-time capabilities
cannot constrain a compromised executable.

## Scope and startup

Pass `--sandbox-web-tools` to the process that runs the request. For example,
on a supported Linux host with trusted tools outside the workspace, run

```sh
brisk --sandbox-web-tools --browser /opt/brisk/blood/blood-browser browse --html '<h1>Ready</h1>'
brisk --sandbox-web-tools --firecrawl /opt/tools/fcb scrape https://example.org/
brisk --sandbox-web-tools --allow-browser --firecrawl /opt/tools/fcb mcp
```

On Windows, pass the same flag with absolute paths to the trusted executables.

```powershell
brisk.exe --sandbox-web-tools --browser 'C:\Tools\blood-browser.exe' browse --html '<h1>Ready</h1>'
brisk.exe --sandbox-web-tools --firecrawl 'C:\Tools\fcb.exe' rpc
```

The flag grants no tool access. The usual executable selection and workspace
checks still apply. It works for direct commands, `call`, `rpc`, and `mcp`.
Requests cannot change the policy. `setup` and `switch` reject the flag.
macOS and Linux without Landlock ABI 3 or newer return `unsupported` at startup.
Windows checks the internet capability SID at startup. Each web call requires
a fresh profile, scratch permissions, and a new process. If any of these fail,
Brisk returns an error. It never retries with isolation turned off.

| Child | Network | File access requested by Brisk |
| --- | --- | --- |
| Blood Browser | Page, scripts, redirects, and subresources can make requests | One private scratch directory per page plus runtime exceptions below. No persistent profile. |
| Local Firecrawl Blood | Fetches with `--public-only` and `FIRECRAWL_CLOUD=off` | One private scratch directory per scrape plus the same runtime exceptions. No persistent cache. |

Brisk grants neither child access to the workspace, real home, SSH keys, agent
configuration, browser profiles, or the shared temporary directory. Windows
can still allow resources already shared with app containers. Keep private
data out of the allowed system locations. Brisk redirects home and temp variables
to scratch and drops the directory after capture. URLs and inline HTML remain
visible in process arguments. Never pass secrets.

### Where Brisk launches the child

Indexed MCP servers start lazily in [the backend client](../src/backends/client.rs)
and can stay alive. The native [browser](../src/browser.rs) and
[scraper](../src/firecrawl.rs) instead build a fresh command per request.
Both call [external::isolate](../src/external.rs) to create scratch and set
the environment. [Policy::capture](../src/sandbox.rs) then selects the launch
path. The ordinary path calls `Managed::capture`. Linux configures the command
before that call. Windows uses `CreateProcessW` and shares [bounded output,
deadlines and job handling](../src/child.rs) with the ordinary path.
Catalog servers, Git, and Blood data utilities never receive the web policy.
An indexed server that starts the same executable independently is outside
this protection.

## Platform choices

### Linux x86-64 and ARM64

Use [Landlock](https://docs.kernel.org/userspace-api/landlock.html) through the
existing Unix `libc` dependency. No helper or privileged installation is needed.
Require an enabled ABI 3 or newer so the kernel mediates truncation as well as
opens and cross-directory moves. Containers can disable the required syscalls
even on a recent kernel.

1. Probe the ABI at startup. Build one ruleset per launch in the parent using
   [the kernel interface](https://github.com/torvalds/linux/blob/master/include/uapi/linux/landlock.h).
   Handle all filesystem rights through `TRUNCATE`.
2. Grant scratch file reads, writes, truncation, directory listing, creation of
   regular files and directories, removal, and moves inside scratch. Deny
   execution there. Allow read and execute on the exact tool and known ELF loaders.
3. Allow file reads in system library trees and selected loader, DNS, TLS,
   time zone and font locations. Allow listing selected runtime directories.
   Allow reads of `/dev/urandom` and `/dev/zero`, and reads, writes and
   truncation on `/dev/null`. See [the Linux rules](../src/sandbox/linux.rs)
   for exact paths. Missing optional paths grant nothing.
4. In the child before exec, mark descriptors above stderr close-on-exec,
   set `no_new_privs`, and apply the ruleset. This keeps pre-opened user files
   out of the executable. Descendants inherit Landlock. Brisk stays unrestricted.

[Seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html) can reduce
the syscall surface but cannot inspect path strings through pointers. Build
filters only after measuring both tools on both architectures. Mount and user
namespaces can hide more of the host. [Bubblewrap](https://github.com/containers/bubblewrap)
needs another executable and enabled user namespaces. A separate network
namespace would also need a way to reach public sites.

### macOS on Apple Silicon

The stub refuses the flag. A prototype could launch the child with
[`sandbox-exec`](https://keith.github.io/xcode-man-pages/sandbox-exec.1.html)
and a deny-by-default Seatbelt profile. Pass paths as parameters, allow only
the selected executable, runtime reads, scratch writes, DNS, and outbound
networking. Test on every supported macOS version. Apple deprecates this
command and provides no stable contract for custom profiles.

For distribution, evaluate a signed helper with
[App Sandbox entitlements](https://developer.apple.com/documentation/security/app-sandbox)
and outbound client access. Verify child inheritance, external executable
selection, and scratch handoff. [Notarization and Hardened Runtime](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
alone give a CLI no per-child filesystem policy. A helper changes packaging
and signing. Keep that decision separate from this draft.

### Windows x64, Windows 10 or newer

The [Windows launcher](../src/sandbox/windows.rs) creates a fresh
[AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer)
for each request. It asks for `internetClient` only. It does not request private
network or inbound server capabilities. Windows network isolation can prevent
access to loopback and LAN services. Do not assume a local development URL works.

1. Register a disposable profile with a random 128-bit suffix. A derived SID
   without a profile failed to launch the tools on the tested Windows 11 host.
2. Pin the empty scratch directory and pass the explicit Unicode environment,
   the [security capabilities, handle list and child process policy](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)
   and a [Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)
   to `CreateProcessW`. The child starts suspended, already in a kill-on-close
   job. [`DETACHED_PROCESS`](https://learn.microsoft.com/en-us/windows/win32/procthread/process-creation-flags)
   avoids creating a console. The child inherits only the stdout pipe and
   null stdin and stderr handles. Windows blocks it from starting helpers.
   Custom executables that require a console or helpers are incompatible.
3. Delete the registration on a worker thread. In parallel, grant the new SID
   access to the pinned directory, then create the package subdirectory so
   it inherits the grant. Windows redirects `TMP` and `TEMP` there. Leave
   executable and installation permissions alone.
4. Resume the child only after both operations succeed. A setup failure
   discards the suspended child. A crash during setup can leave a profile
   behind. A parent crash at any time can leave scratch files on disk.

In a sandboxed RPC or MCP session, one Brisk thread handles registration
cleanup and preparation across consecutive web calls. It prepares one unused
registration while the current child runs. Preparation starts only after
deletion and scratch setup succeed. The thread receives no page content,
URL, or scratch handle. The next call takes ownership of the new registration
once. Each child still gets its own identity, job, and directory.
Direct commands and `call` create the profile synchronously.

The worker waits up to two seconds after registration. A slow current request
can consume the whole interval. On timeout or normal session exit, the worker
deletes the unused profile and exits. If preparation failed, the next call
creates a fresh profile before launch. A failed deletion at expiry blocks
the next web call. Shutdown cleanup is best effort. A worker panic aborts
the entire release process. Brisk never retries a tool request. A forced
exit during the wait can leave an empty registration with no scratch grant.
Brisk never reuses it or removes it on a later run.

Windows still permits system resources and files whose ACLs already grant
access to the container, including files shared with all application packages.
A job controls lifetime. [Restricted tokens](https://learn.microsoft.com/en-us/windows/win32/secauthz/restricted-tokens)
can limit privileges, but need their own ACL design. Neither mechanism alone
provides this filesystem boundary.

## Blood server declarations

Blood 0.0.23 checks package `caps` separately from dependency grants and function
`needs`. All three servers declare `.Stdio`, `.Clock`, `.Process`, `.Scheduler`,
and `.Env`. [Thinking](../tools/thinking/package.blood) needs only that set.
[Time](../tools/time/package.blood) adds `.Fs` for time zone data.
[Memory](../tools/memory/package.blood) adds `.Fs` and `.Random` for storage and
locking. The [lock test](../tools/memory-lock-test/package.blood) must grant
Memory the same set or Blood rejects the workspace. None declares `.Net`.
Existing FFI symbol lists remain unchanged. These declarations do not isolate
the servers at runtime.

## How to verify isolation

Use a Linux host with Landlock enabled, or Windows with permission to create
temporary AppContainer profiles. Use synthetic inputs and trusted binaries
outside the test workspace.

```sh
cargo clippy --locked -j 2 --all-targets -- -D warnings
cargo test --locked -j 2 --test backends -- --test-threads=2
cargo test --locked -j 2 --example bench_sandbox -- --test-threads=2
cargo build --release --locked -j 2 --bin brisk --example bench_sandbox
```

Require the line reporting that Landlock or Windows AppContainer denied both
children access outside scratch and removed scratch after timeout. The [test](../tests/support/web_sandbox.rs)
checks that a sibling file is readable by default. With the flag, reads and writes
must fail with `PermissionDenied`. Scratch must stay readable and writable.
Direct commands, `call`, RPC and MCP exercise this policy. One RPC session
alternates a browser request, a native read of the same file and a scrape.
Only the native read should succeed in reading that file. The Windows test
also checks six distinct AppContainer namespaces across three browser calls
each in RPC and MCP. Both tools check their console state, redirected handles
and the Windows restriction on creating child processes. The
[`package_setup_failure_does_not_run_the_tool` test](../src/sandbox/windows.rs)
blocks package directory creation with a file. The test child writes a marker
in the successful control. The failed launch must leave no marker.
The worker tests simulate deletion errors after a real profile removal.
They queue a claim during expiry, check that the next launch fails without
running the tool, then verify recovery on a new request. They also cover
a scratch conflict and a missing executable after a successful call.
A separate RPC session checks that the unused profile folder disappears
after idle expiry. Two more calls verify cleanup after a claim and at EOF.
A refusal on macOS or a kernel without Landlock tests the unsupported path only.

On Windows 11, the release executable passed these checks. A separate RPC
session rendered JavaScript, returned a PNG and fetched a public HTTPS page
with local Firecrawl. A loopback page loaded with the flag off. With the flag
on, the browser timed out and the loopback server received no requests. In a
manual crash check, stopping Brisk while a synthetic browser slept also ended
that browser. Its scratch files remained on disk.

A separate test build delayed the cleanup worker by 600 ms and checked for
the child's marker before attempting deletion. A scratch conflict and a
simulated deletion error both left no marker or test profile. The control
wrote its marker only after cleanup. This checks how Brisk handles the
error. It does not establish that Windows will remove a profile if the
operating system itself refuses deletion.

## How to measure the overhead

The [benchmark](../examples/bench_sandbox.rs) measures paired calls with the
flag off and on. Each pair reverses the previous order. CLI time includes the
Brisk process. RPC time runs from the request write through the response line
in two persistent sessions. Both include tool startup and scratch cleanup.
RPC excludes session shutdown and profile preparation outside the timed
request. Warmups are verified and excluded. An error, unexpected reply or
missing marker fails the run. Discard partial output if the command exits
unsuccessfully.

```sh
target/release/examples/bench_sandbox target/release/brisk --fixture --trials 101 --warmup 5
target/release/examples/bench_sandbox target/release/brisk --browser /opt/brisk/blood/blood-browser --trials 101 --warmup 5
```

```powershell
.\target\release\examples\bench_sandbox.exe .\target\release\brisk.exe --fixture --browser 'C:\Tools\blood-browser.exe' --trials 101 --warmup 5
```

- `--fixture` substitutes the benchmark executable for Firecrawl. Every sample
  checks the expected outcome of opening a sibling file. This isolates launch
  overhead without network traffic.
- `--browser` renders fixed inline HTML with the actual engine. Add
  `--local-http` only where loopback is permitted. A blocked connection is a
  compatibility result. It yields no valid HTTP latency comparison.
- `--firecrawl PATH --scrape-url URL --expect TEXT` sends real requests.
  Use only a public test page you control, with a stable Markdown marker.
  Each mode sends one request per warmup and trial for both CLI and RPC.
  The benchmark requires unblocked local output with a 2xx status.

Each JSON line reports microseconds. Deltas subtract the unsandboxed median
or p95 from its sandboxed counterpart. The median uses the middle element
after sorting, choosing the higher one for an even count. The benchmark
reports p95 only at 100 or more measured pairs.

## Measured cost

### Windows 11 x64

#### Reuse the profile worker

On Windows, `fb94008` reuses one trusted Brisk thread during a burst of
web calls. In `b7ee368`, each sandboxed web call in an RPC or MCP session
started separate threads for removal and preparation. Both builds start a
new tool process in a new AppContainer for each call.

The [release comparison](results/sandbox-windows-worker.jsonl) used the
same Windows host, inline page, and offline scraper fixture as the console
measurements below. Follow the four-session order in [Cost of isolation](#cost-of-isolation).
Run five sets with the old build first. Swap the builds for five more sets.
Keep the labels `before` for `b7ee368` and `after` for `fb94008`. Each set
has five warmup rounds and 201 measured rounds. All 8,040 pairs passed.

For each set, subtract the new sandboxed median from the old one. Divide that
saving by the old median for the percentage. Report the median of each
measure across sets, averaging the middle two values. Both workloads were
faster in all ten sets.

| Workload | Median time saved per call | Range across sets | Median reduction |
| --- | ---: | ---: | ---: |
| RPC, inline browser | 0.326 ms | 0.066 to 0.531 ms | 2.1% |
| RPC, scraper fixture | 0.184 ms | 0.016 to 0.449 ms | 1.6% |

In [five control sets](results/sandbox-windows-worker-control.jsonl) of 101
rounds with the same `b7ee368` binary on both sides, the largest absolute
median differences were 0.522 ms for the browser and 0.276 ms for the fixture.
In the release comparison, p95 improved in seven browser sets and six fixture
sets. The [short session check](results/sandbox-windows-worker-sessions.jsonl)
included startup and shutdown. Across five sets of 21 pairs, one-page sessions
took a median 0.313 ms longer and four-page sessions saved 0.756 ms. Both
changes varied in direction. These tests exclude live site latency.

The [matched console comparison](results/sandbox-windows-worker-matched.jsonl)
used the same order with 101 measured rounds per set. All 4,040 pairs passed.
Subtract the off median from the on median in each set before comparing
builds. Median isolation cost fell by 0.072 ms for the browser and 0.261 ms
for the fixture. The browser improved in eight sets and the fixture in nine.
The change did not halve isolation cost. The Windows executable grew by
22 KiB and requires no new dependency.

#### Time to get a result

Brisk now skips the hidden console for sandboxed calls. The launcher prepares
scratch while Windows removes the profile registration. The ordinary launch
path still uses the hidden console for compatibility.

The [release runs](results/sandbox-windows-detached.jsonl) compare `4bb0115`
and `804608c` on Windows 11 build 26300, a Ryzen 7 9800X3D, Rust 1.100.1
and Blood Browser 0.1.12. Run the PowerShell command
above against both builds with the benchmark from `4bb0115`. Alternate the
first build across five sets. Each row covers 101 measured pairs after five
warmup pairs. All 4,040 pairs passed. The table shows total time with the
sandbox enabled, in milliseconds. Each column uses the middle of five runs.
Percentages compare the two medians.

| Workload | Median before | Median after | Reduction | p95 before | p95 after |
| --- | ---: | ---: | ---: | ---: | ---: |
| RPC, inline browser | 26.034 | 16.834 | 35.3% | 30.058 | 20.567 |
| RPC, scraper fixture | 20.530 | 12.289 | 40.1% | 28.273 | 16.351 |
| CLI, inline browser | 45.105 | 37.741 | 16.3% | 56.150 | 49.365 |
| CLI, scraper fixture | 42.729 | 32.804 | 23.2% | 51.575 | 42.107 |

Within matched sets the median RPC saving was 8.797 ms (7.608 to 10.953)
for the browser and 8.802 ms (6.921 to 10.013) for the scraper fixture.
The corresponding changes in the unsandboxed controls were +0.422 and
−0.092 ms. Differences within each set need not equal the difference
between the two medians in the table.

The fixture checks file access without a network request. These measurements
do not predict the rendering or network time of a live site.

A [session check](results/sandbox-windows-detached-sessions.jsonl) measured
startup through exit, including unused profile cleanup. In each of five sets
the client alternated builds for 21 pairs after two warmup pairs and checked
every reply ID, page markers and scratch cleanup. Median time for a one-page
session went from 61.8 to 50.8 ms. For four pages it went from 143.3 to 101.4 ms.

#### Cost of isolation

The sandboxed tool can start faster than the ordinary tool because it skips
console setup. To isolate that effect, the
[matched console runs](results/sandbox-windows-matched.jsonl) used temporary
copies of both builds with `DETACHED_PROCESS` in place of `CREATE_NO_WINDOW`
in `src/child.rs` and, where present, `src/sandbox/windows.rs`. Only the
benchmark copies changed. Both modes ran without a console.

For each workload, open four RPC sessions in this order. A and B run the
previous build with the flag off and on. C and D run the new build the same
way. Cycle the request order through ABDC, BCAD, CDBA and DACB. Check the
same replies as the benchmark. Run five sets of five warmup rounds and 101
measured rounds. All 2,020 pairs passed. Subtract the off median from the on
median within each set, then take the middle difference in milliseconds.

| Workload | Added before | Added after | Reduction |
| --- | ---: | ---: | ---: |
| RPC, inline browser | 7.871 | 6.966 | 11.5% |
| RPC, scraper fixture | 6.876 | 5.863 | 14.7% |

The added cost did not halve again. Computing the reduction within each
matched set first gives a median saving of 0.759 ms for the browser (0.061
to 1.345 ms) and 1.004 ms for the fixture (0.579 to 1.431 ms). The median
changes in the controls were −0.089 and +0.052 ms respectively.

At p95, the median change in added time across sets was **+0.297 ms** for
the browser and **−1.750 ms** for the fixture. The browser p95 with isolation
enabled reached 50.840 ms in one of the five matched runs.

In a [separate trace](results/sandbox-windows-profile-deletion.jsonl) of
the previous launcher, the median time to delete the profile was 2.610 ms
for the browser and 3.776 ms for the fixture. The trace timed
`profile.delete()` across 61 calls after five warmups. Tool code must wait
for deletion.
Keep the flag off by default. These results still exceed the provisional
targets of 2 ms added at the median and 5 ms at p95.

#### Earlier measurements

The [first Windows runs](results/sandbox-windows-x64.jsonl) used `d8353a1`.
Preparing a single unused profile during the preceding call then cut the
[median added RPC time](results/sandbox-windows-prefetch.jsonl) from 16.036
to 7.077 ms for the browser and 13.889 to 6.159 ms for the fixture between
`77ebafb` and `ad8a1fe`. That change helped [four-page sessions](results/sandbox-windows-sessions.jsonl)
but produced no consistent [one-shot CLI gain](results/sandbox-windows-cli.jsonl).
The median reductions in added RPC time within each set were 8.119 ms for
the browser and 7.965 ms for the fixture. The first call and calls after
expiry still pay for a new registration.

### Linux x86-64

A separate Linux x86-64 probe on Ubuntu 26.04, kernel 7.0.0-44 with Landlock
ABI 8, ran the Linux module from `40bbdf8` with a native file probe.
Off and on medians were 0.820 and 0.963 ms across 101 alternating pairs after
five warmup pairs. The median paired difference was 0.158 ms. This measured
launcher setup through child exit, excluding scratch preparation and the rest
of Brisk. Do not compare it directly with Windows end-to-end measurements.
On that host the sandbox denied the sibling read, allowed scratch writes and
supported a real inline browser page and a public HTTPS scrape. Check the
scraped body for a phrase from the page text. Its title can appear only in
`metadata.title`.

## Remaining risks and decisions

- **Network and IPC.** Linux leaves network access unrestricted, including
  loopback and private networks. Windows can block local pages but provides
  no domain allowlist. Neither platform makes scraping a defense against
  malicious redirects or data exfiltration. Decide whether a separate proxy
  or network policy is required before broadening the trusted-page guidance.
- **Filesystem and runtime.** Landlock ABI 3 does not cover every metadata
  operation, including `stat` and `chmod`. Check distribution-specific
  certificate symlinks, dynamic libraries, resolver settings and fonts before
  extending the allowlist. On Windows, test shared package ACLs and denied
  profile creation under managed user policies.
- **Resource limits.** Deadlines and output limits leave CPU, memory and disk
  exhaustion possible. Check cancellation, descendants, parent termination,
  handle inheritance, symlinks and leftover profiles with synthetic inputs.
- **Portability.** Exercise both Linux architectures, disabled Landlock,
  Windows 10 and 11 and the macOS refusal path. Verify real tool binaries
  wherever available, including redirects, TLS roots, screenshots and a
  second request in the same session. Run the full Rust suite and build all
  four [Blood test executables](build.md#check-bundled-memory-sequential-thinking-and-time-tools).
- **Rollout.** Keep the default off. Decide whether Windows overhead is
  acceptable, whether macOS can ship a signed helper and what network access
  users expect. Require independent security review and owner approval before
  enabling a new default.
