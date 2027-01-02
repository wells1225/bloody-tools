# Changelog

## [0.9.0] - Unreleased

- Add opt-in `--speculative-prewarm` for `mcp` and `rpc`. Help and recent tool sequences can start a likely server before its first call.
- Limit speculative work to the handshake and schema checks. The manifest's [`prewarm` settings](docs/backends.md#speculative-pre-warming) limit slots, idle time and misses, and let you skip fast servers. Real calls take priority. EOF cancels pending handshakes and shuts down servers together.
- Add the [pre-warming benchmark](examples/prewarm.rs), [measurements](docs/performance.md#speculative-pre-warming) and [agent guidance](docs/agents.md).

## 0.8.0

Brisk is now **Bloody Tools**. The installers and archives provide `bloody-tools`. Update any scripts that call `brisk` and restart your MCP clients after upgrading.

Tool discovery now gives more focused suggestions. Reads and searches report what they covered.

An earlier paired experiment during development used the same 120 file tasks in both runs. The first call was both preferred and sufficient on 113 tasks in the first run and 116 in the second. All 120 final answers were correct in both runs. The combined size of tool replies, instructions, and help fell from 216,439 to 143,701 UTF-8 bytes. The experiment preceded the final refinements. We did not rescore the release build. See the [tool selection checks](docs/tool-accuracy.md) for how to evaluate a client.

### Upgrade from 0.7.0

Close Claude Code and Codex, then run the [installer](README.md#in-a-terminal). It copies existing settings and data to the new locations and updates matching MCP entries. The old installation stays available for recovery. If a destination conflicts, the installer leaves it alone and reports the problem.

The upgrade checks the default configuration and data folders. It copies Memory files larger than 8 MiB and skips old program versions, managed installations, and switch backups. It preserves custom catalog locations and options before and after `mcp`. On portable installs, run `bloody-tools switch --upgrade` from the unpacked archive.

A fresh install skips unreadable client files. During migration, an unreadable client file stops the upgrade before any copy. If a client rule blocks the rename, update the MCP entry and its rules together by hand. Keep the same restrictions when changing `brisk_*` tool names to `bloody_tools_*`.

If the upgrade copies data without changing a client, it leaves copied catalogs inactive. Add `--catalog PATH` to your MCP command only after you review and trust the catalog.

The installer saves a private backup before changing a client file. Run `bloody-tools switch --undo` to undo the most recent switch. This restores the client entries and leaves copied data in place.
