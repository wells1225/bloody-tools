// Shared stdio transport tests for all three Bloody Tools Blood MCP tools (Memory, Thinking, Time):
// 1. Full unread stderr (Item 2 & Point 11):
//    - Healthy & runtime-warning cases (memory healthy, memory 8 unreadable lines, thinking healthy,
//      thinking MAX_THOUGHT_HISTORY=bad, time healthy): initialize + 20 tool calls + EOF -> 21/21 answered,
//      exit 0, no kill.
//    - Startup-failure cases (memory MEMORY_MAX_ENTITIES=bad, time --local-timezone Bad/Zone):
//      exit 1 cleanly without hanging or kill.
// 2. Closed stdout/socket while stuck writing (Item 5): 40 rounds per program (120 total)
//    that queue 3,000 calls without reading stdout, wait until nothing has moved for 300 ms,
//    then close stdout -> exit 0. Catches old programs (13c97f5, 9bd4e7b) on Linux (exit 1).
// 3. Closed stdout/socket mid-stream (Point 12 & Search-round #4): 1,000 rounds per program on macOS
//    (100 elsewhere; override with --mid-rounds N). Queues 3,000 calls right after the initialize reply,
//    then closes stdout after a random number of received bytes -> exit 0. On macOS, old Memory (13c97f5)
//    fails about 10 of 1,000 rounds and old Thinking (9bd4e7b) fails about 30 of 1,000 (new: 0 of 1,000).
//    Does not catch the old programs on Linux (0 of 100); part 2 catches them on Linux.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const isWin = process.platform === "win32";
const isMac = process.platform === "darwin";
const suffix = isWin ? ".exe" : "-linux-generic";
const memBin = path.resolve(argValue("--memory-bin") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? `target/bloody-tools-memory${suffix}`);
const thinkBin = path.resolve(argValue("--thinking-bin") ?? process.env.BLOODY_TOOLS_THINKING_BIN ?? `target/bloody-tools-thinking${suffix}`);
const timeBin = path.resolve(argValue("--time-bin") ?? process.env.BLOODY_TOOLS_TIME_BIN ?? `target/bloody-tools-time${suffix}`);
const midRoundsArg = argValue("--mid-rounds");
const midRounds = midRoundsArg !== undefined ? Number(midRoundsArg) : (isMac ? 1000 : 100);
assert(Number.isInteger(midRounds) && midRounds > 0, `Invalid --mid-rounds value: ${midRoundsArg}`);

for (const [label, p] of [
  ["bloody-tools-memory", memBin],
  ["bloody-tools-thinking", thinkBin],
  ["bloody-tools-time", timeBin],
]) {
  assert(fs.existsSync(p), `Missing ${label} binary: ${p}`);
}

const INIT_LINE =
  JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "shared-test", version: "1" } },
  }) + "\n";
const INIT_NOTIF = JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n";

function toolCallLine(kind, id, idx, total) {
  if (kind === "memory") {
    return JSON.stringify({
      jsonrpc: "2.0",
      id,
      method: "tools/call",
      params: { name: "read_graph", arguments: {} },
    });
  }
  if (kind === "thinking") {
    return JSON.stringify({
      jsonrpc: "2.0",
      id,
      method: "tools/call",
      params: {
        name: "sequentialthinking",
        arguments: {
          thought: `step ${idx}`,
          nextThoughtNeeded: true,
          thoughtNumber: idx + 1,
          totalThoughts: total,
          branchFromThought: 1,
          branchId: `b${idx % 8}`,
        },
      },
    });
  }
  return JSON.stringify({
    jsonrpc: "2.0",
    id,
    method: "tools/call",
    params: {
      name: "convert_time",
      arguments: {
        source_timezone: "America/New_York",
        time: "12:00",
        target_timezone: "Asia/Tokyo",
        date: "2026-07-01",
      },
    },
  });
}

function buildBatch(kind, count) {
  const lines = [];
  for (let i = 0; i < count; i++) {
    lines.push(toolCallLine(kind, 10 + i, i, count));
  }
  return Buffer.from(lines.join("\n") + "\n", "utf8");
}

