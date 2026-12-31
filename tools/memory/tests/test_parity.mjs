// Differential parity test: official @modelcontextprotocol/server-memory 2.2.4 vs bloody-tools-memory.
// Compares tools/list, resources/list, resources/read, error handling, env limits, ~ expansion,
// and 320 seeded randomized tool calls across all 9 tools, plus exact saved JSONL comparison.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ensureOfficialMemory224 } from "./official_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const binPath = path.resolve(argValue("--bin") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? "target/bloody-tools-memory.exe");
const officialPath = ensureOfficialMemory224(argValue("--official") ?? process.env.OFFICIAL_MEMORY_JS);
assert(fs.existsSync(binPath), `Missing bloody-tools-memory binary: ${binPath}`);

function startServer(kind, cmd, args, env) {
  const p = spawn(cmd, args, { env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  let buf = "";
  let stderr = "";
  const waiters = new Map();
  let nextId = 0;
  p.stdout.setEncoding("utf8").on("data", (chunk) => {
    buf += chunk;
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
  p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
  p.on("close", (code) => {
    for (const [, w] of waiters) w.reject(new Error(`${kind} exited early (${code}). stderr=${stderr}`));
    waiters.clear();
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const timer = setTimeout(() => {
        waiters.delete(id);
        reject(new Error(`${kind} timeout on ${method}. stderr=${stderr}`));
      }, 15_000);
      timer.unref();
      waiters.set(id, {
        resolve: (m) => {
          clearTimeout(timer);
          resolve(m);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    proc: p,
    ask,
    call: (name, argsObj) => ask("tools/call", { name, arguments: argsObj }),
    async init() {
      const r = await ask("initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "parity-test", version: "1.0.0" },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
      return r;
    },
    async close() {
      p.stdin.end();
      const res = await new Promise((resolve, reject) => {
        if (p.exitCode !== null || p.signalCode !== null) {
          resolve({ code: p.exitCode, signal: p.signalCode });
          return;
        }
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${kind} hung on close() after stdin EOF. stderr=${stderr}`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(res.signal, null, `${kind} exited with signal ${res.signal} on close(). stderr=${stderr}`);
      assert.equal(res.code, 0, `${kind} exited with code ${res.code} on close(). stderr=${stderr}`);
    },
    getStderr: () => stderr,
  };
}

// Deterministic PRNG (Mulberry32)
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

function deepEqualJson(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-parity-"));
let matches = 0;
let differences = 0;
const diffLog = [];

function record(label, ok, detail = "") {
  if (ok) {
    matches++;
  } else {
    differences++;
    if (diffLog.length < 25) diffLog.push(`DIFF [${label}]: ${detail}`);
  }
}

function compareToolReply(label, offMsg, bloodMsg, allowDifferentErrorText = false) {
  const offErr = Boolean(offMsg.error || offMsg.result?.isError);
  const bldErr = Boolean(bloodMsg.error || bloodMsg.result?.isError);
  if (offErr !== bldErr) {
    record(label, false, `error mismatch: official=${JSON.stringify(offMsg)} vs blood=${JSON.stringify(bloodMsg)}`);
    return;
  }
  if (offErr) {
    if (allowDifferentErrorText) {
      record(label, true);
    } else {
      const offTxt = offMsg.result?.content?.[0]?.text ?? offMsg.error?.message;
      const bldTxt = bloodMsg.result?.content?.[0]?.text ?? bloodMsg.error?.message;
      record(label, offTxt === bldTxt, `error text: official=${JSON.stringify(offTxt)} vs blood=${JSON.stringify(bldTxt)}`);
    }
    return;
  }
  const sameContent = deepEqualJson(offMsg.result.content, bloodMsg.result.content);
  const sameStruct = deepEqualJson(offMsg.result.structuredContent, bloodMsg.result.structuredContent);
  record(
    label,
    sameContent && sameStruct,
    !sameContent
      ? `content differs:\n  off=${JSON.stringify(offMsg.result.content).slice(0, 300)}\n  bld=${JSON.stringify(bloodMsg.result.content).slice(0, 300)}`
      : `structuredContent differs:\n  off=${JSON.stringify(offMsg.result.structuredContent).slice(0, 300)}\n  bld=${JSON.stringify(bloodMsg.result.structuredContent).slice(0, 300)}`
  );
}

try {
  // --- Part A: Startup checks (no MEMORY_FILE_PATH, invalid limit env, missing dir, ~ expansion) ---
  {
    const verRes = await new Promise((resolve) => {
      const p = spawn(binPath, ["--version"], { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
      let stdout = "";
      p.stdout.setEncoding("utf8").on("data", (d) => (stdout += d));
      p.on("close", (code) => resolve({ code, stdout: stdout.trim() }));
    });
    record(
      "startup: --version reports bloody-tools-memory 0.1.0",
      verRes.code === 0 && verRes.stdout.startsWith("bloody-tools-memory 0.1.0") && verRes.stdout.includes("2.2.4"),
      `code=${verRes.code} stdout=${verRes.stdout}`
    );

    const noEnv = await new Promise((resolve) => {
      const env = { ...process.env };
      delete env.MEMORY_FILE_PATH;
      const p = spawn(binPath, [], { env, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
      let stderr = "";
      p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
      p.on("close", (code) => resolve({ code, stderr }));
    });
    record(
      "startup: missing --file and MEMORY_FILE_PATH refused",
      noEnv.code !== 0 && noEnv.stderr.includes("--file") && noEnv.stderr.includes("MEMORY_FILE_PATH"),
      `code=${noEnv.code} stderr=${noEnv.stderr}`
    );

    // CLI option validation: unknown option, missing value, repeated option
    const badCliCases = [
      ["unknown flag", ["--bogus"]],
      ["positional arg", ["extra.jsonl"]],
      ["missing --file value", ["--file"]],
      ["empty --file value", ["--file", "   "]],
      ["--file followed by --version", ["--file", "--version"]],
      ["repeated --file", ["--file", path.join(tmpDir, "a.jsonl"), "--file", path.join(tmpDir, "b.jsonl")]],
      ["repeated --version", ["--version", "--version"]],
      ["repeated -V/--version", ["-V", "--version"]],
      ["--file with --version", ["--file", path.join(tmpDir, "a.jsonl"), "--version"]],
    ];
    for (const [label, cliArgs] of badCliCases) {
      const res = await new Promise((resolve) => {
        const p = spawn(binPath, cliArgs, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
        let stderr = "";
        p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
        p.on("close", (code) => resolve({ code, stderr: stderr.trim() }));
      });
      const lines = res.stderr.split(/\r?\n/).filter(Boolean);
      record(
        `startup CLI rejected: ${label}`,
        res.code !== 0 && lines.length === 1 && res.stderr.includes("Usage:"),
        `code=${res.code} stderr=${JSON.stringify(res.stderr)}`
      );
    }

    // --file PATH works without MEMORY_FILE_PATH and overrides MEMORY_FILE_PATH when both are set
    {
      const cliWinFile = path.join(tmpDir, "cli-wins.jsonl");
      const envLoserFile = path.join(tmpDir, "env-loser.jsonl");
      const cliOnlyFile = path.join(tmpDir, "cli-only.jsonl");
      const envNoPath = { ...process.env };
      delete envNoPath.MEMORY_FILE_PATH;

      const sCliOnly = startServer("blood-cli-only", binPath, ["--file", cliOnlyFile], envNoPath);
      await sCliOnly.init();
      const rOnly = await sCliOnly.call("create_entities", { entities: [{ name: "CliOnly", entityType: "t", observations: ["a"] }] });
      await sCliOnly.close();
      record(
        "cli --file works without MEMORY_FILE_PATH",
        !rOnly.result?.isError && fs.existsSync(cliOnlyFile) && fs.readFileSync(cliOnlyFile, "utf8").includes('"CliOnly"'),
        JSON.stringify(rOnly)
      );

      const sCliWins = startServer("blood-cli-wins", binPath, ["--file", cliWinFile], { MEMORY_FILE_PATH: envLoserFile });
      await sCliWins.init();
      const rWin = await sCliWins.call("create_entities", { entities: [{ name: "CliWins", entityType: "t", observations: ["b"] }] });
      await sCliWins.close();
      record(
        "cli --file overrides MEMORY_FILE_PATH",
        !rWin.result?.isError && fs.existsSync(cliWinFile) && !fs.existsSync(envLoserFile),
        `winExists=${fs.existsSync(cliWinFile)} loserExists=${fs.existsSync(envLoserFile)}`
      );

      // --file missing directory fails and does not create folder
      const cliMissing = path.join(tmpDir, "no-such-cli-dir", "mem.jsonl");
      const sCliMiss = startServer("blood-cli-miss", binPath, ["--file", cliMissing], envNoPath);
      await sCliMiss.init();
      const rMiss = await sCliMiss.call("read_graph", {});
      await sCliMiss.close();
      record(
        "cli --file missing directory refused without creating folder",
        rMiss.result?.isError === true && !fs.existsSync(path.dirname(cliMissing)),
        JSON.stringify(rMiss)
      );

      // --file ~/... expands home directory
      const cliFakeHome = fs.mkdtempSync(path.join(tmpDir, "cli-home-"));
      const sCliTilde = startServer("blood-cli-tilde", binPath, ["--file", "~/cli-tilde.jsonl"], {
        ...envNoPath,
        USERPROFILE: cliFakeHome,
        HOME: cliFakeHome,
      });
      await sCliTilde.init();
      const rTilde = await sCliTilde.call("create_entities", { entities: [{ name: "CliHome", entityType: "t", observations: [] }] });
      await sCliTilde.close();
      record(
        "cli --file expands ~",
        !rTilde.result?.isError && fs.existsSync(path.join(cliFakeHome, "cli-tilde.jsonl")),
        JSON.stringify(rTilde)
      );
    }

    for (const badVal of ["", "0", "-5", "abc", "1.5"]) {
      const rOff = await new Promise((resolve) => {
        const p = spawn(process.execPath, [officialPath], {
          env: { ...process.env, MEMORY_FILE_PATH: path.join(tmpDir, "bad-env.jsonl"), MEMORY_MAX_ENTITIES: badVal },
          stdio: ["ignore", "pipe", "pipe"],
          windowsHide: true,
        });
        p.on("close", (code) => resolve(code));
      });
      const rBld = await new Promise((resolve) => {
        const p = spawn(binPath, [], {
          env: { ...process.env, MEMORY_FILE_PATH: path.join(tmpDir, "bad-env.jsonl"), MEMORY_MAX_ENTITIES: badVal },
          stdio: ["ignore", "pipe", "pipe"],
          windowsHide: true,
        });
        p.on("close", (code) => resolve(code));
      });
      record(`startup: bad MEMORY_MAX_ENTITIES=${JSON.stringify(badVal)}`, rOff !== 0 && rBld !== 0, `off=${rOff} bld=${rBld}`);
    }

    // Missing parent folder
    const missingDirFile = path.join(tmpDir, "no-such-folder-xyz", "mem.jsonl");
    const sOff = startServer("official", process.execPath, [officialPath], { MEMORY_FILE_PATH: missingDirFile });
    const sBld = startServer("blood", binPath, [], { MEMORY_FILE_PATH: missingDirFile });
    await sOff.init();
    await sBld.init();
    const rOff = await sOff.call("read_graph", {});
    const rBld = await sBld.call("read_graph", {});
    compareToolReply("missing-dir: read_graph", rOff, rBld, false);
    const wOff = await sOff.call("create_entities", { entities: [{ name: "a", entityType: "t", observations: [] }] });
    const wBld = await sBld.call("create_entities", { entities: [{ name: "a", entityType: "t", observations: [] }] });
    compareToolReply("missing-dir: create_entities", wOff, wBld, false);
    record("missing-dir: folder not created", !fs.existsSync(path.dirname(missingDirFile)));
    await sOff.close();
    await sBld.close();

    // ~ expansion in MEMORY_FILE_PATH (using fake HOME / USERPROFILE in temp dir)
    const fakeHome = fs.mkdtempSync(path.join(tmpDir, "fakehome-"));
    const tildeOff = startServer("official", process.execPath, [officialPath], {
      USERPROFILE: fakeHome,
      HOME: fakeHome,
      MEMORY_FILE_PATH: "~/tilde-off.jsonl",
    });
    const tildeBld = startServer("blood", binPath, [], {
      USERPROFILE: fakeHome,
      HOME: fakeHome,
      MEMORY_FILE_PATH: "~/tilde-bld.jsonl",
    });
    await tildeOff.init();
    await tildeBld.init();
    const tOff = await tildeOff.call("create_entities", { entities: [{ name: "HomeNode", entityType: "place", observations: ["ok"] }] });
    const tBld = await tildeBld.call("create_entities", { entities: [{ name: "HomeNode", entityType: "place", observations: ["ok"] }] });
    compareToolReply("tilde-expansion: create_entities", tOff, tBld);
    record(
      "tilde-expansion: file created in home",
      fs.existsSync(path.join(fakeHome, "tilde-off.jsonl")) &&
        fs.existsSync(path.join(fakeHome, "tilde-bld.jsonl")) &&
        fs.readFileSync(path.join(fakeHome, "tilde-off.jsonl"), "utf8") === fs.readFileSync(path.join(fakeHome, "tilde-bld.jsonl"), "utf8")
    );
    await tildeOff.close();
    await tildeBld.close();
  }

  // --- Part B: Schema, Resource, Invalid Args, and 320 Seeded Randomized Operations ---
  const fileOff = path.join(tmpDir, "main-off.jsonl");
  const fileBld = path.join(tmpDir, "main-bld.jsonl");
  const off = startServer("official", process.execPath, [officialPath], { MEMORY_FILE_PATH: fileOff });
  const bld = startServer("blood", binPath, [], { MEMORY_FILE_PATH: fileBld });

  const initOff = await off.init();
  const initBld = await bld.init();
  record("initialize: protocolVersion", initOff.result.protocolVersion === initBld.result.protocolVersion, `${initOff.result.protocolVersion} vs ${initBld.result.protocolVersion}`);
  record(
    "initialize: serverInfo reports bloody-tools-memory 0.1.0",
    deepEqualJson(initBld.result.serverInfo, { name: "bloody-tools-memory", version: "0.1.0" }),
    JSON.stringify(initBld.result.serverInfo)
  );
  record(
    "startup: healthy piped start writes nothing to stderr",
    bld.getStderr() === "",
    JSON.stringify(bld.getStderr())
  );

  // Compare tools/list exactly
  const toolsOff = (await off.ask("tools/list")).result.tools;
  const toolsBld = (await bld.ask("tools/list")).result.tools;
  record("tools/list: count", toolsOff.length === toolsBld.length, `${toolsOff.length} vs ${toolsBld.length}`);
  for (let i = 0; i < Math.min(toolsOff.length, toolsBld.length); i++) {
    const a = toolsOff[i];
    const b = toolsBld[i];
    record(`tools/list[${a.name}]: name/title/desc`, a.name === b.name && a.title === b.title && a.description === b.description, `${a.name} vs ${b.name}`);
    record(`tools/list[${a.name}]: annotations`, deepEqualJson(a.annotations, b.annotations), `${JSON.stringify(a.annotations)} vs ${JSON.stringify(b.annotations)}`);
    record(`tools/list[${a.name}]: inputSchema`, deepEqualJson(a.inputSchema, b.inputSchema), `${JSON.stringify(a.inputSchema)} vs ${JSON.stringify(b.inputSchema)}`);
    record(`tools/list[${a.name}]: outputSchema`, deepEqualJson(a.outputSchema, b.outputSchema), `${JSON.stringify(a.outputSchema)} vs ${JSON.stringify(b.outputSchema)}`);
  }

  // Compare resources/list & resources/read
  const resListOff = await off.ask("resources/list");
  const resListBld = await bld.ask("resources/list");
  record("resources/list", deepEqualJson(resListOff.result, resListBld.result), `${JSON.stringify(resListOff.result)} vs ${JSON.stringify(resListBld.result)}`);

  const resReadOff0 = await off.ask("resources/read", { uri: "memory://knowledge-graph" });
  const resReadBld0 = await bld.ask("resources/read", { uri: "memory://knowledge-graph" });
  record("resources/read empty", deepEqualJson(resReadOff0.result, resReadBld0.result), `${JSON.stringify(resReadOff0.result)} vs ${JSON.stringify(resReadBld0.result)}`);

  // Invalid argument refusals (wording may differ)
  const badCalls = [
    ["create_entities", {}],
    ["create_entities", { entities: "not-array" }],
    ["create_entities", { entities: [{ name: 123, entityType: "t", observations: [] }] }],
    ["create_relations", { relations: [{ from: "a", to: "b" }] }],
    ["add_observations", { observations: [{ entityName: "a", contents: [1] }] }],
    ["delete_entities", { entityNames: [null] }],
    ["delete_observations", { deletions: [{ entityName: "a" }] }],
    ["delete_relations", { relations: "bad" }],
    ["read_graph", { entityTypes: [] }],
    ["read_graph", { observationLimit: -1 }],
    ["read_graph", { observationLimit: 1.5 }],
    ["read_graph", { observationLimit: "1e-1" }],
    ["search_nodes", { query: 42 }],
    ["search_nodes", { query: "a".repeat(2049) }],
    ["search_nodes", { query: "🚀".repeat(1025) }], // 1025 code points <= 2048 (accepted)
    ["search_nodes", { query: "🚀".repeat(2049) }], // 2049 code points > 2048 (refused)
    ["search_nodes", { query: "x", limit: 0 }],
    ["open_nodes", { names: "not-array" }],
  ];
  for (let i = 0; i < badCalls.length; i++) {
    const [tool, argsObj] = badCalls[i];
    const rO = await off.call(tool, argsObj);
    const rB = await bld.call(tool, argsObj);
    compareToolReply(`bad-args[${i}:${tool}]`, rO, rB, true);
  }

  // JSON whole numbers written as floats/exponents (2.0, 2e0, 1.0, 1e1) must be accepted like official
  {
    const rawNumCases = [
      '{"jsonrpc":"2.0","id":9001,"method":"tools/call","params":{"name":"read_graph","arguments":{"observationLimit":2.0}}}',
      '{"jsonrpc":"2.0","id":9002,"method":"tools/call","params":{"name":"read_graph","arguments":{"observationLimit":2e0}}}',
      '{"jsonrpc":"2.0","id":9003,"method":"tools/call","params":{"name":"search_nodes","arguments":{"query":"a","limit":1.0}}}',
      '{"jsonrpc":"2.0","id":9004,"method":"tools/call","params":{"name":"search_nodes","arguments":{"query":"a","limit":1e1}}}',
      '{"jsonrpc":"2.0","id":9005,"method":"tools/call","params":{"name":"read_graph","arguments":{"observationLimit":1.5}}}',
      '{"jsonrpc":"2.0","id":9006,"method":"tools/call","params":{"name":"read_graph","arguments":{"observationLimit":1e-1}}}',
    ];
    for (let i = 0; i < rawNumCases.length; i++) {
      const id = 9001 + i;
      const sendRaw = (srv) =>
        new Promise((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error(`timeout raw id=${id}`)), 5000);
          const onData = (chunk) => {
            for (const line of String(chunk).split("\n")) {
              if (!line.trim()) continue;
              try {
                const m = JSON.parse(line);
                if (m.id === id) {
                  clearTimeout(timer);
                  srv.proc.stdout.off("data", onData);
                  resolve(m);
                }
              } catch {}
            }
          };
          srv.proc.stdout.on("data", onData);
          srv.proc.stdin.write(rawNumCases[i] + "\n");
        });
      const [rO, rB] = await Promise.all([sendRaw(off), sendRaw(bld)]);
      compareToolReply(`json-int-syntax[${i}]`, rO, rB, true);
    }
  }

  // Inbound lone surrogate escape must receive a proper JSON-RPC response with its id (no hang/timeout)
  {
    const rawSurrogate = '{"jsonrpc":"2.0","id":9101,"method":"tools/call","params":{"name":"open_nodes","arguments":{"names":["\\ud83d"]}}}';
    const reply = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("timeout on lone surrogate inbound request")), 5000);
      const onData = (chunk) => {
        for (const line of String(chunk).split("\n")) {
          if (!line.trim()) continue;
          try {
            const m = JSON.parse(line);
            if (m.id === 9101) {
              clearTimeout(timer);
              bld.proc.stdout.off("data", onData);
              resolve(m);
            }
          } catch {}
        }
      };
      bld.proc.stdout.on("data", onData);
      bld.proc.stdin.write(rawSurrogate + "\n");
    });
    record(
      "inbound lone surrogate gets id-matched reply",
      reply.id === 9101 && !reply.error && !reply.result?.isError,
      JSON.stringify(reply)
    );
  }

  // Greek sigma folding: both οδος and οδοσ find ΟΔΟΣ, and σας finds ΣΑΣ
  {
    const gFile = path.join(tmpDir, "greek-bld.jsonl");
    const gSrv = startServer("blood-greek", binPath, [], { MEMORY_FILE_PATH: gFile });
    await gSrv.init();
    await gSrv.call("create_entities", {
      entities: [{ name: "ΟΔΟΣ", entityType: "Place", observations: ["Ἀθῆναι ΣΑΣ"] }],
    });
    for (const q of ["οδος", "οδοσ", "σας", "σασ"]) {
      const res = await gSrv.call("search_nodes", { query: q });
      const found = res.result?.structuredContent?.entities?.some((e) => e.name === "ΟΔΟΣ");
      record(`greek-sigma[${q}] matches ΟΔΟΣ`, Boolean(found), JSON.stringify(res.result));
    }
    await gSrv.close();
  }

  // Case-insensitive search trap cases compared directly against official 2.2.4:
  // Kelvin sign (U+212A), Turkish dotted I (U+0130), empty query, query > field,
  // first/last byte matches, ASCII neighbors (@ [ ` {), digits, and embedded NUL.
  {
    const sOffFile = path.join(tmpDir, "search-traps-off.jsonl");
    const sBldFile = path.join(tmpDir, "search-traps-bld.jsonl");
    const sOff = startServer("official-traps", process.execPath, [officialPath], { MEMORY_FILE_PATH: sOffFile });
    const sBld = startServer("blood-traps", binPath, [], { MEMORY_FILE_PATH: sBldFile });
    await Promise.all([sOff.init(), sBld.init()]);
    const trapEntities = [
      { name: "KelvinAscii", entityType: "Unit", observations: ["kelvin scale"] },
      { name: "KelvinSign", entityType: "Unit", observations: ["temp \u212A value"] },
      { name: "TurkishI", entityType: "City", observations: ["\u0130stanbul"] },
      { name: "Short", entityType: "T", observations: ["ab"] },
      { name: "Edges", entityType: "T", observations: ["AbCdEf"] },
      { name: "AtSign", entityType: "Sym", observations: ["x@y"] },
      { name: "Backtick", entityType: "Sym", observations: ["x`y"] },
      { name: "LBracket", entityType: "Sym", observations: ["x[y"] },
      { name: "LBrace", entityType: "Sym", observations: ["x{y"] },
      { name: "Digits", entityType: "Num", observations: ["id0123456789"] },
      { name: "WithNul", entityType: "Bin", observations: ["a\u0000B\u0000c"] },
    ];
    await Promise.all([
      sOff.call("create_entities", { entities: trapEntities }),
      sBld.call("create_entities", { entities: trapEntities }),
    ]);
    const trapQueries = [
      "\u212A",
      "k",
      "K",
      "i",
      "I",
      "\u0130",
      "",
      "abc",
      "ab",
      "ef",
      "a",
      "F",
      "@",
      "`",
      "[",
      "{",
      "0123456789",
      "\u0000b\u0000",
      "\u0000",
    ];
    for (const q of trapQueries) {
      const [rO, rB] = await Promise.all([
        sOff.call("search_nodes", { query: q }),
        sBld.call("search_nodes", { query: q }),
      ]);
      compareToolReply(`search-trap[${JSON.stringify(q)}]`, rO, rB, true);
    }
    await Promise.all([sOff.close(), sBld.close()]);
  }

  // Seeded randomized fuzz corpus (320 operations across all 9 tools with rich Unicode / control / long strings)
  const rng = makeRng(20261229);
  const pick = (arr) => arr[Math.floor(rng() * arr.length)];
  const longStrA = "LONG_NOTE_" + "éЖ🚀مرحبا\"\\".repeat(300); // ~3300+ bytes
  const longStrB = "LONG_ENTITY_" + "ÜΩשלום\t\n".repeat(120);

  const entityPool = [
    "Alice",
    'Bob "The Builder"',
    "Path\\With\\Backslashes",
    "Line1\nLine2\r\nLine3",
    "Ctrl\u0000\u0007\u000b\u001b\u001fEnd",
    "Rocket 🚀 Family 👨‍👩‍👧‍👦 Flag 🇯🇵",
    "مرحبا بالعالم",
    "שלום עולם",
    "ÉCOLE_ÜBER",
    "ЖУРНАЛ_МОСКВА",
    "ΩΜΕΓΑ_ΑΛΦΑ",
    "GROẞE_STRAẞE",
    "İSTANBUL_ANKARA",
    longStrB,
    "Node_1",
    "Node_2",
    "Node_3",
    "Node_4",
  ];
  const typePool = [
    "Person",
    "Project \"Alpha\"",
    "Тип_Журнал",
    "Ω_Type",
    "موضوع",
    "Tag\\Slash",
  ];
  const relTypePool = [
    "knows",
    "works_with",
    "links \"quoted\" \\",
    "يقرأ",
    "СВЯЗАН_С",
    "uses 🚀",
  ];
  const obsPool = [
    "plain note",
    'quote "inside" and \\backslash\\',
    "multi\nline\r\nobservation\twith tabs",
    "ctrl \u0001\u0008\u000c\u001a\u001f chars",
    "emoji 🦀✨🔥 and rtl مرحبا / שלום",
    "UPPERCASE: ÉCOLE, ÜBER, ЖУРНАЛ, ΩΜΕΓΑ, GROẞ, İSTANBUL",
    "lowercase: école, über, журнал, ωμεγα, groß, i\u0307stanbul",
    longStrA,
    "",
  ];
  const searchPool = [
    "alice",
    "ÉCOLE",
    "école",
    "über",
    "журнал",
    "ЖУРНАЛ",
    "ωμεγα",
    "groß",
    "istanbul",
    "i\u0307stanbul",
    "مرحبا",
    "שלום",
    "🚀",
    "\\",
    '"',
    "\n",
    "\u0007",
    "LONG_NOTE_",
    "does-not-exist-xyz",
    "",
    "x".repeat(2048), // max allowed UTF-16 length
  ];

  // Seed initial entities so relations/observations hit early
  {
    const initBatch = {
      entities: [
        { name: entityPool[0], entityType: typePool[0], observations: [obsPool[0], obsPool[1], obsPool[0]] },
        { name: entityPool[1], entityType: typePool[1], observations: [obsPool[2], obsPool[4]] },
        { name: entityPool[8], entityType: typePool[2], observations: [obsPool[5]] },
        { name: entityPool[9], entityType: typePool[3], observations: [obsPool[6]] },
        { name: entityPool[10], entityType: typePool[4], observations: [obsPool[7]] },
        { name: entityPool[11], entityType: typePool[0], observations: [obsPool[3]] },
        { name: entityPool[12], entityType: typePool[5], observations: [obsPool[5]] },
      ],
    };
    const rO = await off.call("create_entities", initBatch);
    const rB = await bld.call("create_entities", initBatch);
    compareToolReply("seed-init-entities", rO, rB);
  }

  const TOTAL_OPS = 320;
  for (let step = 0; step < TOTAL_OPS; step++) {
    const roll = rng();
    let tool;
    let argsObj;
    if (roll < 0.16) {
      tool = "create_entities";
      const count = Math.floor(rng() * 4);
      const entities = [];
      for (let k = 0; k < count; k++) {
        const obsCount = Math.floor(rng() * 4);
        const observations = [];
        for (let m = 0; m < obsCount; m++) observations.push(pick(obsPool));
        entities.push({ name: pick(entityPool), entityType: pick(typePool), observations });
      }
      argsObj = { entities };
    } else if (roll < 0.30) {
      tool = "create_relations";
      const count = Math.floor(rng() * 4);
      const relations = [];
      for (let k = 0; k < count; k++) {
        relations.push({ from: pick(entityPool), to: pick(entityPool), relationType: pick(relTypePool) });
      }
      argsObj = { relations };
    } else if (roll < 0.44) {
      tool = "add_observations";
      const count = Math.floor(rng() * 3) + 1;
      const observations = [];
      for (let k = 0; k < count; k++) {
        const cCount = Math.floor(rng() * 4);
        const contents = [];
        for (let m = 0; m < cCount; m++) contents.push(pick(obsPool));
        observations.push({ entityName: pick(entityPool), contents });
      }
      argsObj = { observations };
    } else if (roll < 0.54) {
      tool = "delete_observations";
      const count = Math.floor(rng() * 3);
      const deletions = [];
      for (let k = 0; k < count; k++) {
        const oCount = Math.floor(rng() * 3);
        const observations = [];
        for (let m = 0; m < oCount; m++) observations.push(pick(obsPool));
        deletions.push({ entityName: pick(entityPool), observations });
      }
      argsObj = { deletions };
    } else if (roll < 0.62) {
      tool = "delete_relations";
      const count = Math.floor(rng() * 3);
      const relations = [];
      for (let k = 0; k < count; k++) {
        relations.push({ from: pick(entityPool), to: pick(entityPool), relationType: pick(relTypePool) });
      }
      argsObj = { relations };
    } else if (roll < 0.69) {
      tool = "delete_entities";
      const count = Math.floor(rng() * 3);
      const entityNames = [];
      for (let k = 0; k < count; k++) entityNames.push(pick(entityPool));
      argsObj = { entityNames };
    } else if (roll < 0.80) {
      tool = "read_graph";
      argsObj = {};
      if (rng() < 0.5) argsObj.entityTypes = [pick(typePool), ...(rng() < 0.4 ? [pick(typePool)] : [])];
      if (rng() < 0.5) argsObj.observationLimit = Math.floor(rng() * 4);
    } else if (roll < 0.91) {
      tool = "search_nodes";
      argsObj = { query: pick(searchPool) };
      if (rng() < 0.5) argsObj.limit = Math.floor(rng() * 5) + 1;
      if (rng() < 0.5) argsObj.observationLimit = Math.floor(rng() * 4);
    } else {
      tool = "open_nodes";
      const count = Math.floor(rng() * 4);
      const names = [];
      for (let k = 0; k < count; k++) names.push(pick(entityPool));
      argsObj = { names };
      if (rng() < 0.5) argsObj.observationLimit = Math.floor(rng() * 4);
    }

    const rO = await off.call(tool, argsObj);
    const rB = await bld.call(tool, argsObj);
    compareToolReply(`op[${step}:${tool}]`, rO, rB, false);
  }

  // Compare resource read after mutations
  const resReadOff1 = await off.ask("resources/read", { uri: "memory://knowledge-graph" });
  const resReadBld1 = await bld.ask("resources/read", { uri: "memory://knowledge-graph" });
  record("resources/read populated", deepEqualJson(resReadOff1.result, resReadBld1.result));

  await off.close();
  await bld.close();

  // Compare final saved JSONL files byte-for-byte
  const savedOff = fs.readFileSync(fileOff, "utf8");
  const savedBld = fs.readFileSync(fileBld, "utf8");
  record(
    "saved-file byte-for-byte parity",
    savedOff === savedBld,
    `len off=${savedOff.length} bld=${savedBld.length}`
  );

  // --- Part C: Limits (MEMORY_MAX_ENTITIES, MEMORY_MAX_RELATIONS, MEMORY_MAX_FILE_BYTES) ---
  {
    const limOffFile = path.join(tmpDir, "lim-off.jsonl");
    const limBldFile = path.join(tmpDir, "lim-bld.jsonl");
    const limEnv = { MEMORY_MAX_ENTITIES: "2", MEMORY_MAX_RELATIONS: "1", MEMORY_MAX_FILE_BYTES: "450" };
    const lOff = startServer("official", process.execPath, [officialPath], { ...limEnv, MEMORY_FILE_PATH: limOffFile });
    const lBld = startServer("blood", binPath, [], { ...limEnv, MEMORY_FILE_PATH: limBldFile });
    await lOff.init();
    await lBld.init();

    const seq = [
      ["create_entities", { entities: [{ name: "E1", entityType: "T", observations: ["o1"] }, { name: "E2", entityType: "T", observations: ["o2"] }] }],
      // Over MEMORY_MAX_ENTITIES (3 > 2)
      ["create_entities", { entities: [{ name: "E3", entityType: "T", observations: ["o3"] }] }],
      // Duplicate entity (adds nothing -> succeeds even at limit)
      ["create_entities", { entities: [{ name: "E1", entityType: "T", observations: ["o9"] }] }],
      // 1 relation (at limit)
      ["create_relations", { relations: [{ from: "E1", to: "E2", relationType: "r1" }] }],
      // 2nd relation (over MEMORY_MAX_RELATIONS)
      ["create_relations", { relations: [{ from: "E2", to: "E1", relationType: "r2" }] }],
      // Large observation (over MEMORY_MAX_FILE_BYTES)
      ["add_observations", { observations: [{ entityName: "E1", contents: ["X".repeat(500)] }] }],
      // Delete shrinks graph -> always allowed
      ["delete_entities", { entityNames: ["E2"] }],
    ];
    for (let i = 0; i < seq.length; i++) {
      const [tool, argsObj] = seq[i];
      const rO = await lOff.call(tool, argsObj);
      const rB = await lBld.call(tool, argsObj);
      compareToolReply(`limits[${i}:${tool}]`, rO, rB, false);
    }
    await lOff.close();
    await lBld.close();
    record(
      "limits: saved files match",
      fs.readFileSync(limOffFile, "utf8") === fs.readFileSync(limBldFile, "utf8")
    );
  }

  console.log(`PARITY SUMMARY: matches=${matches} differences=${differences}`);
  for (const d of diffLog) console.error(d);
  assert.equal(differences, 0, `Parity test had ${differences} differences`);
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
