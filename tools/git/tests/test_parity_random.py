"""Seeded randomized parity suite: bloody-tools-git vs official mcp-server-git 2026.12.25.

Split from `test_parity.py` so each test script runs in under one minute.
"""

from __future__ import annotations

import random
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

from mcp_client import (
    McpStdioClient,
    git_run,
    make_isolated_env,
    resolve_bloody_tools_git,
    resolve_official_cmd,
)
from test_parity import ParityTracker, READ_TOOLS, write_bytes


def run_random_suite(
    td: Path,
    env: dict[str, str],
    bloody_tools: McpStdioClient,
    official: McpStdioClient,
    tr: ParityTracker,
    budget_s: float = 30.0,
) -> int:
    rng = random.Random(20261229)
    repos: list[tuple[Path, list[str], list[str]]] = []
    for ri in range(4):
        rp = td / f"rand_repo_{ri}"
        rp.mkdir()
        git_run(["init", "-b", "main"], rp, env)
        git_run(["config", "core.autocrlf", "false"], rp, env)
        commits: list[str] = []
        branches = ["main"]
        for ci in range(5):
            if ci == 2:
                git_run(["checkout", "-b", "side"], rp, env)
                branches.append("side")
            elif ci == 4:
                git_run(["checkout", "main"], rp, env)
            fname = rng.choice(["a.txt", "b.txt", "dir/c.txt", "with space.txt", "bin.dat"])
            if fname == "bin.dat":
                data = bytes(rng.randrange(0, 256) for _ in range(32))
            else:
                data = "".join(f"line-{k}-{rng.randrange(100)}\n" for k in range(rng.randrange(1, 8))).encode("utf-8")
            write_bytes(rp / fname, data)
            git_run(["add", "-A"], rp, env)
            day = 10 + ci
            git_run(
                ["commit", "--allow-empty", "-m", f"rand commit {ri}-{ci}"],
                rp,
                env,
                extra_env={
                    "GIT_AUTHOR_DATE": f"2026-02-{day:02d}T10:00:00+00:00",
                    "GIT_COMMITTER_DATE": f"2026-02-{day:02d}T10:00:00+00:00",
                },
            )
            commits.append(git_run(["rev-parse", "HEAD"], rp, env).stdout.decode().strip())
        write_bytes(rp / "a.txt", b"staged rand\n")
        git_run(["add", "a.txt"], rp, env)
        write_bytes(rp / "b.txt", b"unstaged rand\n")
        repos.append((rp, commits, branches))

    deadline = time.monotonic() + budget_s
    calls = 0
    while time.monotonic() < deadline:
        rp, commits, branches = rng.choice(repos)
        tool = rng.choice(READ_TOOLS)
        args: dict[str, Any] = {"repo_path": str(rp)}
        if tool in ("git_diff_unstaged", "git_diff_staged"):
            args["context_lines"] = rng.choice([0, 1, 3, "3", 3.0, 5])
        elif tool == "git_diff":
            c_a = rng.choice(commits + branches + ["HEAD", "HEAD~1"])
            c_b = rng.choice(commits + branches + ["HEAD"])
            args["target"] = rng.choice([c_a, f"{c_a}..{c_b}", f"{c_a}...{c_b}", f"..{c_b}", f"{c_a}.."])
            args["context_lines"] = rng.choice([0, 3, " 3 "])
        elif tool == "git_diff_summary":
            scope = rng.choice(["unstaged", "staged", "revision"])
            args["scope"] = scope
            if scope == "revision":
                c_a = rng.choice(commits + branches + ["HEAD~1"])
                c_b = rng.choice(commits + branches + ["HEAD"])
                args["target"] = rng.choice([c_a, f"{c_a}..{c_b}"])
        elif tool == "git_log":
            args["max_count"] = rng.choice([1, 2, "3", 5.0, 10])
            if rng.random() < 0.3:
                args["start_timestamp"] = rng.choice(["2026-02-11T00:00:00Z", "2026-02-20T00:00:00Z"])
            if rng.random() < 0.3:
                args["end_timestamp"] = "2026-02-13T23:59:59Z"
        elif tool == "git_show":
            c_a = rng.choice(commits + branches + ["HEAD", "HEAD:a.txt", "HEAD^{tree}", ":/rand commit"])
            args["revision"] = c_a
        elif tool == "git_branch":
            args["branch_type"] = rng.choice(["local", "remote", "all"])
            if rng.random() < 0.3:
                args["contains"] = rng.choice(commits)
            if rng.random() < 0.3:
                args["not_contains"] = rng.choice(commits)
        tr.compare(f"rand#{calls}:{tool}", bloody_tools, official, tool, args)
        calls += 1
    return calls


def main() -> int:
    t0 = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="bloody_tools_git_rand_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        bloody_tools = McpStdioClient([str(resolve_bloody_tools_git())], env)
        official = McpStdioClient(resolve_official_cmd(), env)
        try:
            bloody_tools.initialize()
            official.initialize()
            tr = ParityTracker(td)
            calls = run_random_suite(td, env, bloody_tools, official, tr, budget_s=30.0)
        finally:
            bloody_tools.close()
            official.close()

        elapsed = time.monotonic() - t0
        print(
            f"PARITY_RANDOM summary: calls={calls} exact_ok={tr.exact_ok} both_err={tr.both_err} "
            f"unexpected_diffs={len(tr.unexpected_diffs)} elapsed={elapsed:.1f}s"
        )
        for d in tr.unexpected_diffs[:30]:
            print("UNEXPECTED_DIFF:", d)
        if tr.unexpected_diffs:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