function makeRng(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// --- Part 1: Full unread stderr (Item 2 & Point 11) ---

function createFullFifoPosix(dir, tag) {
  const fifoPath = path.join(dir, `full-err-${tag}.fifo`);
  execFileSync("mkfifo", [fifoPath]);
  const readerFd = fs.openSync(fifoPath, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
  const nbWriterFd = fs.openSync(fifoPath, fs.constants.O_WRONLY | fs.constants.O_NONBLOCK);
  const big = Buffer.alloc(4096, 65);
  const one = Buffer.alloc(1, 65);
  for (;;) {
    try {
      fs.writeSync(nbWriterFd, big);
    } catch (err) {
      if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
      throw err;
    }
  }
  for (;;) {
    try {
      fs.writeSync(nbWriterFd, one);
    } catch (err) {
      if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
      throw err;
    }
  }
  fs.closeSync(nbWriterFd);
  const blockingWriteFd = fs.openSync(fifoPath, fs.constants.O_WRONLY);
  return {
    fd: blockingWriteFd,
    cleanup() {
      try { fs.closeSync(blockingWriteFd); } catch {}
      try { fs.closeSync(readerFd); } catch {}
      try { fs.unlinkSync(fifoPath); } catch {}
    },
  };
}

function spawnWithFullStderr(tmpDir, label, bin, args, envExtra) {
  if (!isWin) {
    const fifo = createFullFifoPosix(tmpDir, label);
    const p = spawn(bin, args, {
      env: { ...process.env, ...envExtra },
      stdio: ["pipe", "pipe", fifo.fd],
    });
    return { proc: p, cleanup: () => fifo.cleanup() };
  }
  const wrapper = `
    const { spawn } = require("node:child_process");
    const [bin, argsJson, envJson] = process.argv.slice(1);
    const filler = spawn(process.execPath, ["-e", "process.stderr.write(Buffer.alloc(1 << 20, 65)); setTimeout(() => {}, 60000)"], {
      stdio: ["ignore", "ignore", "inherit"],
      windowsHide: true,
    });
    setTimeout(() => {
      const child = spawn(bin, JSON.parse(argsJson), {
        env: { ...process.env, ...JSON.parse(envJson) },
        stdio: ["inherit", "inherit", "inherit"],
        windowsHide: true,
      });
      child.on("close", (code, signal) => {
        try { filler.kill("SIGKILL"); } catch {}
        process.exit(signal ? 128 : (code ?? 99));
      });
      process.on("exit", () => { try { child.kill("SIGKILL"); } catch {} });
    }, 250);
  `;
  const p = spawn(
    process.execPath,
    ["-e", wrapper, bin, JSON.stringify(args), JSON.stringify(envExtra)],
    { stdio: ["pipe", "pipe", "pipe"], windowsHide: true }
  );
  p.stderr.pause();
  return { proc: p, cleanup: () => {} };
}

async function runFullStderrCase(tmpDir, label, kind, bin, args, envExtra = {}, expectFailExit = null) {
  const CALLS = 20;
  const { proc: p, cleanup } = spawnWithFullStderr(tmpDir, label, bin, args, envExtra);
  try {
    p.stdin.on("error", () => {});
    let buf = "";
    const waiters = new Map();
    let closedEarly = null;

    p.stdout.setEncoding("utf8").on("data", (d) => {
      buf += d;
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        if (!line.trim()) continue;
        const msg = JSON.parse(line);
        if (msg.id !== undefined && waiters.has(msg.id)) {
          const w = waiters.get(msg.id);
          waiters.delete(msg.id);
          w.resolve(msg);
        }
      }
    });

    const exited = new Promise((resolve) => {
      p.once("close", (code, signal) => {
        closedEarly = { code, signal };
        for (const w of waiters.values()) {
          w.reject(new Error(`${label}: exited early (code=${code}, signal=${signal})`));
        }
        waiters.clear();
        resolve({ code, signal });
      });
    });

    if (expectFailExit !== null) {
      p.stdin.end();
      const res = await Promise.race([
        exited,
        new Promise((_, reject) => {
          const t = setTimeout(() => {
            p.kill("SIGKILL");
            reject(new Error(`${label}: hung on startup failure with full unread stderr (killed after 3s)`));
          }, 3000);
          t.unref();
        }),
      ]);
      assert.equal(res.signal, null, `${label}: unexpected signal ${res.signal}`);
      assert.equal(res.code, expectFailExit, `${label}: expected exit ${expectFailExit}, got ${res.code}`);
      return;
    }

    const askRaw = (id, lineStr) =>
      new Promise((resolve, reject) => {
        if (closedEarly) {
          reject(new Error(`${label}: already exited (${JSON.stringify(closedEarly)})`));
          return;
        }
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${label}: timed out waiting for reply id=${id} with full unread stderr`));
        }, 5000);
        t.unref();
        waiters.set(id, {
          resolve: (m) => {
            clearTimeout(t);
            resolve(m);
          },
          reject: (e) => {
            clearTimeout(t);
            reject(e);
          },
        });
        p.stdin.write(lineStr + "\n");
      });

    const initResp = await askRaw(1, INIT_LINE.trimEnd());
    assert.equal(initResp.id, 1, `${label}: bad init id`);
    assert(initResp.result?.serverInfo?.name, `${label}: missing serverInfo`);
    p.stdin.write(INIT_NOTIF);

    for (let i = 0; i < CALLS; i++) {
      const id = 10 + i;
      const r = await askRaw(id, toolCallLine(kind, id, i, CALLS));
      assert.equal(r.id, id, `${label}: bad reply id`);
      assert.equal(r.result?.isError ?? false, false, `${label}: call ${i} returned isError: ${JSON.stringify(r)}`);
    }

    p.stdin.end();
    const res = await Promise.race([
      exited,
      new Promise((_, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${label}: hung after stdin EOF with full unread stderr (killed after 5s)`));
        }, 5000);
        t.unref();
      }),
    ]);
    assert.equal(res.signal, null, `${label}: unexpected signal ${res.signal}`);
    assert.equal(res.code, 0, `${label}: expected exit 0, got ${res.code}`);
  } finally {
    cleanup();
  }
}

