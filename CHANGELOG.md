# Changelog

## [0.9.0] - Unreleased

- Add opt-in `--speculative-prewarm` for `mcp` and `rpc`. Help and recent tool sequences can start a likely server before its first call.
- Limit speculative work to the handshake and schema checks. The manifest's [`prewarm` settings](docs/backends.md#speculative-pre-warming) limit slots, idle time and misses, and let you skip fast servers. Real calls take priority. EOF cancels pending handshakes and shuts down servers together.
- Add the [pre-warming benchmark](examples/prewarm.rs), [measurements](docs/performance.md#speculative-pre-warming) and [agent guidance](docs/agents.md).

For earlier versions, see [downloads](docs/downloads.md) and [GitHub Releases](https://github.com/wells1225/bloody-tools/releases).
