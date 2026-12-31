# Changelog

## 0.9.0

- Run verified tool plans through the CLI, JSON lines, or MCP with `--allow-plans`. Plans are off by default.
- Check capabilities, paths, and worst-case calls before the first step. Use `--check` to inspect a plan or `--plan-blood-check FILE` to check effects with Blood.
- Combine reads, branches, and bounded loops in one request. Return only the selected output and execution statistics.

See [Verified tool plans](docs/plans.md) for examples and limits.