// --- Part 2: Closed stdout while stuck writing (Item 5 — catches old programs on Linux) ---
// Queue 3,000 calls, never read stdout, wait until nothing has moved for 300 ms, then destroy stdout.
async function runClosedStdoutStuckRound(bin, args, batchBuf) {
  const p = spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  p.stderr.resume();
  p.stdin.on("error", () => {});

  await new Promise((resolve, reject) => {
    let buf = "";
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      reject(new Error("stuck-round init timeout"));
    }, 5000);
    t.unref();
    const onData = (d) => {
      buf += d;
      if (buf.includes("\n")) {
        clearTimeout(t);
        p.stdout.off("data", onData);
        p.stdout.pause();
        resolve();
      }
    };
    p.stdout.setEncoding("utf8").on("data", onData);
    p.stdin.write(INIT_LINE);
  });

  let exitedInfo = null;
  const exited = new Promise((resolve) => {
    p.once("close", (code, signal) => {
      exitedInfo = { timedOut: false, code, signal };
      resolve(exitedInfo);
    });
  });

  p.stdin.write(INIT_NOTIF);
  p.stdin.write(batchBuf);

  let lastLen = p.stdin.writableLength;
  let lastMove = Date.now();
  const maxStallWait = Date.now() + 5000;
  while (Date.now() - lastMove < 300) {
    if (exitedInfo) {
      p.stdin.destroy();
      return { timedOut: false, prematureExit: true, ...exitedInfo };
    }
    if (Date.now() > maxStallWait) break;
    await new Promise((r) => setTimeout(r, 25));
    const curLen = p.stdin.writableLength;
    if (curLen !== lastLen) {
      lastLen = curLen;
      lastMove = Date.now();
    }
  }

  p.stdout.destroy();

  const res = await Promise.race([
    exited,
    new Promise((resolve) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        resolve({ timedOut: true, code: null, signal: "SIGKILL" });
      }, 10_000);
      t.unref();
    }),
  ]);
  p.stdin.destroy();
  return res;
}

