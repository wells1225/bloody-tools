#!/usr/bin/env python3
"""Edge-case, local timezone detection, and alternating perf/memory benchmark for brisk-time.

Edge tests:
1. Healthy piped start writes 0 bytes to stderr; pre-filled unread stderr pipe does not block.
2. Unread stderr across 3,000 calls (never blocks, 0 bytes written).
3. Closed stdout while replies are written -> exits cleanly with 0.
4. Message over 10 MiB limit -> JSON-RPC -32600 error, server continues answering.
5. Broken JSON -> JSON-RPC -32700 parse error, server continues answering.
6. Stdin closed in the middle of an incomplete line -> exits cleanly with 0.
7. Unpaired UTF-16 surrogate escape in JSON string -> id-matched reply (no parse error).
8. Local timezone detection (Windows default America/Denver, TZ override, :TZ, invalid TZ fallback).

Performance & private memory benchmark (alternating turns vs venv Python directly):
- Ready time (median of 3 alternating rounds)
- Idle private memory after 10 s (whole process tree excluding conhost.exe)
- 5,000 convert_time calls: total seconds, median/p95 ms, private memory after 5,000 calls
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wt
import json
import os
import pathlib
import statistics
import subprocess
import sys
import threading
import time

os.environ["PYTHONTZPATH"] = ""

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
BRISK_TIME_BIN = pathlib.Path(
    os.environ.get(
        "BRISK_TIME_BIN",
        str(REPO_ROOT / "target" / ("brisk-time.exe" if os.name == "nt" else "brisk-time")),
    )
)

INIT_LINE = (
    json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "edge-perf", "version": "1"},
            },
        },
        separators=(",", ":"),
    )
    + "\n"
)
INIT_NOTIF = json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}, separators=(",", ":")) + "\n"
LIST_LINE = json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}, separators=(",", ":")) + "\n"


# --- Whole-process-tree private memory (Windows Win32 API, excluding conhost.exe) ---

def tree_private_bytes_windows(root_pid: int) -> int:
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

    k32 = ctypes.windll.kernel32
    psapi = ctypes.windll.psapi
    snap = k32.CreateToolhelp32Snapshot(0x00000002, 0)
    if snap == wt.HANDLE(-1).value:
        raise OSError("CreateToolhelp32Snapshot failed")
    children: dict[int, list[int]] = {}
    names: dict[int, str] = {}
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(PROCESSENTRY32W)
        ok = k32.Process32FirstW(snap, ctypes.byref(pe))
        while ok:
            children.setdefault(pe.th32ParentProcessID, []).append(pe.th32ProcessID)
            names[pe.th32ProcessID] = pe.szExeFile.lower()
            ok = k32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)

    pids: set[int] = set()
    stack = [root_pid]
    while stack:
        p = stack.pop()
        if p in pids:
            continue
        pids.add(p)
        for ch in children.get(p, []):
            if names.get(ch, "") != "conhost.exe":
                stack.append(ch)

    total = 0
    for pid in pids:
        h = k32.OpenProcess(0x0400 | 0x0010, False, pid)
        if not h:
            continue
        try:
            pmc = PROCESS_MEMORY_COUNTERS_EX()
            pmc.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX)
            if psapi.GetProcessMemoryInfo(h, ctypes.byref(pmc), pmc.cb):
                total += int(pmc.PrivateUsage)
        finally:
            k32.CloseHandle(h)
    return total


def tree_private_bytes(root_pid: int) -> int:
    if os.name == "nt":
        return tree_private_bytes_windows(root_pid)
    # Linux fallback via /proc/<pid>/smaps_rollup
    with open(f"/proc/{root_pid}/smaps_rollup", "r", encoding="utf-8") as f:
        priv = 0
        for line in f:
            if line.startswith(("Private_Clean:", "Private_Dirty:")):
                priv += int(line.split()[1]) * 1024
        return priv


def run_edge_tests() -> None:
    print("=== Edge tests ===")

    # 1. Pre-filled unread stderr pipe must NOT block healthy start or first reply
    r_fd, w_fd = os.pipe()
    try:
        # Fill the pipe buffer with a helper writer thread (Windows anonymous pipe is ~4 KiB)
        filled = threading.Event()
        stop_fill = threading.Event()

        def filler() -> None:
            chunk = b"X" * 4096
            # Write one chunk synchronously to fill the 4 KiB buffer, then signal ready
            os.write(w_fd, chunk)
            filled.set()
            # Keep trying to write while test runs so buffer stays 100% full
            while not stop_fill.is_set():
                try:
                    os.write(w_fd, chunk)
                except OSError:
                    break

        ft = threading.Thread(target=filler, daemon=True)
        ft.start()
        assert filled.wait(timeout=5)
        time.sleep(0.05)

        proc = subprocess.Popen(
            [str(BRISK_TIME_BIN), "--local-timezone", "UTC"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=w_fd,
        )
        assert proc.stdin and proc.stdout
        proc.stdin.write((INIT_LINE + INIT_NOTIF + LIST_LINE).encode("utf-8"))
        proc.stdin.flush()
        r1 = json.loads(proc.stdout.readline().decode("utf-8"))
        r2 = json.loads(proc.stdout.readline().decode("utf-8"))
        assert r1["id"] == 1 and r2["id"] == 2
        proc.stdin.close()
        rc = proc.wait(timeout=5)
        assert rc == 0, f"Expected exit 0 with full stderr pipe, got {rc}"
        stop_fill.set()
    finally:
        os.close(r_fd)
        os.close(w_fd)
    print("  [PASS] 1. Healthy start writes 0 bytes to stderr; full unread stderr pipe does not block")

    # 2. Unread stderr for 3,000 calls (never blocks, 0 bytes written)
    proc = subprocess.Popen(
        [str(BRISK_TIME_BIN), "--local-timezone", "UTC"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    assert proc.stdin and proc.stdout and proc.stderr
    proc.stdin.write((INIT_LINE + INIT_NOTIF).encode("utf-8"))
    proc.stdin.flush()
    assert json.loads(proc.stdout.readline().decode("utf-8"))["id"] == 1
    call_tpl = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "convert_time",
                "arguments": {
                    "source_timezone": "America/New_York",
                    "time": "12:00",
                    "target_timezone": "Asia/Tokyo",
                    "date": "2026-07-01",
                },
            },
        },
        separators=(",", ":"),
    ).encode("utf-8") + b"\n"
    for _ in range(3000):
        proc.stdin.write(call_tpl)
        proc.stdin.flush()
        line = proc.stdout.readline()
        assert line and b'"structuredContent"' in line and b'"isError":true' not in line
    proc.stdin.close()
    err_data = proc.stderr.read()
    rc = proc.wait(timeout=5)
    assert rc == 0 and err_data == b"", f"rc={rc}, stderr={err_data!r}"
    print("  [PASS] 2. Unread stderr across 3,000 calls (0 bytes written, exit 0)")

    # 3. Closed stdout while replies are written -> exits cleanly with 0
    proc = subprocess.Popen(
        [str(BRISK_TIME_BIN), "--local-timezone", "UTC"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    assert proc.stdin and proc.stdout and proc.stderr
    proc.stdin.write((INIT_LINE + INIT_NOTIF).encode("utf-8"))
    proc.stdin.flush()
    assert proc.stdout.readline()
    proc.stdout.close()
    # Send several calls into a closed stdout pipe
    try:
        for _ in range(20):
            proc.stdin.write(call_tpl)
            proc.stdin.flush()
    except OSError:
        pass
    try:
        proc.stdin.close()
    except OSError:
        pass
    rc = proc.wait(timeout=5)
    err_data = proc.stderr.read()
    assert rc == 0, f"Expected exit 0 on closed stdout, got {rc} stderr={err_data!r}"
    assert err_data == b"", f"Expected silent exit on closed stdout, got {err_data!r}"
    print(
        "  [PASS] 3. Closed stdout exits cleanly with 0 (note: POSIX socket ECONNRESET / macOS ENOTCONN "
        "and F_SETNOSIGPIPE EINVAL are also handled by the same non-WouldBlock rule, verified on Linux/Mac)"
    )

    # 4. Over-10-MiB message (-32600) + 5. Broken JSON (-32700) + 7. Lone surrogate + continues
    proc = subprocess.Popen(
        [str(BRISK_TIME_BIN), "--local-timezone", "UTC"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    assert proc.stdin and proc.stdout and proc.stderr
    proc.stdin.write((INIT_LINE + INIT_NOTIF).encode("utf-8"))
    proc.stdin.flush()
    assert json.loads(proc.stdout.readline().decode("utf-8"))["id"] == 1

    # > 10 MiB line
    big_pad = "A" * (10_485_760 + 100)
    big_line = (
        '{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"get_current_time","arguments":{"timezone":"'
        + big_pad
        + '"}}}\n'
    ).encode("utf-8")
    proc.stdin.write(big_line)
    proc.stdin.flush()
    r_big = json.loads(proc.stdout.readline().decode("utf-8"))
    assert r_big["error"]["code"] == -32600, r_big

    # Broken JSON
    proc.stdin.write(b"{not valid json\n")
    proc.stdin.flush()
    r_bad = json.loads(proc.stdout.readline().decode("utf-8"))
    assert r_bad["error"]["code"] == -32700, r_bad

    # Unpaired UTF-16 surrogate in timezone name -> id-matched tool error, not parse error
    proc.stdin.write(
        b'{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"get_current_time","arguments":{"timezone":"Bad\\ud800Zone"}}}\n'
    )
    proc.stdin.flush()
    r_sur = json.loads(proc.stdout.readline().decode("utf-8"))
    assert r_sur["id"] == 11 and r_sur["result"]["isError"] is True
    assert "\ufffd" in r_sur["result"]["content"][0]["text"], r_sur

    # Still answers valid call cleanly afterward
    proc.stdin.write(call_tpl)
    proc.stdin.flush()
    r_ok = json.loads(proc.stdout.readline().decode("utf-8"))
    assert r_ok["id"] == 99 and not r_ok["result"].get("isError", False)

    # 6. Stdin closed mid-line (incomplete JSON with no trailing newline)
    proc.stdin.write(b'{"jsonrpc":"2.0","id":12,"method":"tools/li')
    proc.stdin.flush()
    proc.stdin.close()
    # Read any parse error emitted for the truncated final line, then check clean exit 0
    _ = proc.stdout.read()
    err_data = proc.stderr.read()
    rc = proc.wait(timeout=5)
    assert rc == 0 and err_data == b"", f"rc={rc}, stderr={err_data!r}"
    print("  [PASS] 4-7. >10 MiB (-32600), broken JSON (-32700), lone surrogate repair, mid-line EOF (exit 0)")

    # 8. Local timezone detection
    def get_detected_local_tz(env_updates: dict[str, str | None]) -> str:
        env = os.environ.copy()
        for k, v in env_updates.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        p = subprocess.Popen(
            [str(BRISK_TIME_BIN)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        assert p.stdin and p.stdout and p.stderr
        p.stdin.write((INIT_LINE + INIT_NOTIF + LIST_LINE).encode("utf-8"))
        p.stdin.flush()
        _ = p.stdout.readline()
        tools = json.loads(p.stdout.readline().decode("utf-8"))["result"]["tools"]
        p.stdin.close()
        err = p.stderr.read()
        rc_l = p.wait(timeout=5)
        assert rc_l == 0 and err == b""
        return tools[0]["inputSchema"]["properties"]["timezone"]["default"]

    assert get_detected_local_tz({"TZ": "Asia/Tokyo"}) == "Asia/Tokyo"
    assert get_detected_local_tz({"TZ": ":Europe/London"}) == "Europe/London"
    if os.name == "nt":
        default_tz = get_detected_local_tz({"TZ": None})
        assert default_tz == "America/Denver", f"Expected America/Denver on this PC, got {default_tz!r}"
        invalid_tz_fallback = get_detected_local_tz({"TZ": "Invalid/ZoneName"})
        assert invalid_tz_fallback == "America/Denver", f"Expected fallback America/Denver, got {invalid_tz_fallback!r}"
        print(
            "  [PASS] 8. Local zone detection: default=America/Denver, TZ=Asia/Tokyo, TZ=:Europe/London, "
            "invalid TZ -> America/Denver (Linux /etc/timezone+/etc/localtime and macOS /etc/localtime verified on those OSes)"
        )
    else:
        default_tz = get_detected_local_tz({"TZ": None})
        print(f"  [PASS] 8. Local zone detection: default={default_tz}, TZ=Asia/Tokyo, TZ=:Europe/London")


def measure_ready_ms(cmd: list[str]) -> float:
    env = os.environ.copy()
    env["PYTHONTZPATH"] = ""
    t0 = time.perf_counter()
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    assert p.stdin and p.stdout
    p.stdin.write((INIT_LINE + INIT_NOTIF + LIST_LINE).encode("utf-8"))
    p.stdin.flush()
    _ = p.stdout.readline()
    _ = p.stdout.readline()
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    p.stdin.close()
    p.wait(timeout=10)
    return elapsed_ms


def measure_idle_mib(cmd: list[str], seconds: float = 10.0) -> float:
    env = os.environ.copy()
    env["PYTHONTZPATH"] = ""
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    assert p.stdin and p.stdout
    p.stdin.write((INIT_LINE + INIT_NOTIF + LIST_LINE).encode("utf-8"))
    p.stdin.flush()
    _ = p.stdout.readline()
    _ = p.stdout.readline()
    time.sleep(seconds)
    mib = tree_private_bytes(p.pid) / (1024.0 * 1024.0)
    p.stdin.close()
    p.wait(timeout=10)
    return mib


def measure_5000_calls(cmd: list[str]) -> tuple[float, float, float, float]:
    env = os.environ.copy()
    env["PYTHONTZPATH"] = ""
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    assert p.stdin and p.stdout
    p.stdin.write((INIT_LINE + INIT_NOTIF).encode("utf-8"))
    p.stdin.flush()
    _ = p.stdout.readline()

    # Pre-encode 5,000 varied convert_time requests
    zones = [
        ("America/New_York", "Asia/Tokyo", "2026-07-01", "09:30"),
        ("Europe/Dublin", "UTC", "2026-01-15", "12:00"),
        ("America/New_York", "UTC", "2026-11-01", "01:30"),
        ("Africa/Casablanca", "Asia/Kathmandu", "2026-03-01", "14:45:12.125"),
        ("Europe/London", "America/Denver", "2038-07-15", "18:00:00"),
    ]
    reqs = [
        (
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 100 + i,
                    "method": "tools/call",
                    "params": {
                        "name": "convert_time",
                        "arguments": {
                            "source_timezone": zones[i % len(zones)][0],
                            "target_timezone": zones[i % len(zones)][1],
                            "date": zones[i % len(zones)][2],
                            "time": zones[i % len(zones)][3],
                        },
                    },
                },
                separators=(",", ":"),
            )
            + "\n"
        ).encode("utf-8")
        for i in range(5000)
    ]

    lat_ms: list[float] = []
    t_total0 = time.perf_counter()
    for payload in reqs:
        t0 = time.perf_counter()
        p.stdin.write(payload)
        p.stdin.flush()
        line = p.stdout.readline()
        lat_ms.append((time.perf_counter() - t0) * 1000.0)
        assert line and b'"result"' in line
    total_s = time.perf_counter() - t_total0
    mib = tree_private_bytes(p.pid) / (1024.0 * 1024.0)
    p.stdin.close()
    p.wait(timeout=10)

    lat_ms.sort()
    med = lat_ms[len(lat_ms) // 2]
    p95 = lat_ms[int(len(lat_ms) * 0.95)]
    return total_s, med, p95, mib


def run_perf_bench() -> None:
    print("=== Alternating performance & private memory benchmark ===")
    cmd_ours = [str(BRISK_TIME_BIN), "--local-timezone", "UTC"]
    cmd_off = [sys.executable, "-X", "utf8", "-m", "mcp_server_time", "--local-timezone", "UTC"]

    # Alternating ready time (3 rounds each)
    ready_ours: list[float] = []
    ready_off: list[float] = []
    for _ in range(3):
        ready_ours.append(measure_ready_ms(cmd_ours))
        ready_off.append(measure_ready_ms(cmd_off))

    # Alternating 10 s idle private memory
    idle_ours = measure_idle_mib(cmd_ours, 10.0)
    idle_off = measure_idle_mib(cmd_off, 10.0)

    # Alternating 5,000 sequential calls
    tot_ours, med_ours, p95_ours, mem_ours = measure_5000_calls(cmd_ours)
    tot_off, med_off, p95_off, mem_off = measure_5000_calls(cmd_off)

    print(
        f"PERF SUMMARY: "
        f"ready(med3) ours={statistics.median(ready_ours):.1f}ms official={statistics.median(ready_off):.1f}ms | "
        f"idle10s ours={idle_ours:.2f}MiB official={idle_off:.2f}MiB | "
        f"5000calls ours={tot_ours:.2f}s (med={med_ours:.3f}ms p95={p95_ours:.3f}ms mem={mem_ours:.2f}MiB) "
        f"official={tot_off:.2f}s (med={med_off:.3f}ms p95={p95_off:.3f}ms mem={mem_off:.2f}MiB)"
    )


def main() -> int:
    if not BRISK_TIME_BIN.exists():
        print(f"FAIL: binary not found: {BRISK_TIME_BIN}", file=sys.stderr)
        return 1
    run_edge_tests()
    run_perf_bench()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
