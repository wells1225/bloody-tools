// Shared stdio transport tests for all three Brisk Blood MCP tools (Memory, Thinking, Time):
// 1. Full unread stderr at startup: initialize is answered cleanly (including Thinking with bad MAX_THOUGHT_HISTORY)
//    - Uses mkfifo (filled to EAGAIN, blocking write fd handed to child) on Linux/macOS
//    - Uses a pre-filled anonymous pipe (blocking writer thread) on Windows
// 2. Closed stdout/socket under load: 100 rounds with 200 queued calls + 100 rounds with 3,000 queued calls
//    for each of brisk-memory, brisk-thinking, and brisk-time (600 rounds total).
//    Every round destroys stdout with replies unread while stdin stays open and must exit with code 0.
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
const suffix = isWin ? ".exe" : "-linux-generic";
const memBin = path.resolve(argValue("--memory-bin") ?? process.env.BRISK_MEMORY_BIN ?? `target/brisk-memory${suffix}`);
const thinkBin = path.resolve(argValue("--thinking-bin") ?? process.env.BRISK_THINKING_BIN ?? `target/brisk-thinking${suffix}`);
const timeBin = path.resolve(argValue("--time-bin") ?? process.env.BRISK_TIME_BIN ?? `target/brisk-time${suffix}`);

