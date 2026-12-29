"""Speed and whole-process-tree memory benchmark: brisk-git vs official mcp-server-git (plain python) vs bare git.

Run ALONE (no other heavy build or test work running).
Measures (taking turns):
- Ready time (spawn -> initialize + tools/list)
- Idle private memory after 10 s (whole process tree, excluding conhost.exe)
- Private memory after 1,000 real tool calls (whole process tree)
- Median latency per tool for all 8 read-only tools on:
  (a) a small repository (10 files, 5 commits)
  (b) a large repository (5,000 tracked files, 2 commits)
  alongside running the equivalent bare `git` command(s) alone to show wrapper cost.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wt
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

from mcp_client import (
    McpStdioClient,
    extract_tool_outcome,
    git_run,
    make_isolated_env,
    resolve_brisk_git,
    resolve_official_cmd,
)

# --- Windows whole-process-tree private memory (PrivateUsage, excluding conhost.exe) ---

if os.name == "nt":
    TH32CS_SNAPPROCESS = 0x00000002
    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    PROCESS_VM_READ = 0x0010

    class PROCESSENTRY32W(ctypes.Structure):
        _fields_ = [
            ("dwSize", wt.DWORD),
            ("cntUsage", wt.DWORD),
            ("th32ProcessID", wt.DWORD),
            ("th32DefaultHeapID", ctypes.c_size_t),
            ("th32ModuleID", wt.DWORD),
            ("cntThreads", wt.DWORD),
            ("th32ParentProcessID", wt.DWORD),
            ("pcPriClassBase", wt.LONG),
            ("dwFlags", wt.DWORD),
            ("szExeFile", wt.WCHAR * 260),
        ]

    class PROCESS_MEMORY_COUNTERS_EX(ctypes.Structure):
        _fields_ = [
            ("cb", wt.DWORD),
            ("PageFaultCount", wt.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
        ]

    _k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _psapi = ctypes.WinDLL("psapi", use_last_error=True)
    _k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    _k32.OpenProcess.restype = wt.HANDLE
    _k32.CloseHandle.argtypes = [wt.HANDLE]
    _k32.CloseHandle.restype = wt.BOOL
    _k32.GetProcessTimes.argtypes = [
        wt.HANDLE,
        ctypes.POINTER(wt.FILETIME),
        ctypes.POINTER(wt.FILETIME),
        ctypes.POINTER(wt.FILETIME),
        ctypes.POINTER(wt.FILETIME),
    ]
    _k32.GetProcessTimes.restype = wt.BOOL
    _psapi.GetProcessMemoryInfo.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESS_MEMORY_COUNTERS_EX), wt.DWORD]
    _psapi.GetProcessMemoryInfo.restype = wt.BOOL

    def _win_proc_info(pid: int) -> tuple[int, int] | None:
        """Return (creation_filetime_100ns, private_bytes) or None."""
        h = _k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, False, pid)
        if not h:
            h = _k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            return None
        try:
            ct, et, kt, ut = wt.FILETIME(), wt.FILETIME(), wt.FILETIME(), wt.FILETIME()
            if not _k32.GetProcessTimes(h, ctypes.byref(ct), ctypes.byref(et), ctypes.byref(kt), ctypes.byref(ut)):
                return None
            ctime = (ct.dwHighDateTime << 32) | ct.dwLowDateTime
            pmc = PROCESS_MEMORY_COUNTERS_EX()
            pmc.cb = ctypes.sizeof(pmc)
            if not _psapi.GetProcessMemoryInfo(h, ctypes.byref(pmc), pmc.cb):
                return None
            return ctime, int(pmc.PrivateUsage)
        finally:
            _k32.CloseHandle(h)

    def tree_private_mib(root_pid: int) -> tuple[float, int]:
        """Return (total_private_mib, process_count) for `root_pid` and live descendants (excluding conhost.exe)."""
        root_info = _win_proc_info(root_pid)
        if root_info is None:
            return 0.0, 0
        root_ctime, root_priv = root_info

        snap = _k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
        if snap == wt.HANDLE(-1).value:
            return root_priv / (1024 * 1024), 1
        children_by_ppid: dict[int, list[tuple[int, str]]] = {}
        try:
            entry = PROCESSENTRY32W()
            entry.dwSize = ctypes.sizeof(entry)
            ok = _k32.Process32FirstW(snap, ctypes.byref(entry))
            while ok:
                children_by_ppid.setdefault(entry.th32ParentProcessID, []).append(
                    (entry.th32ProcessID, entry.szExeFile.lower())
                )
                ok = _k32.Process32NextW(snap, ctypes.byref(entry))
        finally:
            _k32.CloseHandle(snap)

        total = root_priv
        count = 1
        stack = [(root_pid, root_ctime)]
        visited = {root_pid}
        while stack:
            ppid, pctime = stack.pop()
            for cpid, exe in children_by_ppid.get(ppid, ()):
                if cpid in visited or exe == "conhost.exe":
                    continue
                visited.add(cpid)
                cinfo = _win_proc_info(cpid)
                if cinfo is None:
                    continue
                cctime, cpriv = cinfo
                # Creation-time check prevents PID-reuse false positives
                if cctime >= pctime:
                    total += cpriv
                    count += 1
                    stack.append((cpid, cctime))
        return total / (1024 * 1024), count
else:
    def tree_private_mib(root_pid: int) -> tuple[float, int]:
        # Fallback for POSIX
        out = subprocess.run(["ps", "-eo", "pid=,ppid=,rss="], capture_output=True, text=True).stdout
        kids: dict[int, list[int]] = {}
        rss_kb: dict[int, int] = {}
        for line in out.splitlines():
            parts = line.split()
            if len(parts) == 3:
                p, pp, r = int(parts[0]), int(parts[1]), int(parts[2])
                kids.setdefault(pp, []).append(p)
                rss_kb[p] = r
        total = 0
        count = 0
        stack = [root_pid]
        seen: set[int] = set()
        while stack:
            p = stack.pop()
            if p in seen or p not in rss_kb:
                continue
            seen.add(p)
            total += rss_kb[p]
            count += 1
            stack.extend(kids.get(p, ()))
        return total / 1024.0, count


def build_small_repo(td: Path, env: dict[str, str]) -> Path:
    r = td / "repo_small"
    r.mkdir()
    git_run(["init", "-b", "main"], r, env)
    git_run(["config", "core.autocrlf", "false"], r, env)
    for ci in range(5):
        for fi in range(10):
            (r / f"file_{fi}.txt").write_text(f"commit {ci} file {fi}\n" * 8, encoding="utf-8")
        git_run(["add", "-A"], r, env)
        git_run(["commit", "-m", f"commit {ci}"], r, env)
    git_run(["branch", "other", "HEAD~2"], r, env)
    (r / "file_0.txt").write_text("staged modification\n" * 8, encoding="utf-8")
    git_run(["add", "file_0.txt"], r, env)
    (r / "file_1.txt").write_text("unstaged modification\n" * 8, encoding="utf-8")
    return r


def build_5000_file_repo(td: Path, env: dict[str, str]) -> Path:
    r = td / "repo_5000"
    r.mkdir()
    git_run(["init", "-b", "main"], r, env)
    git_run(["config", "core.autocrlf", "false"], r, env)
    # 50 directories x 100 files = 5,000 tracked files
    for d in range(50):
        sub = r / f"d{d:02d}"
        sub.mkdir()
        for f in range(100):
            (sub / f"f{f:03d}.txt").write_bytes(f"dir {d} file {f}\nline two\n".encode("utf-8"))
    git_run(["add", "."], r, env)
    git_run(["commit", "-m", "initial 5000 files"], r, env)
    (r / "d00" / "f000.txt").write_bytes(b"dir 0 file 0 updated\nline two\n")
    (r / "d25" / "f050.txt").write_bytes(b"dir 25 file 50 updated\nline two\n")
    git_run(["add", "d00/f000.txt", "d25/f050.txt"], r, env)
    git_run(["commit", "-m", "second commit"], r, env)
    # Staged & unstaged edits
    (r / "d10" / "f010.txt").write_bytes(b"staged change\nline two\n")
    git_run(["add", "d10/f010.txt"], r, env)
    (r / "d20" / "f020.txt").write_bytes(b"unstaged change\nline two\n")
    return r


def measure_ready_and_idle(argv: list[str], env: dict[str, str], rounds: int = 5) -> tuple[float, float, int]:
    ready_ms: list[float] = []
    idle_mib = 0.0
    idle_procs = 0
    for i in range(rounds):
        t0 = time.perf_counter()
        c = McpStdioClient(argv, env)
        try:
            c.initialize()
            c.list_tools()
            dt = (time.perf_counter() - t0) * 1000.0
            ready_ms.append(dt)
            if i == rounds - 1:
                time.sleep(10.0)
                idle_mib, idle_procs = tree_private_mib(c.proc.pid)
        finally:
            c.close()
    return statistics.median(ready_ms), idle_mib, idle_procs


def run_bare_git_for_tool(tool: str, repo: Path, env: dict[str, str]) -> float:
    t0 = time.perf_counter()
    if tool == "git_status":
        git_run(["-c", "core.quotepath=false", "status", "--ignore-submodules=dirty"], repo, env)
    elif tool == "git_diff_unstaged":
        git_run(["-c", "core.quotepath=false", "diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty", "--unified=3"], repo, env)
    elif tool == "git_diff_staged":
        git_run(["-c", "core.quotepath=false", "diff", "--no-ext-diff", "--no-textconv", "--unified=3", "--cached"], repo, env)
    elif tool == "git_diff":
        git_run(["-c", "core.quotepath=false", "diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty", "--unified=3", "HEAD~1", "--"], repo, env)
    elif tool == "git_diff_summary":
        git_run(["-c", "core.quotepath=false", "diff", "--no-ext-diff", "--no-textconv", "--numstat", "-z", "--ignore-submodules=dirty", "HEAD~1", "--"], repo, env)
    elif tool == "git_log":
        git_run(["-c", "i18n.logOutputEncoding=UTF-8", "log", "-z", "--no-color", "--no-show-signature", "--max-count=10", "--format=%H%x00%an%x00%ai%x00%B"], repo, env)
    elif tool == "git_show":
        git_run(["cat-file", "-t", "HEAD"], repo, env)
        git_run(["-c", "core.quotepath=false", "-c", "diff.mnemonicPrefix=false", "-c", "diff.noprefix=false", "log", "-1", "--first-parent", "-m", "--abbrev=40", "--full-index", "-M", "-p", "--no-ext-diff", "--no-textconv", "--no-color", "--no-show-signature", "--format=%H%x00%an%x00%ae%x00%ai%x00%B%x00", "HEAD"], repo, env)
    elif tool == "git_branch":
        git_run(["for-each-ref", "--format=%(refname)", "refs/heads/", "refs/remotes/"], repo, env)
    return (time.perf_counter() - t0) * 1000.0


def tool_call_specs(repo: Path) -> list[tuple[str, dict[str, Any]]]:
    rp = str(repo)
    return [
        ("git_status", {"repo_path": rp}),
        ("git_diff_unstaged", {"repo_path": rp}),
        ("git_diff_staged", {"repo_path": rp}),
        ("git_diff", {"repo_path": rp, "target": "HEAD~1"}),
        ("git_diff_summary", {"repo_path": rp, "scope": "revision", "target": "HEAD~1"}),
        ("git_log", {"repo_path": rp, "max_count": 10}),
        ("git_show", {"repo_path": rp, "revision": "HEAD"}),
        ("git_branch", {"repo_path": rp, "branch_type": "all"}),
    ]


def benchmark_repo(
    label: str,
    repo: Path,
    brisk: McpStdioClient,
    official: McpStdioClient,
    env: dict[str, str],
    reps: int = 5,
) -> dict[str, tuple[float, float, float]]:
    specs = tool_call_specs(repo)
    # Warm up once
    for t, a in specs:
        assert extract_tool_outcome(brisk.call_tool(t, a))[0] == "ok"
        assert extract_tool_outcome(official.call_tool(t, a))[0] == "ok"
        run_bare_git_for_tool(t, repo, env)

    results: dict[str, tuple[float, float, float]] = {}
    for t, a in specs:
        b_ms: list[float] = []
        o_ms: list[float] = []
        g_ms: list[float] = []
        for i in range(reps):
            # Alternate order across repetitions
            order = ("b", "o", "g") if i % 2 == 0 else ("o", "b", "g")
            for who in order:
                if who == "b":
                    t0 = time.perf_counter()
                    r = brisk.call_tool(t, a)
                    b_ms.append((time.perf_counter() - t0) * 1000.0)
                    assert extract_tool_outcome(r)[0] == "ok"
                elif who == "o":
                    t0 = time.perf_counter()
                    r = official.call_tool(t, a)
                    o_ms.append((time.perf_counter() - t0) * 1000.0)
                    assert extract_tool_outcome(r)[0] == "ok"
                else:
                    g_ms.append(run_bare_git_for_tool(t, repo, env))
        results[t] = (statistics.median(b_ms), statistics.median(o_ms), statistics.median(g_ms))
        print(
            f"PERF {label} {t:18s}: brisk={results[t][0]:6.2f} ms | "
            f"official={results[t][1]:6.2f} ms | bare_git={results[t][2]:6.2f} ms | "
            f"brisk_overhead={results[t][0] - results[t][2]:+6.2f} ms"
        )
    return results


def measure_after_1000_calls(
    label: str, client: McpStdioClient, repo: Path
) -> tuple[float, int, float]:
    rp = str(repo)
    t0 = time.perf_counter()
    for i in range(1000):
        # 200 real git_branch calls + 800 fast git_diff guard calls = 1,000 MCP tool calls
        if i % 5 == 0:
            r = client.call_tool("git_branch", {"repo_path": rp, "branch_type": "local"})
            assert extract_tool_outcome(r)[0] == "ok"
        else:
            r = client.call_tool("git_diff", {"repo_path": rp, "target": "-p"})
            assert extract_tool_outcome(r)[0] == "tool_error"
    elapsed = time.perf_counter() - t0
    mib, procs = tree_private_mib(client.proc.pid)
    print(f"PERF after_1000_calls {label:8s}: private={mib:.2f} MiB (procs={procs}, elapsed={elapsed:.2f}s)")
    return mib, procs, elapsed


def main() -> int:
    t0 = time.monotonic()
    brisk_argv = [str(resolve_brisk_git())]
    official_argv = resolve_official_cmd()

    with tempfile.TemporaryDirectory(prefix="brisk_git_perf_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        small_repo = build_small_repo(td, env)
        large_repo = build_5000_file_repo(td, env)

        # Ready + 10s idle memory (taking turns: brisk ready rounds, official ready rounds)
        b_ready, b_idle, b_idle_p = measure_ready_and_idle(brisk_argv, env, rounds=5)
        o_ready, o_idle, o_idle_p = measure_ready_and_idle(official_argv, env, rounds=5)
        print(f"PERF ready_ms:  brisk={b_ready:.2f} ms | official={o_ready:.2f} ms")
        print(f"PERF idle_10s:  brisk={b_idle:.2f} MiB (procs={b_idle_p}) | official={o_idle:.2f} MiB (procs={o_idle_p})")

        brisk = McpStdioClient(brisk_argv, env)
        official = McpStdioClient(official_argv, env)
        try:
            brisk.initialize()
            official.initialize()
            benchmark_repo("small", small_repo, brisk, official, env, reps=5)
            benchmark_repo("5000f", large_repo, brisk, official, env, reps=5)
            measure_after_1000_calls("brisk", brisk, small_repo)
            measure_after_1000_calls("official", official, small_repo)
        finally:
            brisk.close()
            official.close()

    print(f"PERF summary: done elapsed={time.monotonic() - t0:.1f}s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
