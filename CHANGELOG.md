# Changelog

## 0.8.0

Brisk is now **Bloody Tools**. The installers and archives provide `bloody-tools`. Update any scripts that call `brisk` and restart your MCP clients after upgrading.

Tool discovery now gives more focused suggestions. Reads and searches report what they covered. On 120 matched file tasks, the preferred first call returned sufficient evidence in 116 cases (96.7%), up from 113 (94.2%). Combined response text fell 33.6%. All 120 final answers were correct in both runs. See the [tool selection checks](docs/tool-accuracy.md) for how to evaluate a client.

### Upgrade from 0.7.0

Close Claude Code and Codex, then run the [installer](README.md#in-a-terminal). It copies existing settings and data to the new locations and updates matching MCP entries. The old installation stays available for recovery. If a destination conflicts, the installer leaves it alone and reports the problem.

The upgrade checks the default configuration and data folders, including Memory. It skips old program versions, managed installations and switch backups. It preserves custom catalog locations. On portable installs, run `bloody-tools switch --upgrade` from the unpacked archive.

The installer saves a private backup before changing a client file. Run `bloody-tools switch --undo` to undo the most recent switch. This restores the client entries and leaves copied data in place.
