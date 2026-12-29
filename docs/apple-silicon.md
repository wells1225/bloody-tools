# Run Brisk on Apple Silicon

The [Brisk 0.5.0 package](https://github.com/wells1225/brisk/releases/tag/v0.5.0) targets Apple Silicon. The four data programs and browser declare macOS 15 as their minimum. The signing and test results below refer to the 0.4.0 release on macOS 27.2.1. That release used ad hoc signatures without Apple Developer ID or notarization.

**Gatekeeper may block each executable.** Apple's signature checker verified the six binaries. Gatekeeper rejected each one in both ordinary and simulated-quarantine assessments. These were command-line policy checks. No live Internet download or Finder dialog was tested.

## Check the download

Download the archive and the release checksum list. In Terminal, go to your download directory and compare the full digest against `SHA256SUMS`.

```sh
shasum -a 256 brisk-0.5.0-macos-arm64.tar.gz
```

If any digest differs, stop. The checksum file is unsigned and cannot establish who supplied the download. Obtain the files from a trusted source.

## Run the core

Extract the archive into an empty folder using Archive Utility. Keep the data tools and the browser outside projects that agents can edit. In Terminal, change into the extracted folder containing `brisk` and `examples`. Run the following commands.

```sh
./brisk --version
./brisk grep timeout examples/events.jsonl
```

Expect `brisk 0.5.0` and a match on line 2. Run `./brisk setup` and [paste the printed command](setup.md) for Claude Code or Codex. Setup leaves the original settings unchanged.

To pin a project, run `./brisk --root /absolute/path/to/project mcp` over standard input and output. Use an absolute path to the program in the client.

If macOS blocks an unnotarized or unidentified program, stop if you are unsure about the download or your organization requires signed software. For software whose source and integrity you have verified and whose use your policy permits, [Apple describes a per-app exception](https://support.apple.com/en-us/102445). Attempt to open the program once. Go to **System Settings → Privacy & Security**, find the notice for that program and select **Open Anyway** if offered. Confirm **Open** if prompted. This creates an exception for that program. Each optional executable may receive its own assessment. Command-line tools may not show that option.

Keep Gatekeeper enabled. The data tools retain upstream README files that discuss removing quarantine. That is upstream advice. Brisk recommends leaving quarantine in place. Do not override malware, revoked authorization or damaged-file warnings. If local policy blocks the program, use an approved build from the reviewed source or wait for notarized downloads. No exceptions or system changes were applied during testing.

## Bundled tools

Run data commands directly. Agent sessions need `--allow-browser` to use the bundled browser.

```sh
./brisk rpc < examples/blood.jsonl
./brisk browse --html '<h1>Ready</h1>' --selector h1
```

The sample data stream returns a mean of 17, port 8080, two groups and sorted logs. The browser example returns `Ready`. Use the browser only with trusted pages in an isolated, low-privilege environment. Even inline HTML can make network requests. It is outside the managed T3 profile.

The Mac build reports available CPU count and disk space. Host memory statistics and process ranking are limited to Linux and Windows. File edits on macOS can lose ACLs or extended attributes. No Mac performance comparison was measured.
