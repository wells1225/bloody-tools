// Edge-case file preservation tests:
// 1. Kitchen-sink valid UTF-8 file (BOM, CRLF, no final newline, broken/unknown/invalid lines, extra fields, duplicate names)
// 2. Single invalid UTF-8 line preserved verbatim as raw bytes while valid notes remain readable & editable
// 3. Untouched records with lone surrogate escapes (\ud83d / \udc00) and extra-field lone surrogates (values & keys) preserved verbatim
// 4. Extra field nested > 128 levels preserved verbatim as unreadable line without blocking valid notes
// 5. Read-only file refusal & attribute preservation
// 6. Symlink behavior matching official 2.2.4
// 7. Closed client stdout while replies are pending: file stays whole, no lock/tmp left, server exits cleanly on its own
// 8. Closed stderr during saves (broken line + dead lock) and unread stderr pipe with 5,000 broken lines
// 9. Already-full unread stderr pipe with dead lock + unreadable line: reply arrives, note saved, 0 lock/tmp leftovers, SIGTERM exits 143 on POSIX
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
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

function startServer(kind, cmd, args, filePath) {
  const p = spawn(cmd, args, {
    env: { ...process.env, MEMORY_FILE_PATH: filePath },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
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
        w(msg);
      }
    }
  });
  p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => reject(new Error(`${kind} timeout on ${method}. stderr=${stderr}`)), 10_000);
      t.unref();
      waiters.set(id, (m) => {
        clearTimeout(t);
        resolve(m);
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    async init() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "edge", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    call: (name, argumentsObj) => ask("tools/call", { name, arguments: argumentsObj }),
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
  };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-edge-"));
let passed = 0;

try {
  // 1. Kitchen-sink valid UTF-8 file
  {
    const lines = [
      '\uFEFF{"type":"entity","name":"BomFirst","entityType":"T","observations":["bom"]}',
      '{"type":"entity","name":"Dup","entityType":"Person","observations":["first"],"createdAt":"2026-01-01","meta":{"k":1},"tags":[1,2]}',
      '{"type":"entity","name":"Dup","entityType":"Bot","observations":["second"],"extra2":true}',
      '{"type":"entity","name":"Target","entityType":"Place","observations":["ok"]}',
      '{"type":"relation","from":"Dup","to":"Target","relationType":"visits","weight":42,"note":"keep-me"}',
      "not valid json at all {{{",
      "[1, 2, 3]",
      '{"type":"bookmark","url":"https://example.com","pinned":true}',
      '{"type":"entity","name":123,"entityType":"Bad","observations":[]}',
      '{"type":"relation","from":"Dup","to":null,"relationType":"bad"}',
    ];
    const rawContent = lines.join("\r\n");

    const fOff = path.join(tmpDir, "kitchen-off.jsonl");
    const fBld = path.join(tmpDir, "kitchen-bld.jsonl");
    fs.writeFileSync(fOff, rawContent, "utf8");
    fs.writeFileSync(fBld, rawContent, "utf8");

    const off = startServer("official", process.execPath, [officialPath], fOff);
    const bld = startServer("blood", binPath, [], fBld);
    await off.init();
    await bld.init();

    const r0Off = await off.call("read_graph", {});
    const r0Bld = await bld.call("read_graph", {});
    assert.deepEqual(r0Bld.result, r0Off.result, "Initial read_graph mismatch on kitchen-sink file");

    const aOff = await off.call("add_observations", { observations: [{ entityName: "Dup", contents: ["added-obs"] }] });
    const aBld = await bld.call("add_observations", { observations: [{ entityName: "Dup", contents: ["added-obs"] }] });
    assert.deepEqual(aBld.result, aOff.result, "add_observations mismatch on duplicate entity");

    const cOff = await off.call("create_entities", { entities: [{ name: "NewOne", entityType: "Note", observations: ["fresh"] }] });
    const cBld = await bld.call("create_entities", { entities: [{ name: "NewOne", entityType: "Note", observations: ["fresh"] }] });
    assert.deepEqual(cBld.result, cOff.result, "create_entities mismatch");

    const dOff = await off.call("delete_observations", { deletions: [{ entityName: "Dup", observations: ["first"] }] });
    const dBld = await bld.call("delete_observations", { deletions: [{ entityName: "Dup", observations: ["first"] }] });
    assert.deepEqual(dBld.result, dOff.result, "delete_observations mismatch");

    await off.close();
    await bld.close();

    const savedOff = fs.readFileSync(fOff, "utf8");
    const savedBld = fs.readFileSync(fBld, "utf8");
    assert.equal(savedBld, savedOff, `Kitchen-sink saved files differ!\nOFF:\n${savedOff}\nBLD:\n${savedBld}`);
    passed++;
    console.log("PASS 1: Kitchen-sink file (BOM, CRLF, no trailing LF, broken/unknown/invalid lines, extra fields, duplicate names) matched official byte-for-byte");
  }

  // 2. Single invalid UTF-8 line: other notes remain readable & editable; raw bad bytes survive every save
  {
    const fBad = path.join(tmpDir, "invalid-utf8-line.jsonl");
    const badLine = Buffer.from([0x7b, 0x22, 0x62, 0x61, 0x64, 0x22, 0x3a, 0xff, 0xfe, 0x80, 0x81, 0x7d]);
    const initial = Buffer.concat([
      Buffer.from('{"type":"entity","name":"Good","entityType":"T","observations":["ok"]}\n', "utf8"),
      badLine,
      Buffer.from("\n", "utf8"),
    ]);
    fs.writeFileSync(fBad, initial);

    const bld = startServer("blood", binPath, [], fBad);
    await bld.init();
    const r = await bld.call("read_graph", {});
    assert.equal(r.result?.isError ?? false, false, "Valid notes must remain readable alongside an invalid UTF-8 line");
    assert.equal(r.result.structuredContent.entities.length, 1);
    assert.equal(r.result.structuredContent.entities[0].name, "Good");

    const w = await bld.call("create_entities", { entities: [{ name: "Added", entityType: "T", observations: ["new"] }] });
    assert.equal(w.result?.isError ?? false, false, "Writes must succeed alongside an invalid UTF-8 line");
    await bld.close();

    const after = fs.readFileSync(fBad);
    assert(after.includes(badLine), "Invalid UTF-8 raw bytes were modified or dropped!");
    assert(after.includes(Buffer.from('"name":"Good"', "utf8")), "Existing valid entity lost");
    assert(after.includes(Buffer.from('"name":"Added"', "utf8")), "Newly created entity lost");
    passed++;
    console.log("PASS 2: Single invalid UTF-8 line kept verbatim as raw bytes while valid notes remain readable & editable");
  }

  // 3. Lone surrogate escapes in untouched records, extra-field values, and extra-field keys (oddKey / twoOddKeys)
  {
    const fSur = path.join(tmpDir, "lone-surrogate.jsonl");
    const lineObs = '{"type":"entity","name":"SurObs","entityType":"t","observations":["x\\ud83dy"]}';
    const lineName = '{"type":"entity","name":"A\\udc00","entityType":"t","observations":["x"]}';
    const lineExtra = '{"type":"entity","name":"SurExtra","entityType":"t","observations":["x"],"note":"\\ud83d"}';
    const lineOddKey = '{"type":"entity","name":"OddKey","entityType":"t","observations":["o"],"\\ud83d":1,"after":{"keep":[1,2]}}';
    const lineTwoOddKeys = '{"type":"entity","name":"TwoOddKeys","entityType":"t","observations":["o"],"\\ud83d":1,"\\ud83e":2}';
    fs.writeFileSync(fSur, [lineObs, lineName, lineExtra, lineOddKey, lineTwoOddKeys].join("\n") + "\n", "utf8");

    const bld = startServer("blood", binPath, [], fSur);
    await bld.init();
    // Touch an unrelated entity
    const w1 = await bld.call("create_entities", { entities: [{ name: "Unrelated", entityType: "t", observations: ["hi"] }] });
    assert.equal(w1.result?.isError ?? false, false);
    // Edit SurExtra, OddKey, and TwoOddKeys -> extra-field values AND lone-surrogate keys must survive verbatim!
    const w2 = await bld.call("add_observations", {
      observations: [
        { entityName: "SurExtra", contents: ["more"] },
        { entityName: "OddKey", contents: ["new"] },
        { entityName: "TwoOddKeys", contents: ["new"] },
      ],
    });
    assert.equal(w2.result?.isError ?? false, false);
    await bld.close();

    const saved = fs.readFileSync(fSur, "utf8").split("\n").filter(Boolean);
    assert(saved.includes(lineObs), `Untouched loneSurrogate line changed: ${saved.join("\n")}`);
    assert(saved.includes(lineName), `Untouched loneSurrogateName line changed: ${saved.join("\n")}`);
    assert(
      saved.includes('{"type":"entity","name":"SurExtra","entityType":"t","observations":["x","more"],"note":"\\ud83d"}'),
      `Extra field lone surrogate value changed: ${saved.join("\n")}`
    );
    assert(
      saved.includes('{"type":"entity","name":"OddKey","entityType":"t","observations":["o","new"],"\\ud83d":1,"after":{"keep":[1,2]}}'),
      `oddKey extra field changed: ${saved.join("\n")}`
    );
    assert(
      saved.includes('{"type":"entity","name":"TwoOddKeys","entityType":"t","observations":["o","new"],"\\ud83d":1,"\\ud83e":2}'),
      `twoOddKeys extra fields changed or collapsed: ${saved.join("\n")}`
    );
    passed++;
    console.log("PASS 3: Lone surrogate escapes preserved verbatim in untouched lines and in extra-field values & keys (oddKey, twoOddKeys)");
  }

  // 4. Deeply nested extra field (> 128 levels) preserved verbatim as unreadable while valid notes work
  {
    const fDeep = path.join(tmpDir, "deep-nesting.jsonl");
    const deepVal = "[".repeat(200) + "1" + "]".repeat(200);
    const deepLine = `{"type":"entity","name":"TooDeep","entityType":"t","observations":["x"],"nest":${deepVal}}`;
    const okLine = '{"type":"entity","name":"Shallow","entityType":"t","observations":["ok"]}';
    fs.writeFileSync(fDeep, `${deepLine}\n${okLine}\n`, "utf8");

    const bld = startServer("blood", binPath, [], fDeep);
    await bld.init();
    const r = await bld.call("read_graph", {});
    assert.equal(r.result?.isError ?? false, false);
    assert.deepEqual(r.result.structuredContent.entities.map((e) => e.name), ["Shallow"]);
    const w = await bld.call("create_entities", { entities: [{ name: "AfterDeep", entityType: "t", observations: [] }] });
    assert.equal(w.result?.isError ?? false, false);
    await bld.close();

    const saved = fs.readFileSync(fDeep, "utf8");
    assert(saved.includes(deepLine), "Deeply nested line was dropped or modified!");
    passed++;
    console.log("PASS 4: Extra field nested > 128 levels kept intact as unreadable while valid notes work");
  }

  // 5. Read-only file: bloody-tools-memory MUST refuse writes and leave file read-only & untouched
  {
    const fRo = path.join(tmpDir, "readonly.jsonl");
    const initial = '{"type":"entity","name":"Keep","entityType":"T","observations":["ro"]}\n';
    fs.writeFileSync(fRo, initial, "utf8");
    fs.chmodSync(fRo, 0o444);
    try {
      const bld = startServer("blood", binPath, [], fRo);
      await bld.init();
      const r = await bld.call("read_graph", {});
      assert.equal(r.result?.isError ?? false, false, "Read-only file should still be readable");
      const w = await bld.call("create_entities", { entities: [{ name: "New", entityType: "T", observations: [] }] });
      assert.equal(w.result?.isError, true, "Expected write to read-only file to be refused");
      await bld.close();
      assert.equal(fs.readFileSync(fRo, "utf8"), initial, "Read-only file contents changed!");
      const st = fs.statSync(fRo);
      assert.equal(st.mode & 0o200, 0, "Read-only bit was cleared!");
      passed++;
      console.log("PASS 5: Read-only file readable, write refused, contents & read-only attribute preserved");
    } finally {
      fs.chmodSync(fRo, 0o666);
    }
  }

  // 6. Symlink behavior (if OS permits symlink creation without admin)
  {
    const targetOff = path.join(tmpDir, "sym-target-off.jsonl");
    const linkOff = path.join(tmpDir, "sym-link-off.jsonl");
    const targetBld = path.join(tmpDir, "sym-target-bld.jsonl");
    const linkBld = path.join(tmpDir, "sym-link-bld.jsonl");
    const seed = '{"type":"entity","name":"SymNode","entityType":"T","observations":["from-target"]}\n';
    fs.writeFileSync(targetOff, seed, "utf8");
    fs.writeFileSync(targetBld, seed, "utf8");
    let createdSymlink = false;
    try {
      fs.symlinkSync(targetOff, linkOff);
      fs.symlinkSync(targetBld, linkBld);
      createdSymlink = true;
    } catch (err) {
      console.log(`SKIP 6: Symlink test skipped (host requires privilege to create symlinks: ${err.code})`);
    }
    if (createdSymlink) {
      const off = startServer("official", process.execPath, [officialPath], linkOff);
      const bld = startServer("blood", binPath, [], linkBld);
      await off.init();
      await bld.init();
      const rOff = await off.call("read_graph", {});
      const rBld = await bld.call("read_graph", {});
      assert.deepEqual(rBld.result, rOff.result, "Symlink read mismatch");
      const wOff = await off.call("create_entities", { entities: [{ name: "AfterSym", entityType: "T", observations: [] }] });
      const wBld = await bld.call("create_entities", { entities: [{ name: "AfterSym", entityType: "T", observations: [] }] });
      assert.deepEqual(wBld.result, wOff.result, "Symlink write mismatch");
      await off.close();
      await bld.close();
      assert.equal(fs.lstatSync(linkBld).isSymbolicLink(), fs.lstatSync(linkOff).isSymbolicLink(), "Symlink replacement behavior differed");
      assert.equal(fs.readFileSync(linkBld, "utf8"), fs.readFileSync(linkOff, "utf8"));
      passed++;
      console.log(`PASS 6: Symlink read & save matched official (post-save isSymbolicLink=${fs.lstatSync(linkBld).isSymbolicLink()})`);
    }
  }

  // 7. Closed client stdout while replies are pending: file stays whole, no lock/tmp left, server exits cleanly by itself
  {
    const pipeDir = fs.mkdtempSync(path.join(tmpDir, "closed-out-"));
    const fPipe = path.join(pipeDir, "mem.jsonl");
    const seedLines = Array.from({ length: 160 }, (_, i) =>
      JSON.stringify({ type: "entity", name: `Seed${i}`, entityType: "T", observations: ["x".repeat(400)] })
    );
    fs.writeFileSync(fPipe, seedLines.join("\n") + "\n", "utf8");

    const p = spawn(binPath, ["--file", fPipe], {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let initBuf = "";
    let stderr = "";
    p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
    p.stdin.on("error", () => {});

    await new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error(`closed-out init timeout. stderr=${stderr}`)), 10_000);
      t.unref();
      const onData = (chunk) => {
        initBuf += chunk;
        if (initBuf.includes("\n")) {
          clearTimeout(t);
          p.stdout.off("data", onData);
          resolve();
        }
      };
      p.stdout.setEncoding("utf8").on("data", onData);
      p.stdin.write(
        JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "initialize",
          params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "closed-out", version: "1" } },
        }) + "\n"
      );
    });
    p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

    // Queue a save + several large read_graph replies (~100 KiB each), keep stdin open, and close stdout immediately.
    const batch = [
      JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/call",
        params: { name: "create_entities", arguments: { entities: [{ name: "BeforePipeClose", entityType: "T", observations: ["whole"] }] } },
      }),
      ...Array.from({ length: 8 }, (_, k) =>
        JSON.stringify({ jsonrpc: "2.0", id: 10 + k, method: "tools/call", params: { name: "read_graph", arguments: {} } })
      ),
    ].join("\n") + "\n";

    const exitResult = new Promise((resolve) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        resolve({ timedOut: true, code: null, signal: "SIGKILL" });
      }, 8_000);
      t.unref();
      p.once("close", (code, signal) => {
        clearTimeout(t);
        resolve({ timedOut: false, code, signal });
      });
    });

    p.stdin.write(batch);
    p.stdout.destroy();

    const exited = await exitResult;
    p.stdin.destroy();
    assert.equal(exited.timedOut, false, `Server hung instead of exiting on closed stdout. stderr=${stderr}`);
    assert.equal(exited.signal, null, `Server terminated by signal ${exited.signal}`);
    assert.equal(exited.code, 0, `Expected clean exit 0 on closed stdout, got code=${exited.code} stderr=${stderr}`);

    const savedLines = fs.readFileSync(fPipe, "utf8").split("\n").filter(Boolean);
    assert.equal(savedLines.length, 161, `Expected 161 whole lines after save, got ${savedLines.length}`);
    const parsedNames = savedLines.map((l) => JSON.parse(l).name);
    assert(parsedNames.includes("BeforePipeClose"), "Saved entity missing after closed-stdout exit");

    const leftovers = fs.readdirSync(pipeDir).filter((n) => n !== "mem.jsonl");
    assert.deepEqual(leftovers, [], `Leftover lock/temp files after closed stdout: ${leftovers.join(", ")}`);
    passed++;
    console.log("PASS 7: Closed client stdout exited cleanly (code=0), kept file whole (161/161 lines), and left 0 lock/tmp files");
  }

  // 8. Closed stderr during saves (broken line & dead-PID stale lock) + unread stderr with 5,000 broken lines
  {
    const runClosedStderrSave = async (label, setupFn) => {
      const dir = fs.mkdtempSync(path.join(tmpDir, `closed-err-${label}-`));
      const f = path.join(dir, "mem.jsonl");
      setupFn(f);

      const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
      let buf = "";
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
      p.on("close", (code, sig) => {
        for (const [, w] of waiters) w.reject(new Error(`${label}: exited early code=${code} sig=${sig}`));
        waiters.clear();
      });
      const ask = (method, params = {}) =>
        new Promise((resolve, reject) => {
          const id = ++nextId;
          const t = setTimeout(() => reject(new Error(`${label}: timeout on ${method}`)), 10_000);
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
          p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
        });

      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "err", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

      // Close the client's read end of stderr BEFORE the save that emits warnings.
      p.stderr.destroy();
      await new Promise((r) => setTimeout(r, 20));

      const res = await ask("tools/call", {
        name: "create_entities",
        arguments: { entities: [{ name: `Saved_${label}`, entityType: "t", observations: ["ok"] }] },
      });
      assert.equal(res.result?.isError ?? false, false, `${label}: save failed with closed stderr: ${JSON.stringify(res)}`);

      p.stdin.end();
      const closeRes = await new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${label}: server hung after stdin EOF with closed stderr`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(closeRes.signal, null, `${label}: unexpected signal ${closeRes.signal}`);
      assert.equal(closeRes.code, 0, `${label}: expected exit 0, got ${closeRes.code}`);

      const saved = fs.readFileSync(f, "utf8");
      assert(saved.includes(`"name":"Saved_${label}"`), `${label}: saved entity missing`);
      const leftovers = fs.readdirSync(dir).filter((n) => n !== "mem.jsonl");
      assert.deepEqual(leftovers, [], `${label}: leftover lock/break/stale/tmp files: ${leftovers.join(", ")}`);
    };

    // 8a: notes file contains a broken line (triggers warning while lock is held)
    await runClosedStderrSave("broken-line", (f) => {
      fs.writeFileSync(f, 'broken line\n{"type":"entity","name":"Base","entityType":"t","observations":[]}\n', "utf8");
    });

    // 8b: dead-PID stale lock exists (triggers lock-breaking warning while .break/.stale exist)
    await runClosedStderrSave("dead-lock", (f) => {
      fs.writeFileSync(f, '{"type":"entity","name":"Base","entityType":"t","observations":[]}\n', "utf8");
      fs.writeFileSync(
        `${f}.lock`,
        JSON.stringify({ pid: 99999999, hostname: os.hostname(), token: "deadbeef0123456789abcdef01234567" }),
        "utf8"
      );
    });

    // 8c: 5,000 broken lines with an unread stderr pipe must not block a save
    {
      const dir = fs.mkdtempSync(path.join(tmpDir, "unread-err-5000-"));
      const f = path.join(dir, "mem.jsonl");
      const broken = Array.from({ length: 5000 }, (_, i) => `broken line ${i}`).join("\n");
      fs.writeFileSync(f, `${broken}\n{"type":"entity","name":"Valid","entityType":"t","observations":[]}\n`, "utf8");

      const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
      // Explicitly pause stderr and never read it so the OS pipe buffer would fill if warnings were uncapped.
      p.stderr.pause();
      let buf = "";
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
      const ask = (method, params = {}) =>
        new Promise((resolve, reject) => {
          const id = ++nextId;
          const t = setTimeout(() => reject(new Error(`unread-err-5000: timeout on ${method} (blocked on unread stderr?)`)), 10_000);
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
          p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
        });

      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "unread", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

      const res = await ask("tools/call", {
        name: "create_entities",
        arguments: { entities: [{ name: "After5000Broken", entityType: "t", observations: ["saved"] }] },
      });
      assert.equal(res.result?.isError ?? false, false, `unread-err-5000 save failed: ${JSON.stringify(res)}`);

      p.stdin.end();
      const closeRes = await new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error("unread-err-5000: server hung after stdin EOF"));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(closeRes.signal, null, `unread-err-5000: unexpected signal ${closeRes.signal}`);
      assert.equal(closeRes.code, 0, `unread-err-5000: expected exit 0, got ${closeRes.code}`);

      const saved = fs.readFileSync(f, "utf8");
      assert(saved.includes('"name":"After5000Broken"'), "Entity missing after 5,000-broken-lines save");
      const leftovers = fs.readdirSync(dir).filter((n) => n !== "mem.jsonl");
      assert.deepEqual(leftovers, [], `unread-err-5000 leftover files: ${leftovers.join(", ")}`);
    }

    // 8d: 1,000 read_graph calls + final save on a file with 6 broken lines and an unread stderr pipe
    {
      const dir = fs.mkdtempSync(path.join(tmpDir, "unread-err-many-"));
      const f = path.join(dir, "mem.jsonl");
      fs.writeFileSync(f, "broken\n".repeat(6) + '{"type":"entity","name":"A","entityType":"t","observations":[]}\n', "utf8");

      const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
      p.stderr.pause();
      let buf = "";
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
      const ask = (method, params = {}) =>
        new Promise((resolve, reject) => {
          const id = ++nextId;
          const t = setTimeout(() => reject(new Error(`unread-err-many: timeout on ${method} (id=${id})`)), 10_000);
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
          p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
        });

      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "unread-many", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

      for (let i = 0; i < 1000; i++) {
        const r = await ask("tools/call", { name: "read_graph", arguments: {} });
        assert.equal(r.result?.isError ?? false, false, `unread-err-many read ${i} failed`);
      }
      const w = await ask("tools/call", {
        name: "create_entities",
        arguments: { entities: [{ name: "After1000Reads", entityType: "t", observations: [] }] },
      });
      assert.equal(w.result?.isError ?? false, false, `unread-err-many final save failed: ${JSON.stringify(w)}`);

      p.stdin.end();
      const closeRes = await new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error("unread-err-many: server hung after stdin EOF"));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(closeRes.signal, null, `unread-err-many: unexpected signal ${closeRes.signal}`);
      assert.equal(closeRes.code, 0, `unread-err-many: expected exit 0, got ${closeRes.code}`);

      const saved = fs.readFileSync(f, "utf8");
      assert(saved.includes('"name":"After1000Reads"'), "Entity missing after 1,000 unread-stderr reads + save");
      const leftovers = fs.readdirSync(dir).filter((n) => n !== "mem.jsonl");
      assert.deepEqual(leftovers, [], `unread-err-many leftover files: ${leftovers.join(", ")}`);
    }

    passed++;
    const sigNote = process.platform === "win32" ? " (POSIX SIGPIPE path not checked on this system)" : "";
    console.log(`PASS 8: Closed stderr (broken line + dead lock) and unread stderr (5,000 broken lines + 1,000 reads) saved cleanly with 0 leftovers${sigNote}`);
  }

  // 9. Already-full unread stderr pipe + dead-PID lock + unreadable line:
  //    no warning is written while any lock or SAVING state is held, so reply arrives, note saves,
  //    0 lock/break/stale/tmp files remain, and on Linux/macOS one SIGTERM ends it in < 2s (exit 143).
  //    On Linux/macOS, uses mkfifo (reader O_NONBLOCK never reading, writer O_NONBLOCK filled to EAGAIN
  //    down to single bytes, then reopened O_WRONLY blocking and passed directly as stderr: no dd, no Node reader).
  if (process.platform === "win32") {
    const dir = fs.mkdtempSync(path.join(tmpDir, "full-unread-err-"));
    const mem = path.join(dir, "m.jsonl");
    const trigger = path.join(dir, "fill.now");
    const filled = path.join(dir, "filled.ok");
    const srvPidFile = path.join(dir, "srv.pid");
    const fillerPidFile = path.join(dir, "filler.pid");
    const srvExitFile = path.join(dir, "srv.exit");
    fs.writeFileSync(mem, 'broken line\n{"type":"entity","name":"Base","entityType":"t","observations":[]}\n', "utf8");

    const wrapperCode = `
      const { spawn } = require("node:child_process");
      const fs = require("node:fs");
      const [bin, mem, trigger, filled, srvPidFile, fillerPidFile, srvExitFile] = process.argv.slice(1);
      const srv = spawn(bin, ["--file", mem], { stdio: ["inherit", "inherit", "inherit"], windowsHide: true });
      fs.writeFileSync(srvPidFile, String(srv.pid));
      let filler = null;
      const iv = setInterval(() => {
        if (fs.existsSync(trigger)) {
          clearInterval(iv);
          filler = spawn(process.execPath, ["-e", "process.stderr.write(Buffer.alloc(512 * 1024, 65))"], {
            stdio: ["ignore", "ignore", "inherit"],
            windowsHide: true,
          });
          fs.writeFileSync(fillerPidFile, String(filler.pid));
          setTimeout(() => fs.writeFileSync(filled, "ok"), 150);
        }
      }, 10);
      srv.on("close", (code, signal) => {
        clearInterval(iv);
        fs.writeFileSync(srvExitFile, JSON.stringify({ code, signal }));
        if (filler) { try { filler.kill("SIGKILL"); } catch {} }
        process.exit(code ?? 1);
      });
    `;

    const p = spawn(
      process.execPath,
      ["-e", wrapperCode, binPath, mem, trigger, filled, srvPidFile, fillerPidFile, srvExitFile],
      { stdio: ["pipe", "pipe", "pipe"], windowsHide: true }
    );
    p.stderr.pause();
    let buf = "";
    const waiters = new Map();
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
    const ask = (id, method, params, timeoutMs = 5000) =>
      new Promise((resolve, reject) => {
        const t = setTimeout(() => reject(new Error(`full-unread-err timeout (${timeoutMs}ms) on ${method}`)), timeoutMs);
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
        p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
      });

    try {
      await ask(1, "initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "full-err", version: "1" },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

      fs.writeFileSync(trigger, "go", "utf8");
      while (!fs.existsSync(filled)) {
        await new Promise((r) => setTimeout(r, 15));
      }

      fs.writeFileSync(
        `${mem}.lock`,
        JSON.stringify({ pid: 99999999, hostname: os.hostname(), token: "deadbeef0123456789abcdef01234567" }),
        "utf8"
      );

      const res = await ask(
        2,
        "tools/call",
        { name: "create_entities", arguments: { entities: [{ name: "AfterFullErr", entityType: "t", observations: ["ok"] }] } },
        5000
      );
      assert.equal(res.result?.isError ?? false, false, `full-unread-err save failed: ${JSON.stringify(res)}`);

      const saved = fs.readFileSync(mem, "utf8");
      assert(saved.includes("broken line"), "Unreadable line missing after full-stderr save");
      assert(saved.includes('"name":"Base"'), "Existing entity missing after full-stderr save");
      assert(saved.includes('"name":"AfterFullErr"'), "New entity missing after full-stderr save");

      const leftovers = fs
        .readdirSync(dir)
        .filter((n) => n.startsWith("m.jsonl") && n !== "m.jsonl");
      assert.deepEqual(leftovers, [], `Leftover lock/break/stale/tmp files with full stderr: ${leftovers.join(", ")}`);

      // End stdin and verify clean exit 0 without killing the server.
      p.stdin.end();
      const exitRes = await new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error("full-unread-err: server hung after stdin EOF on full stderr pipe"));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(exitRes.signal, null, `full-unread-err: unexpected signal ${exitRes.signal}`);
      assert.equal(exitRes.code, 0, `full-unread-err: expected exit 0, got ${exitRes.code}`);

      console.log("PASS 9: Full unread stderr (dead lock + broken line) replied, saved note, exited 0, and left 0 lock/tmp files (POSIX mkfifo + SIGTERM check not checked on this system)");
      passed++;
    } finally {
      for (const pf of [srvPidFile, fillerPidFile]) {
        if (fs.existsSync(pf)) {
          const pid = Number(fs.readFileSync(pf, "utf8").trim());
          if (pid > 0) {
            try {
              process.kill(pid, "SIGKILL");
            } catch {}
          }
        }
      }
      if (p.exitCode === null && p.signalCode === null) {
        p.kill("SIGKILL");
      }
      await new Promise((r) => (p.exitCode !== null || p.signalCode !== null ? r() : p.once("close", r)));
    }
  } else {
    const dir = fs.mkdtempSync(path.join(tmpDir, "full-unread-err-"));
    const mem = path.join(dir, "m.jsonl");
    const fifoPath = path.join(dir, "stderr.fifo");
    fs.writeFileSync(mem, 'broken line\n{"type":"entity","name":"Base","entityType":"t","observations":[]}\n', "utf8");

    execFileSync("mkfifo", [fifoPath]);
    const readerFd = fs.openSync(fifoPath, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
    const nbWriterFd = fs.openSync(fifoPath, fs.constants.O_WRONLY | fs.constants.O_NONBLOCK);
    const chunk = Buffer.alloc(4096, 65);
    const oneByte = Buffer.alloc(1, 65);
    for (;;) {
      try {
        fs.writeSync(nbWriterFd, chunk);
      } catch (err) {
        if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
        throw err;
      }
    }
    for (;;) {
      try {
        fs.writeSync(nbWriterFd, oneByte);
      } catch (err) {
        if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
        throw err;
      }
    }
    fs.closeSync(nbWriterFd);
    // Reopen without O_NONBLOCK so the server gets a blocking write fd to a 100%-full FIFO.
    const blockingWriteFd = fs.openSync(fifoPath, fs.constants.O_WRONLY);

    const p = spawn(binPath, ["--file", mem], { stdio: ["pipe", "pipe", blockingWriteFd] });
    let buf = "";
    const waiters = new Map();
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
    const ask = (id, method, params, timeoutMs = 5000) =>
      new Promise((resolve, reject) => {
        const t = setTimeout(() => reject(new Error(`full-unread-err timeout (${timeoutMs}ms) on ${method}`)), timeoutMs);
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
        p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
      });

    try {
      // Quiet start: initialize must be answered immediately even with a 100%-full stderr FIFO.
      await ask(1, "initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "full-err", version: "1" },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

      // Plant a dead-PID lock alongside the unreadable line already in m.jsonl.
      fs.writeFileSync(
        `${mem}.lock`,
        JSON.stringify({ pid: 99999999, hostname: os.hostname(), token: "deadbeef0123456789abcdef01234567" }),
        "utf8"
      );

      // Reply must arrive and note must save even though stderr FIFO is 100% full and unread.
      const res = await ask(
        2,
        "tools/call",
        { name: "create_entities", arguments: { entities: [{ name: "AfterFullErr", entityType: "t", observations: ["ok"] }] } },
        5000
      );
      assert.equal(res.result?.isError ?? false, false, `full-unread-err save failed: ${JSON.stringify(res)}`);

      const saved = fs.readFileSync(mem, "utf8");
      assert(saved.includes("broken line"), "Unreadable line missing after full-stderr save");
      assert(saved.includes('"name":"Base"'), "Existing entity missing after full-stderr save");
      assert(saved.includes('"name":"AfterFullErr"'), "New entity missing after full-stderr save");

      const leftovers = fs
        .readdirSync(dir)
        .filter((n) => n.startsWith("m.jsonl") && n !== "m.jsonl");
      assert.deepEqual(leftovers, [], `Leftover lock/break/stale/tmp files with full stderr: ${leftovers.join(", ")}`);

      const exited = new Promise((resolve) => {
        const t = setTimeout(() => resolve({ timedOut: true, code: null, signal: null }), 2000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ timedOut: false, code, signal });
        });
      });
      const t0 = Date.now();
      p.kill("SIGTERM");
      const ex = await exited;
      const stopMs = Date.now() - t0;
      assert.equal(ex.timedOut, false, "Server did not exit within 2s after SIGTERM while blocked on full stderr FIFO");
      assert.equal(ex.code, 143, `Expected exit 143 on SIGTERM with full stderr FIFO, got ${JSON.stringify(ex)}`);
      const postLeftovers = fs
        .readdirSync(dir)
        .filter((n) => n.startsWith("m.jsonl") && n !== "m.jsonl");
      assert.deepEqual(postLeftovers, [], `Leftover files after SIGTERM: ${postLeftovers.join(", ")}`);
      console.log(`PASS 9: Full unread stderr FIFO (dead lock + broken line) replied, saved note, 0 leftovers, and SIGTERM exited 143 in ${stopMs} ms`);
      passed++;
    } finally {
      if (p.exitCode === null && p.signalCode === null) {
        p.kill("SIGKILL");
      }
      await new Promise((r) => (p.exitCode !== null || p.signalCode !== null ? r() : p.once("close", r)));
      try { fs.closeSync(blockingWriteFd); } catch {}
      try { fs.closeSync(readerFd); } catch {}
      try { fs.unlinkSync(fifoPath); } catch {}
    }
  }

  // 10. Repeated-character search must stay linear (no quadratic backtracking):
  //     (a) one 5 MiB field of 'a' with query 1000*'a'+'b'
  //     (b) 13,000 rows of 400*'-' with query 80*'-'+'x'
  //     Each must stay within 10x a plain no-match search on the same file in the same run.
  {
    const medOf = (arr) => [...arr].sort((a, b) => a - b)[arr.length >> 1];
    const checkRepeatLinear = async (tag, content, repeatQuery, expectHitQuery, expectHitCount) => {
      const f = path.join(tmpDir, `repeat-${tag}.jsonl`);
      fs.writeFileSync(f, content, "utf8");
      const srv = startServer(`blood-repeat-${tag}`, binPath, [], f);
      await srv.init();
      // Prove the file actually loaded with the expected entities before timing misses.
      const hitRes = await srv.call("search_nodes", { query: expectHitQuery, observationLimit: 0 });
      assert.equal(
        hitRes.result?.structuredContent?.entities?.length,
        expectHitCount,
        `${tag}: expected ${expectHitCount} entities for ${expectHitQuery}`
      );
      const plainTimes = [];
      const repeatTimes = [];
      for (let i = 0; i < 3; i++) {
        const t0 = performance.now();
        const rPlain = await srv.call("search_nodes", { query: "zzzz" });
        plainTimes.push(performance.now() - t0);
        assert.equal(rPlain.result?.structuredContent?.entities?.length, 0, `${tag}: plain miss expected 0 hits`);

        const t1 = performance.now();
        const rRep = await srv.call("search_nodes", { query: repeatQuery });
        repeatTimes.push(performance.now() - t1);
        assert.equal(rRep.result?.structuredContent?.entities?.length, 0, `${tag}: repeat miss expected 0 hits`);
      }
      await srv.close();
      const plainMs = medOf(plainTimes);
      const repeatMs = medOf(repeatTimes);
      const limitMs = Math.max(plainMs * 10, 20);
      assert(
        repeatMs <= limitMs,
        `${tag}: repeat search too slow (${repeatMs.toFixed(1)} ms vs plain ${plainMs.toFixed(1)} ms, limit ${limitMs.toFixed(1)} ms)`
      );
      return { plainMs, repeatMs };
    };

    const bigA = JSON.stringify({ type: "entity", name: "BigA", entityType: "T", observations: ["a".repeat(5 * 1024 * 1024)] }) + "\n";
    const rA = await checkRepeatLinear("5mb-a", bigA, "a".repeat(1000) + "b", "BigA", 1);

    const dashRow = JSON.stringify({ type: "entity", name: "Dash", entityType: "T", observations: ["-".repeat(400)] }) + "\n";
    const rDash = await checkRepeatLinear("13k-dash", dashRow.repeat(13000), "-".repeat(80) + "x", "Dash", 13000);

    console.log(
      `PASS 10: Repeated-character search stayed linear (5MB 'a': ${rA.repeatMs.toFixed(1)} vs plain ${rA.plainMs.toFixed(1)} ms; 13k dashes: ${rDash.repeatMs.toFixed(1)} vs plain ${rDash.plainMs.toFixed(1)} ms)`
    );
    passed++;
  }

  console.log(`EDGE FILE TESTS PASSED (${passed} passed)`);
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
