# Isolate Brisk's web tools

This draft adds an experimental Linux filesystem policy. It is **off by default**.
Keep using [trusted browser pages](browser.md) and [public scrape URLs](scrape.md)
under an isolated, low-privilege account. The policy leaves network access open.

## Threat model

A page can supply JavaScript, subresources, redirects, and malformed content to
the unaudited Blood Browser. Firecrawl Blood processes remote documents and uses
pre-alpha TLS. Assume either child can run attacker-controlled native code.
Protect the user's files, the workspace, Brisk's configuration, and credentials
even if a parser fails. The parent, kernel, system runtime paths, temporary
directory parent, and operator-selected executables must be trusted.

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

The flag grants no tool access. The usual executable selection and workspace
checks still apply. It works for direct commands, `call`, `rpc`, and `mcp`.
Requests cannot change the policy. `setup` and `switch` reject the flag.
Unsupported hosts return `unsupported` at startup. If rule creation, child setup,
or execution fails, Brisk reports an error and never retries unsandboxed.

| Child | Network | File access under the proposed policy |
| --- | --- | --- |
| Blood Browser | Page, scripts, redirects, and subresources can make requests | One private scratch directory per page plus runtime exceptions below. No persistent profile. |
| Local Firecrawl Blood | Fetches with `--public-only` and `FIRECRAWL_CLOUD=off` | One private scratch directory per scrape plus the same runtime exceptions. No persistent cache. |

Neither child gets a rule for the workspace, real home, SSH keys, agent
configuration, browser profiles, or the shared temporary directory. Keep private
data out of the allowed system locations. Brisk redirects home and temp variables
to scratch and drops the directory after capture. URLs and inline HTML remain
visible in process arguments. Never pass secrets.

### Where Brisk launches the child

Indexed MCP servers start lazily in [the backend client](../src/backends/client.rs)
and can stay alive. The native [browser](../src/browser.rs) and
[scraper](../src/firecrawl.rs) instead build a fresh command per request.
Both call [external::isolate](../src/external.rs), then apply the
[workspace policy](../src/sandbox.rs) before [Managed::capture](../src/child.rs)
calls `Managed::spawn`. The common spawn code retains its pipes, deadlines,
process groups, and Windows jobs. Catalog servers, Git, and Blood data utilities
never receive the web policy. A catalog entry that launches the same executable
independently is outside this protection.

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
3. Allow file reads under the system library trees, certificate locations, and
   selected DNS and loader files, plus `/dev/urandom`. Allow listing the system
   certificate directory. See [the Linux rules](../src/sandbox/linux.rs) for
   exact paths. Missing optional paths grant nothing. Never grant all of `/etc`.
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

### Windows x64

The stub refuses the flag. Keep the existing suspended launch and
[Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)
for process lifetime. Prototype [AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation)
with [security capabilities at process creation](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute).
Give the container SID access to private scratch and read/execute access to the
tool and required runtime files. Request only Internet client access. Restrict
inherited handles to intended pipes. Verify ACLs, profile cleanup, broadly
readable package resources, and job assignment before resuming the child.
[Restricted tokens](https://learn.microsoft.com/en-us/windows/win32/secauthz/restricted-tokens)
can remove privileges and limit SIDs. They still require careful ACL design.
A job or a low-integrity label alone cannot prevent reads of personal files.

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

## Verification and remaining decisions

Run the following on a Landlock-enabled Linux host.

```sh
cargo clippy --locked -j 2 --all-targets -- -D warnings
cargo test --locked -j 2 --test backends -- --test-threads=2
```

Require the line `Landlock denied browser and scraper access outside scratch`.
The [test](../tests/support/web_sandbox.rs) runs the real CLI with synthetic
peers. Both must read a sibling file by default and get `PermissionDenied` on
read and write with the flag. Scratch must stay readable and writable.
An unsupported result tests refusal only. Repeat on Windows, macOS, and a
kernel without Landlock to confirm refusal. Run the full Rust suite and
typecheck the three servers and lock test with the pinned Blood compiler.

Before enabling this by default, verify real binaries on both Linux architectures
where available. Check DNS, TLS trust roots, fonts, redirects, timeout cleanup,
and a second RPC call. Test symlinks, inherited files, and synthetic home and
agent directories. Review the runtime read exceptions for each distribution.
Narrow them if the real tools can run with fewer files.

Decide whether to require an egress proxy or external network policy. The draft
does not block private networks, loopback, listening sockets, or local IPC.
Landlock ABI 3 leaves metadata operations such as `stat` and `chmod` outside
this policy. CPU, memory, and disk exhaustion remain possible. Keep the
trusted-page guidance until platform tests and independent security review
justify changing it.
