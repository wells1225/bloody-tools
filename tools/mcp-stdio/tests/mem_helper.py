"""Shared process-tree private memory helper for Bloody Tools tool benchmarks (Python).

Guards against PID reuse by counting a child process only when its creation time is
greater than or equal to its parent's creation time. Excludes conhost.exe on Windows.
Returns both the summed MiB and the list of counted processes so any unexpected process
is immediately visible in test output.
"""

from __future__ import annotations

import ctypes
import os
import subprocess
import sys
from typing import NamedTuple


class ProcMem(NamedTuple):
    pid: int
    name: str
    mib: float


def format_counted_procs(procs: list[ProcMem]) -> str:
    return ", ".join(f"{p.pid}:{p.name}({p.mib:.2f}MiB)" for p in procs)


def _measure_windows_tree(root_pid: int) -> tuple[float, list[ProcMem]]:
    import ctypes.wintypes as wt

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

    class FILETIME(ctypes.Structure):
        _fields_ = [("dwLowDateTime", wt.DWORD), ("dwHighDateTime", wt.DWORD)]

    k32 = ctypes.windll.kernel32
    psapi = ctypes.windll.psapi
    k32.OpenProcess.restype = wt.HANDLE
    k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    k32.CloseHandle.argtypes = [wt.HANDLE]
    k32.GetProcessTimes.argtypes = [
        wt.HANDLE,
        ctypes.POINTER(FILETIME),
        ctypes.POINTER(FILETIME),
        ctypes.POINTER(FILETIME),
        ctypes.POINTER(FILETIME),
    ]
    psapi.GetProcessMemoryInfo.argtypes = [
        wt.HANDLE,
        ctypes.POINTER(PROCESS_MEMORY_COUNTERS_EX),
        wt.DWORD,
    ]

    def query_proc(pid: int) -> tuple[int, int] | None:
        # PROCESS_QUERY_LIMITED_INFORMATION (0x1000) | PROCESS_VM_READ (0x0010)
        h = k32.OpenProcess(0x0400 | 0x0010, False, pid)
        if not h:
            h = k32.OpenProcess(0x1000, False, pid)
        if not h:
            return None
        try:
            ct, et, kt, ut = FILETIME(), FILETIME(), FILETIME(), FILETIME()
            creation = 0
            if k32.GetProcessTimes(h, ctypes.byref(ct), ctypes.byref(et), ctypes.byref(kt), ctypes.byref(ut)):
                creation = (ct.dwHighDateTime << 32) | ct.dwLowDateTime
            pmc = PROCESS_MEMORY_COUNTERS_EX()
            pmc.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX)
            priv = 0
            if psapi.GetProcessMemoryInfo(h, ctypes.byref(pmc), pmc.cb):
                priv = int(pmc.PrivateUsage)
            return creation, priv
        finally:
            k32.CloseHandle(h)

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
            names[pe.th32ProcessID] = pe.szExeFile
            ok = k32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)

    root_info = query_proc(root_pid)
    if root_info is None:
        return 0.0, []
    root_start, root_priv = root_info
    seen = {root_pid}
    queue: list[tuple[int, int]] = [(root_pid, root_start)]
    counted: list[ProcMem] = [
        ProcMem(root_pid, names.get(root_pid, "?"), root_priv / 1048576.0)
    ]
    total_bytes = root_priv

    while queue:
        parent_pid, parent_start = queue.pop(0)
        for ch_pid in children.get(parent_pid, []):
            if ch_pid in seen:
                continue
            ch_name = names.get(ch_pid, "?")
            if ch_name.lower() == "conhost.exe":
                continue
            ch_info = query_proc(ch_pid)
            if ch_info is None:
                continue
            ch_start, ch_priv = ch_info
            # Guard against Windows PID reuse: child must have started at or after its parent.
            if parent_start > 0 and ch_start > 0 and ch_start < parent_start:
                continue
            seen.add(ch_pid)
            total_bytes += ch_priv
            counted.append(ProcMem(ch_pid, ch_name, ch_priv / 1048576.0))
            queue.append((ch_pid, ch_start))

    return total_bytes / 1048576.0, counted