// --- Part 3: Closed stdout mid-stream (catches old programs on macOS, not Linux) ---
// On macOS, old Memory (13c97f5) fails ~10/1000 rounds and old Thinking (9bd4e7b) fails ~30/1000
// (new programs 0/1000); on Linux both pass 100/100 here (Part 2 catches them on Linux).
// Wait for the initialize reply, immediately queue 3,000 calls, and destroy stdout as soon as
// `targetBytes` reply bytes have been received while replies are actively streaming and stdin stays open.
async function runClosedStdoutMidStreamRound(bin, args, batchBuf, targetBytes) {
  const p = spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  p.stderr.resume();
  p.stdin.on("error", () => {});

  const exited = new Promise((resolve) => {
    p.once("close", (code, signal) => resolve({ timedOut: false, code, signal }));
  });

  // First wait for the initialize reply line so the server is live and ready.
  await new Promise((resolve, reject) => {
    let initBuf = "";
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      reject(new Error("mid-stream init timeout"));
    }, 5000);
    t.unref();
    const onInit = (chunk) => {
      initBuf += chunk.toString("utf8");
      if (initBuf.includes("\n")) {
        clearTimeout(t);
        p.stdout.off("data", onInit);
        resolve();
      }
    };
    p.stdout.on("data", onInit);
    p.stdin.write(INIT_LINE);
  });

  let bytesSeen = 0;
  let destroyed = false;

  const reached = new Promise((resolve, reject) => {
    const t = setTimeout(() => {
      if (!destroyed) {
        destroyed = true;
        p.kill("SIGKILL");
        reject(new Error(`mid-stream timeout waiting for ${targetBytes} bytes (saw ${bytesSeen})`));
      }
    }, 10_000);
    t.unref();
    const onStream = (chunk) => {
      if (destroyed) return;
      bytesSeen += chunk.length;
      if (bytesSeen >= targetBytes) {
        destroyed = true;
        clearTimeout(t);
        p.stdout.off("data", onStream);
        p.stdout.destroy();
        resolve();
      }
    };
    p.stdout.on("data", onStream);
  });

  p.stdin.write(INIT_NOTIF);
  p.stdin.write(batchBuf);

  await reached;

  const res = await Promise.race([
    exited,
    new Promise((resolve) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        resolve({ timedOut: true, code: null, signal: "SIGKILL" });
      }, 10_000);
      t.unref();
    }),
  ]);
  p.stdin.destroy();
  return res;
}

