# Prepare faster Gateway and Warden launches

Use this profile when you switch often between [T3 Tool Gateway](https://github.com/wells1225/t3-tool-gateway) and [Repo Warden](https://github.com/wells1225/warden). It keeps Node 26 as the runtime and builds one CommonJS file per server. Each launch verifies the inputs, starts the actual server, and checks the live MCP contract. Set [`max_live`](backends.md#lifecycle-and-trust-boundaries) to 2 to keep both servers open until idle.

To connect existing MCP servers without compiling them, use [`bloody-tools setup`](setup.md). The preparation steps below apply only to Gateway and Warden. See the [Bloody Tools 0.3.0 measurements](performance.md) for the comparison with [running the TypeScript programs directly](backends.md#speed-up-node-startup).

## Before you start

- Download [`bloody-tools-0.4.0-source.zip`](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/bloody-tools-0.4.0-source.zip) and [verify the file](downloads.md#verify-a-download) against the [0.4.0 checksums](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/SHA256SUMS). Use Rust 1.100 or newer and your trusted Node server source directories. The 0.3.0 preparation used Node 26.14.0 and Bun 1.4.5 on Windows. It also ran with Node 26.9.0 and Bun 1.4.4 on Mac. Only Node needs to stay on the server after preparation.
- Prepare a [trusted manifest](backends.md#prepare-a-trusted-manifest). For each selected server, use its package directory as `cwd`, Node as `command`, and the absolute path to `src/cli.ts` followed by `mcp` as `args`. Keep `warden_workspace` enabled for Warden. Review the allow lists. Only enable Gateway actions that your client should be able to request.
- Use a new, operator-controlled output directory outside the source directories and agent-writable workspaces. Its parent must already exist. Protect the cache directories as you would server code.
- The helper supports one of each of these two dependency-free TypeScript CLIs. It requires every file under each `src` directory to have the `.ts` extension. Other server entries pass through unchanged. Review upstream changes to dependencies, module paths and runtime resources before rebuilding.

## Prepare and check the profile

1. In the source directory, build Bloody Tools and the optional helper.

```sh
cargo build --release --locked -j 2 --bin bloody-tools --example prepare_node
```

2. Run the helper with the source manifest, the absolute Bun executable and a fresh absolute output path. The following commands use example paths.

```sh
./target/release/examples/prepare_node /etc/bloody-tools/servers.json /opt/bun/bin/bun /var/lib/bloody-tools/profile-03
```

On Windows, use the same three arguments.

```powershell
.\target\release\examples\prepare_node.exe "C:\Bloody Tools\servers.json" (Get-Command bun).Source "C:\Bloody Tools\profile-03"
```

3. Review the generated `servers.json`. The helper changes the script path, sets a new per-server `node_compile_cache` directory and records `node_bundle_sha256`. It keeps the Node command, tool permissions and workspace settings. It builds from a temporary copy and disables dependency installation and environment-file loading.
4. Index the prepared manifest under the same account and root as your original profile. Use a new output file.

```sh
./target/release/bloody-tools --root /srv/project index /var/lib/bloody-tools/profile-03/servers.json /var/lib/bloody-tools/profile-03/catalog.json
./target/release/bloody-tools --catalog /var/lib/bloody-tools/profile-03/catalog.json tools
```

5. Compare the allowed methods, schemas, and any cached Gateway actions with the trusted original catalog. Stop on unexpected differences. Check read-only calls on a test repository before enabling the new path in a client.

```sh
./target/release/bloody-tools mcp --root /srv/project --catalog /var/lib/bloody-tools/profile-03/catalog.json
```

Keep the original catalog available for rollback. Packaged builds include data commands. For a source build, append `--blood /opt/bloody-tools/blood-data` to select an existing directory. See [the data guide](blood.md) for required files.

## Update a prepared profile

Keep both source trees available at runtime. Their directories also supply any files the servers read relative to their modules. Bloody Tools checks the names and contents of `src`, `package.json`, `tsconfig.json` and the generated script on each process start. This includes indexing. The check covers up to 512 entries under `src`, 8 MiB of source content and an 8 MiB bundle. Avoid links in these paths.

If a source file or the bundle changes, the next launch returns `catalog_changed` before starting the server. An already running process keeps its loaded code until it closes. Rebuild into a new directory, re-index, compare the catalogs and start a fresh client session. Editing the digest by hand defeats this check.

The digest detects drift within a trusted configuration. Anyone who can edit the catalog or replace the Node runtime can change what executes. Keep these paths out of writable workspaces. Tool results, permissions, leases and workspace data are never cached by this build step.

On supported Windows systems, Bloody Tools can share a hidden console across consecutive prepared specialists in a piped session. The console goes away after idle shutdown. When the API or the required stream handles are unavailable, Bloody Tools creates a separate hidden console for each program. Linux uses the same prepared scripts and its existing process-group cleanup.