def _measure_linux_tree(root_pid: int) -> tuple[float, list[ProcMem]]:
    def read_proc(pid: int) -> tuple[int, str, int, int]:
        with open(f"/proc/{pid}/stat", "r", encoding="utf-8") as f:
            stat = f.read()
        rp = stat.rfind(")")
        name = stat[stat.find("(") + 1 : rp]
        fields = stat[rp + 2 :].split()
        ppid = int(fields[1])
        start_ticks = int(fields[19])
        priv = 0
        try:
            with open(f"/proc/{pid}/smaps_rollup", "r", encoding="utf-8") as f:
                for line in f:
                    if line.startswith(("Private_Clean:", "Private_Dirty:")):
                        priv += int(line.split()[1]) * 1024
        except OSError:
            pass
        return ppid, name, start_ticks, priv

    by_pid: dict[int, tuple[int, str, int, int]] = {}
    children: dict[int, list[int]] = {}
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        pid = int(entry)
        try:
            info = read_proc(pid)
            by_pid[pid] = info
            children.setdefault(info[0], []).append(pid)
        except OSError:
            pass

    if root_pid not in by_pid:
        return 0.0, []
    seen = {root_pid}
    queue = [root_pid]
    counted: list[ProcMem] = []
    total_bytes = 0
    while queue:
        pid = queue.pop(0)
        _ppid, name, start_ticks, priv = by_pid[pid]
        total_bytes += priv
        counted.append(ProcMem(pid, name, priv / 1048576.0))
        for ch_pid in children.get(pid, []):
            if ch_pid in seen or ch_pid not in by_pid:
                continue
            if by_pid[ch_pid][2] < start_ticks:
                continue
            seen.add(ch_pid)
            queue.append(ch_pid)
    return total_bytes / 1048576.0, counted


def _measure_mac_tree(root_pid: int) -> tuple[float, list[ProcMem]]:
    import datetime

    out = subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss=,lstart=,comm="], text=True)
    by_pid: dict[int, tuple[int, str, float, int]] = {}
    children: dict[int, list[int]] = {}
    for line in out.splitlines():
        parts = line.strip().split()
        if len(parts) < 9:
            continue
        pid, ppid, rss_kb = int(parts[0]), int(parts[1]), int(parts[2])
        start_str = " ".join(parts[3:8])
        name = " ".join(parts[8:])
        try:
            start_ts = datetime.datetime.strptime(start_str, "%a %b %d %H:%M:%S %Y").timestamp()
        except ValueError:
            start_ts = 0.0
        by_pid[pid] = (ppid, name, start_ts, rss_kb * 1024)
        children.setdefault(ppid, []).append(pid)

    if root_pid not in by_pid:
        return 0.0, []
    seen = {root_pid}
    queue = [root_pid]
    counted: list[ProcMem] = []
    total_bytes = 0
    while queue:
        pid = queue.pop(0)
        _ppid, name, start_ts, rss_bytes = by_pid[pid]
        total_bytes += rss_bytes
        counted.append(ProcMem(pid, name, rss_bytes / 1048576.0))
        for ch_pid in children.get(pid, []):
            if ch_pid in seen or ch_pid not in by_pid:
                continue
            if start_ts > 0 and by_pid[ch_pid][2] > 0 and by_pid[ch_pid][2] < start_ts:
                continue
            seen.add(ch_pid)
            queue.append(ch_pid)
    return total_bytes / 1048576.0, counted


def measure_process_tree(root_pid: int) -> tuple[float, list[ProcMem]]:
    if os.name == "nt":
        return _measure_windows_tree(root_pid)
    if sys.platform.startswith("linux"):
        return _measure_linux_tree(root_pid)
    return _measure_mac_tree(root_pid)