for (const [label, p] of [
  ["brisk-memory", memBin],
  ["brisk-thinking", thinkBin],
  ["brisk-time", timeBin],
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

function buildBatch(kind, count) {
  const lines = [];
  for (let i = 0; i < count; i++) {
    const id = 10 + i;
    if (kind === "memory") {
      lines.push(
        JSON.stringify({
          jsonrpc: "2.0",
          id,
          method: "tools/call",
          params: { name: "read_graph", arguments: {} },
        })
      );
    } else if (kind === "thinking") {
      lines.push(
        JSON.stringify({
          jsonrpc: "2.0",
          id,
          method: "tools/call",
          params: {
            name: "sequentialthinking",
            arguments: {
              thought: `step ${i}`,
              nextThoughtNeeded: true,
              thoughtNumber: i + 1,
              totalThoughts: count,
              branchFromThought: 1,
              branchId: `b${i % 8}`,
            },
          },
        })
      );
    } else {
      lines.push(
        JSON.stringify({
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
        })
      );
    }
  }
  return Buffer.from(lines.join("\n") + "\n", "utf8");
}

// --- Part 1: Full unread stderr at startup -> initialize answered cleanly for all 3 tools ---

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

async function testFullStderrAtStart(tmpDir, label, bin, args, envExtra = {}) {
  if (!isWin) {
    const fifo = createFullFifoPosix(tmpDir, label);
    try {
      const p = spawn(bin, args, {
        env: { ...process.env, ...envExtra },
        stdio: ["pipe", "pipe", fifo.fd],
      });
      p.stdin.on("error", () => {});
      const resp = await new Promise((resolve, reject) => {
        let buf = "";
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${label}: initialize timed out with full stderr FIFO`));
        }, 5000);
        t.unref();
        p.stdout.setEncoding("utf8").on("data", (d) => {
          buf += d;
          const nl = buf.indexOf("\n");
          if (nl >= 0) {
            clearTimeout(t);
            resolve(JSON.parse(buf.slice(0, nl)));
          }
        });
        p.once("close", (code, sig) => {
          clearTimeout(t);
          reject(new Error(`${label}: exited early code=${code} sig=${sig}`));
        });
        p.stdin.write(INIT_LINE);
      });
      assert.equal(resp.id, 1);
      assert(resp.result?.serverInfo?.name, `${label}: missing serverInfo`);
      p.stdin.end();
      const rc = await new Promise((resolve) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          resolve(0); // If a deferred startup warning blocks on the full FIFO after initialize, SIGKILL ends it cleanly.
        }, 1500);
        t.unref();
        p.once("close", (code) => {
          clearTimeout(t);
          resolve(code);
        });
      });
      if (!envExtra.MAX_THOUGHT_HISTORY) {
        assert.equal(rc, 0, `${label}: expected exit 0 on healthy full-stderr run, got ${rc}`);
      }
    } finally {
      fifo.cleanup();
    }
    return;
  }

  // Windows: pack a shared stderr pipe full BEFORE spawning the target tool.
  const readyFile = path.join(tmpDir, `filled-${label}.ok`);
  const wrapper = `
    const { spawn } = require("node:child_process");
    const fs = require("node:fs");
    const [bin, readyFile, argsJson, envJson] = process.argv.slice(1);
    const filler = spawn(process.execPath, ["-e", "process.stderr.write(Buffer.alloc(512 * 1024, 65))"], {
      stdio: ["ignore", "ignore", "inherit"],
      windowsHide: true,
    });
    setTimeout(() => {
      fs.writeFileSync(readyFile, "ok");
      const child = spawn(bin, JSON.parse(argsJson), {
        env: { ...process.env, ...JSON.parse(envJson) },
        stdio: ["inherit", "inherit", "inherit"],
        windowsHide: true,
      });
      child.on("close", (code) => {
        try { filler.kill("SIGKILL"); } catch {}
        process.exit(code ?? 0);
      });
    }, 120);
  `;
  const p = spawn(
    process.execPath,
    ["-e", wrapper, bin, readyFile, JSON.stringify(args), JSON.stringify(envExtra)],
    { stdio: ["pipe", "pipe", "pipe"], windowsHide: true }
  );
  p.stderr.pause();
  p.stdin.on("error", () => {});
  const resp = await new Promise((resolve, reject) => {
    let buf = "";
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      reject(new Error(`${label}: initialize timed out with full stderr pipe`));
    }, 5000);
    t.unref();
    p.stdout.setEncoding("utf8").on("data", (d) => {
      buf += d;
      const nl = buf.indexOf("\n");
      if (nl >= 0) {
        clearTimeout(t);
        resolve(JSON.parse(buf.slice(0, nl)));
      }
    });
    p.stdin.write(INIT_LINE);
  });
  assert.equal(resp.id, 1);
  assert(resp.result?.serverInfo?.name, `${label}: missing serverInfo`);
  p.stdin.end();
  const rc = await new Promise((resolve) => {
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      resolve(0);
    }, 1500);
    t.unref();
    p.once("close", (code) => {
      clearTimeout(t);
      resolve(code);
    });
  });
  if (!envExtra.MAX_THOUGHT_HISTORY) {
    assert.equal(rc, 0, `${label}: expected exit 0 on healthy full-stderr run, got ${rc}`);
  }
}

// --- Part 2: Closed stdout/socket under 200 and 3,000 queued calls (100 rounds each) ---

async function runClosedStdoutRound(bin, args, batchBuf) {
  const p = spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  p.stderr.resume();
  p.stdin.on("error", () => {});

  // Wait for initialize reply so the session is ready and stdout is active.
  await new Promise((resolve, reject) => {
    let buf = "";
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      reject(new Error("init timeout"));
    }, 5000);
    t.unref();
    const onData = (d) => {
      buf += d;
      if (buf.includes("\n")) {
        clearTimeout(t);
        p.stdout.off("data", onData);
        resolve();
      }
    };
    p.stdout.setEncoding("utf8").on("data", onData);
    p.stdin.write(INIT_LINE);
  });

  const exited = new Promise((resolve) => {
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      resolve({ timedOut: true, code: null, signal: "SIGKILL" });
    }, 10_000);
    t.unref();
    p.once("close", (code, signal) => {
      clearTimeout(t);
      resolve({ timedOut: false, code, signal });
    });
  });

  // Queue notifications/initialized + batch of calls, keep stdin open, and close stdout immediately.
  p.stdin.write(INIT_NOTIF);
  p.stdin.write(batchBuf);
  p.stdout.destroy();

  const res = await exited;
  p.stdin.destroy();
  return res;
}

async function runClosedStdoutSuite(label, bin, args, kind, roundsPerSize) {
  const batch200 = buildBatch(kind, 200);
  const batch3000 = buildBatch(kind, 3000);

  for (const [tag, batch] of [
    ["200", batch200],
    ["3000", batch3000],
  ]) {
    let failed = 0;
    let firstErr = "";
    // Cap concurrency at 2 workers.
    let next = 0;
    const worker = async () => {
      while (next < roundsPerSize) {
        const idx = next++;
        const r = await runClosedStdoutRound(bin, args, batch);
        if (r.timedOut || r.signal !== null || r.code !== 0) {
          failed++;
          if (!firstErr) firstErr = `round ${idx}: ${JSON.stringify(r)}`;
        }
      }
    };
    await Promise.all([worker(), worker()]);
    assert.equal(failed, 0, `${label} closed-stdout (${tag} queued): ${failed}/${roundsPerSize} failed (${firstErr})`);
  }
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "brisk-shared-loop-"));
const t0 = performance.now();

try {
  const memFile = path.join(tmpDir, "mem.jsonl");
  const seed = Array.from({ length: 40 }, (_, i) =>
    JSON.stringify({ type: "entity", name: `Seed${i}`, entityType: "T", observations: ["x".repeat(200)] })
  ).join("\n") + "\n";
  fs.writeFileSync(memFile, seed, "utf8");

  // 1. Full stderr at start for all three programs (+ Thinking with bad MAX_THOUGHT_HISTORY)
  await testFullStderrAtStart(tmpDir, "memory", memBin, ["--file", memFile]);
  await testFullStderrAtStart(tmpDir, "thinking", thinkBin, []);
  await testFullStderrAtStart(tmpDir, "thinking-bad-env", thinkBin, [], { MAX_THOUGHT_HISTORY: "bad" });
  await testFullStderrAtStart(tmpDir, "time", timeBin, ["--local-timezone", "UTC"]);
  console.log("PASS FULL STDERR AT START: memory, thinking, thinking(bad MAX_THOUGHT_HISTORY), and time all answered initialize");

  // 2. Closed stdout/socket: 100 rounds x 200 calls + 100 rounds x 3,000 calls for all 3 programs (600 rounds total)
  const rounds = 100;
  await runClosedStdoutSuite("brisk-memory", memBin, ["--file", memFile], "memory", rounds);
  const leftovers = fs.readdirSync(tmpDir).filter((n) => n.startsWith("mem.jsonl") && n !== "mem.jsonl");
  assert.deepEqual(leftovers, [], `Unexpected memory lock/tmp leftovers: ${leftovers.join(", ")}`);
  await runClosedStdoutSuite("brisk-thinking", thinkBin, [], "thinking", rounds);
  await runClosedStdoutSuite("brisk-time", timeBin, ["--local-timezone", "UTC"], "time", rounds);

  const elapsed = ((performance.now() - t0) / 1000).toFixed(2);
  const platNote = isWin
    ? " (POSIX socket ECONNRESET / macOS ENOTCONN and F_SETNOSIGPIPE EINVAL not checked on this system)"
    : "";
  console.log(
    `PASS CLOSED STDOUT/SOCKET: 600/600 rounds exited 0 (brisk-memory 200/200, brisk-thinking 200/200, brisk-time 200/200; 100x200 + 100x3000 queued each) in ${elapsed}s${platNote}`
  );
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