async function runPool(total, fn) {
  let next = 0;
  let failed = 0;
  let firstErr = "";
  const worker = async () => {
    while (next < total) {
      const idx = next++;
      const r = await fn(idx);
      if (r.timedOut || r.prematureExit || r.signal !== null || r.code !== 0) {
        failed++;
        if (!firstErr) firstErr = `round ${idx}: ${JSON.stringify(r)}`;
      }
    }
  };
  await Promise.all([worker(), worker()]);
  return { failed, firstErr };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-shared-loop-"));
const t0 = performance.now();

try {
  const memCleanDir = fs.mkdtempSync(path.join(tmpDir, "mem-clean-"));
  const memCleanFile = path.join(memCleanDir, "mem.jsonl");
  const seed =
    Array.from({ length: 40 }, (_, i) =>
      JSON.stringify({ type: "entity", name: `Seed${i}`, entityType: "T", observations: ["x".repeat(200)] })
    ).join("\n") + "\n";
  fs.writeFileSync(memCleanFile, seed, "utf8");

  const memBrokenDir = fs.mkdtempSync(path.join(tmpDir, "mem-broken-"));
  const memBrokenFile = path.join(memBrokenDir, "mem.jsonl");
  const brokenSeed =
    "broken line\n".repeat(8) +
    JSON.stringify({ type: "entity", name: "Valid", entityType: "T", observations: ["ok"] }) +
    "\n";
  fs.writeFileSync(memBrokenFile, brokenSeed, "utf8");

  // 1. Full unread stderr (Item 2 & Point 11): 5 running cases (21/21 + exit 0) + 2 failed-start cases (exit 1)
  await runFullStderrCase(tmpDir, "memory-healthy", "memory", memBin, ["--file", memCleanFile]);
  await runFullStderrCase(tmpDir, "memory-unreadable", "memory", memBin, ["--file", memBrokenFile]);
  await runFullStderrCase(
    tmpDir,
    "memory-bad-limit",
    "memory",
    memBin,
    ["--file", memCleanFile],
    { MEMORY_MAX_ENTITIES: "bad" },
    1
  );
  await runFullStderrCase(tmpDir, "thinking-healthy", "thinking", thinkBin, []);
  await runFullStderrCase(tmpDir, "thinking-bad-env", "thinking", thinkBin, [], { MAX_THOUGHT_HISTORY: "bad" });
  await runFullStderrCase(tmpDir, "time-healthy", "time", timeBin, ["--local-timezone", "UTC"]);
  await runFullStderrCase(tmpDir, "time-bad-tz", "time", timeBin, ["--local-timezone", "Bad/Zone"], {}, 1);

  for (const [tag, dir] of [
    ["memory-healthy", memCleanDir],
    ["memory-unreadable", memBrokenDir],
  ]) {
    const leftovers = fs.readdirSync(dir).filter((n) => n !== "mem.jsonl");
    assert.deepEqual(leftovers, [], `${tag}: leftover lock/tmp files: ${leftovers.join(", ")}`);
  }
  console.log(
    "PASS FULL STDERR (7/7, no kill): 5 running cases 21/21 + exit 0 (memory healthy/unreadable, thinking healthy/bad-env, time healthy) + 2 failed-start cases exit 1 (memory bad limit, time bad tz)"
  );

  const programs = [
    ["bloody-tools-memory", memBin, ["--file", memCleanFile], "memory"],
    ["bloody-tools-thinking", thinkBin, [], "thinking"],
    ["bloody-tools-time", timeBin, ["--local-timezone", "UTC"], "time"],
  ];

  // 2. Stuck-writing closed stdout (Item 5): catches old programs (13c97f5, 9bd4e7b) on Linux (exit 1).
  const stuckStart = performance.now();
  for (const [label, bin, args, kind] of programs) {
    const batch = buildBatch(kind, 3000);
    const { failed, firstErr } = await runPool(40, () => runClosedStdoutStuckRound(bin, args, batch));
    assert.equal(failed, 0, `${label} stuck-writing closed-stdout (3000 queued): ${failed}/40 failed (${firstErr})`);
  }
  const leftoversStuck = fs.readdirSync(memCleanDir).filter((n) => n !== "mem.jsonl");
  assert.deepEqual(leftoversStuck, [], `Stuck-writing closed-stdout memory leftovers: ${leftoversStuck.join(", ")}`);
  const stuckSec = ((performance.now() - stuckStart) / 1000).toFixed(2);
  console.log(
    `PASS CLOSED STDOUT (stuck writing 300ms; catches old 13c97f5/9bd4e7b on Linux): 120/120 rounds exited 0 (40 each: memory, thinking, time) in ${stuckSec}s`
  );

  // 3. Mid-stream closed stdout after random received bytes on 3,000 queued calls.
  //    On macOS (1,000 rounds/program by default): catches old Memory (13c97f5, ~10/1000) and Thinking
  //    (9bd4e7b, ~30/1000). Does not catch old programs on Linux (Part 2 catches them on Linux).
  const midStart = performance.now();
  const rng = makeRng(0x5eed1234);
  for (const [label, bin, args, kind] of programs) {
    const batch = buildBatch(kind, 3000);
    const targets = Array.from({ length: midRounds }, () => 1 + Math.floor(rng() * 262_144));
    const { failed, firstErr } = await runPool(midRounds, (idx) =>
      runClosedStdoutMidStreamRound(bin, args, batch, targets[idx])
    );
    assert.equal(failed, 0, `${label} mid-stream closed-stdout (3000 queued): ${failed}/${midRounds} failed (${firstErr})`);
  }
  const leftoversMid = fs.readdirSync(memCleanDir).filter((n) => n !== "mem.jsonl");
  assert.deepEqual(leftoversMid, [], `Mid-stream closed-stdout memory leftovers: ${leftoversMid.join(", ")}`);
  const midSec = ((performance.now() - midStart) / 1000).toFixed(2);
  const totalSec = ((performance.now() - t0) / 1000).toFixed(2);
  const totalMid = midRounds * programs.length;
  const platNote = isWin
    ? " (POSIX socket ECONNRESET on Linux and ENOTCONN on macOS are not checked on Windows)"
    : "";
  console.log(
    `PASS CLOSED STDOUT (mid-stream random bytes on 3,000 queued; catches old 13c97f5 ~10/1000 and 9bd4e7b ~30/1000 on macOS, not Linux): ${totalMid}/${totalMid} rounds exited 0 (${midRounds} each: memory, thinking, time) in ${midSec}s; total ${totalSec}s${platNote}`
  );
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
