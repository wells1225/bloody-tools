# Run Bloody Tools on Apple Silicon

The [Bloody Tools 0.8.0 package for Apple Silicon](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/bloody-tools-0.8.0-macos-arm64.tar.gz) requires **macOS 15 or later** for the bundled Blood programs. Check your macOS version before you run the [0.8.0 installer](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/install.sh).

The Bloody Tools 0.8.0 archive contains twelve programs signed with an Apple Developer ID and notarized by Apple. Gatekeeper can check their tickets online. The separate Firecrawl download has its own distribution policy.

## Check the download

Download the archive and its [SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/SHA256SUMS). In Terminal, go to your download directory and compare the full digest against the entry for your file. For [other releases](downloads.md#older-releases), use the matching checksum list and filename.

```sh
shasum -a 256 bloody-tools-0.8.0-macos-arm64.tar.gz
```

If any digest differs, stop. Also [verify GitHub's signed record of the download](downloads.md#verify-a-download). Keep the archive intact for verification.

## Run the core

Extract the archive into an empty folder using Archive Utility. Keep the data tools and the browser outside projects that agents can edit. In Terminal, change into the extracted folder containing `bloody-tools` and `examples`. Run the following commands.

```sh
./bloody-tools --version
./bloody-tools grep timeout examples/events.jsonl
```

Check that the version matches the archive name and that the search finds line 2. Run `./bloody-tools setup` and [paste the printed command](setup.md) for Claude Code or Codex. Setup leaves the original settings unchanged.

To pin a project, run `./bloody-tools --root /absolute/path/to/project mcp` over standard input and output. Use an absolute path to the program in the client.

If macOS reports an unidentified developer, a missing ticket, or a damaged program, stop. Check your network connection and verify the download. Keep Gatekeeper and quarantine enabled. Some upstream files describe removing quarantine. Leave it in place.

## Bundled tools

Run data commands directly. Agent sessions need `--allow-browser` to use the bundled browser. For the [data request stream](blood.md#enable-the-commands), use a separate project. Running `./bloody-tools rpc < examples/blood.jsonl` in the installation folder skips the bundled tools because they are inside the workspace.

```sh
project=$(mktemp -d) &&
  cp -R examples "$project/" &&
  ./bloody-tools --root "$project" rpc < examples/blood.jsonl
./bloody-tools browse --html '<h1>Ready</h1>' --selector h1
```

The sample data stream returns a mean of 17, port 8080, two groups and sorted logs. The browser example returns `Ready`. Use the browser only with trusted pages in an isolated, low-privilege environment. Even inline HTML can make network requests. It is outside the managed T3 profile.

The Mac build reports available CPU count and disk space. Host memory statistics and process ranking are limited to Linux and Windows. File edits on macOS can lose ACLs or extended attributes. No Mac performance comparison was measured for Bloody Tools itself (the Memory, Sequential Thinking, Time, and Git tool guides list Mac measurements for those programs).
