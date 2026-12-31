// Shared process-tree private memory helper for Bloody Tools tool benchmarks (Node.js).
//
// Guards against PID reuse by counting a child process only when its creation time is
// greater than or equal to its parent's creation time. Excludes conhost.exe on Windows.
// Returns both the summed MiB and the list of counted processes so any unexpected process
// is immediately visible in test output.
import { execFileSync } from "node:child_process";
import fs from "node:fs";

function readLinuxProc(pid) {
  const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
  const rp = stat.lastIndexOf(")");
  const name = stat.slice(stat.indexOf("(") + 1, rp);
  const fields = stat.slice(rp + 2).split(" ");
  const ppid = Number(fields[1]);
  const startTicks = BigInt(fields[19]);
  let privBytes = 0;
  try {
    const txt = fs.readFileSync(`/proc/${pid}/smaps_rollup`, "utf8");
    const kb = (k) => [...txt.matchAll(new RegExp(`^${k}:\\s+(\\d+)`, "gm"))].reduce((n, m) => n + Number(m[1]), 0);
    privBytes = (kb("Private_Clean") + kb("Private_Dirty")) * 1024;
  } catch {
    privBytes = 0;
  }
  return { pid, ppid, name, startKey: startTicks, bytes: privBytes };
}

function measureWindowsTrees(rootPids) {
  const psScript = [
    "$rows = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,PrivatePageCount,Name,CreationDate | ForEach-Object {",
    "  $ticks = if ($_.CreationDate) { $_.CreationDate.ToUniversalTime().Ticks } else { 0L }",
    "  [PSCustomObject]@{ pid = [int]$_.ProcessId; ppid = [int]$_.ParentProcessId; name = [string]$_.Name; start = [int64]$ticks; bytes = [int64]$_.PrivatePageCount }",
    "}",
    "$rows | ConvertTo-Json -Compress",
  ].join("; ");

  const raw = execFileSync("powershell", ["-NoProfile", "-Command", psScript], {
    encoding: "utf8",
    maxBuffer: 1e8,
    windowsHide: true,
  }).trim();
  const parsed = JSON.parse(raw);
  const rows = Array.isArray(parsed) ? parsed : [parsed];
  const byPid = new Map();
  const children = new Map();
  for (const r of rows) {
    byPid.set(r.pid, r);
    if (!children.has(r.ppid)) children.set(r.ppid, []);
    children.get(r.ppid).push(r);
  }

  return rootPids.map((rootPid) => {
    const root = byPid.get(rootPid);
    if (!root) return { mib: 0, procs: [] };
    const seen = new Set([rootPid]);
    const queue = [root];
    const counted = [root];
    while (queue.length > 0) {
      const parent = queue.shift();
      for (const ch of children.get(parent.pid) ?? []) {
        if (seen.has(ch.pid)) continue;
        if (ch.name.toLowerCase() === "conhost.exe") continue;
        // Guard against Windows PID reuse: child must have started at or after its parent.
        if (parent.start > 0 && ch.start > 0 && ch.start < parent.start) continue;
        seen.add(ch.pid);
        counted.push(ch);
        queue.push(ch);
      }
    }
    const totalBytes = counted.reduce((acc, p) => acc + Number(p.bytes), 0);
    return {
      mib: totalBytes / 1048576,
      procs: counted.map((p) => ({
        pid: p.pid,
        name: p.name,
        mib: Number(p.bytes) / 1048576,
      })),
    };
  });
}

function measureLinuxTrees(rootPids) {
  const byPid = new Map();
  const children = new Map();
  for (const entry of fs.readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const info = readLinuxProc(Number(entry));
      byPid.set(info.pid, info);
      if (!children.has(info.ppid)) children.set(info.ppid, []);
      children.get(info.ppid).push(info);
    } catch {}
  }
  return rootPids.map((rootPid) => {
    const root = byPid.get(rootPid);
    if (!root) return { mib: 0, procs: [] };
    const seen = new Set([rootPid]);
    const queue = [root];
    const counted = [root];
    while (queue.length > 0) {
      const parent = queue.shift();
      for (const ch of children.get(parent.pid) ?? []) {
        if (seen.has(ch.pid)) continue;
        if (ch.startKey < parent.startKey) continue;
        seen.add(ch.pid);
        counted.push(ch);
        queue.push(ch);
      }
    }
    const totalBytes = counted.reduce((acc, p) => acc + p.bytes, 0);
    return {
      mib: totalBytes / 1048576,
      procs: counted.map((p) => ({ pid: p.pid, name: p.name, mib: p.bytes / 1048576 })),
    };
  });
}

function measureMacTrees(rootPids) {
  const out = execFileSync("ps", ["-axo", "pid=,ppid=,rss=,lstart=,comm="], { encoding: "utf8" });
  const byPid = new Map();
  const children = new Map();
  for (const line of out.split("\n")) {
    const m = line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+([A-Z][a-z]{2}\s+[A-Z][a-z]{2}\s+\d+\s+\d{2}:\d{2}:\d{2}\s+\d{4})\s+(.+)$/);
    if (!m) continue;
    const info = {
      pid: Number(m[1]),
      ppid: Number(m[2]),
      bytes: Number(m[3]) * 1024,
      startMs: Date.parse(m[4]),
      name: m[5].trim(),
    };
    byPid.set(info.pid, info);
    if (!children.has(info.ppid)) children.set(info.ppid, []);
    children.get(info.ppid).push(info);
  }
  return rootPids.map((rootPid) => {
    const root = byPid.get(rootPid);
    if (!root) return { mib: 0, procs: [] };
    const seen = new Set([rootPid]);
    const queue = [root];
    const counted = [root];
    while (queue.length > 0) {
      const parent = queue.shift();
      for (const ch of children.get(parent.pid) ?? []) {
        if (seen.has(ch.pid)) continue;
        if (!Number.isNaN(parent.startMs) && !Number.isNaN(ch.startMs) && ch.startMs < parent.startMs) continue;
        seen.add(ch.pid);
        counted.push(ch);
        queue.push(ch);
      }
    }
    const totalBytes = counted.reduce((acc, p) => acc + p.bytes, 0);
    return {
      mib: totalBytes / 1048576,
      procs: counted.map((p) => ({ pid: p.pid, name: p.name, mib: p.bytes / 1048576 })),
    };
  });
}

export function measureProcessTrees(rootPids) {
  if (process.platform === "win32") return measureWindowsTrees(rootPids);
  if (process.platform === "linux") return measureLinuxTrees(rootPids);
  return measureMacTrees(rootPids);
}

export function measureProcessTree(rootPid) {
  return measureProcessTrees([rootPid])[0];
}

export function formatCountedProcs(procs) {
  return procs.map((p) => `${p.pid}:${p.name}(${p.mib.toFixed(2)}MiB)`).join(", ");
}
