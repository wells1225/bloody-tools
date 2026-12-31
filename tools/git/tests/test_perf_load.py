"""Sustained real-call load benchmark: 1,000 real calls (bloody-tools-git) and 200 real calls (official).

Run ALONE (no other heavy build or test work running).
Exercises all 8 read-only tools in rotation and records whole-process-tree private memory
and handle count (Windows) / open file descriptor count (Linux) before and after.
"""

from __future__ import annotations

import os
import sys
import tempfile
import time
from pathlib import Path

from mcp_client import (
    McpStdioClient,
    extract_tool_outcome,
    make_isolated_env,
    resolve_bloody_tools_git,
    resolve_official_cmd,
)
from test_perf import (
    build_small_repo,
    open_handle_count,
    tool_call_specs,
    tree_private_mib,
)


def run_real_load(label: str, client: McpStdioClient, repo: Path, count: int) -> None:
    specs = tool_call_specs(repo)
    # Warm up one pass across all 8 tools before sampling baseline
    for tool, args in specs:
        assert extract_tool_outcome(client.call_tool(tool, args))[0] == "ok"

    mem_before, procs_before = tree_private_mib(client.proc.pid)
    h_before = open_handle_count(client.proc.pid)
    t0 = time.perf_counter()
    for i in range(count):
        tool, args = specs[i % len(specs)]
        kind, text, _ = extract_tool_outcome(client.call_tool(tool, args))
        assert kind == "ok", f"{label} real call {i} ({tool}) failed: {kind} {text!r}"
    elapsed = time.perf_counter() - t0
    mem_after, procs_after = tree_private_mib(client.proc.pid)
    h_after = open_handle_count(client.proc.pid)
    unit = "handles" if os.name == "nt" else "open_fds"
    print(
        f"LOAD {label:8s}: {count:4d} real calls across 8 tools in {elapsed:5.2f}s | "
        f"private {mem_before:.2f} -> {mem_after:.2f} MiB (procs {procs_before}->{procs_after}) | "
        f"{unit} {h_before} -> {h_after}"
    )


def main() -> int:
    t0 = time.monotonic()
    bloody_tools_argv = [str(resolve_bloody_tools_git())]
    official_argv = resolve_official_cmd()

    with tempfile.TemporaryDirectory(prefix="bloody_tools_git_load_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        repo = build_small_repo(td, env)

        bloody_tools = McpStdioClient(bloody_tools_argv, env)
        official = McpStdioClient(official_argv, env)
        try:
            bloody_tools.initialize()
            official.initialize()
            run_real_load("bloody-tools", bloody_tools, repo, 1000)
            run_real_load("official", official, repo, 200)
        finally:
            bloody_tools.close()
            official.close()

    print(f"LOAD summary: done elapsed={time.monotonic() - t0:.1f}s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
