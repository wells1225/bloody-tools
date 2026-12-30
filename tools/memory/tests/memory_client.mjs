import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import path from "node:path";
import { createInterface } from "node:readline";

export async function withServer(exe, args, run, { env = process.env, onWarning } = {}) {
  assert(exe, "Pass a path to the server executable");
  const server = spawn(path.resolve(exe), args, {
    env, windowsHide: true, stdio: ["pipe", "pipe", onWarning ? "pipe" : "inherit"],
  });
  if (onWarning) server.stderr.setEncoding("utf8").on("data", onWarning);
  let inputError;
  server.stdin.on("error", err => { inputError = err; });
  await once(server, "spawn");
  const done = once(server, "close");
  const replies = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
  let id = 0;
  async function ask(method, params) {
    const timeout = setTimeout(() => server.kill(), 30000);
    try {
      server.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params }) + "\n");
      const next = await replies.next();
      assert(!next.done, server.killed ? "Server timed out" : inputError?.message ?? "Server closed stdout");
      const reply = JSON.parse(next.value);
      assert.equal(reply.id, id);
      if (reply.error || !reply.result || reply.result.isError) {
        assert.fail(reply.error?.message ?? reply.result?.content?.[0]?.text ?? "Invalid server response");
      }
      return reply.result;
    } finally {
      clearTimeout(timeout);
    }
  }
  let completed = false;
  try {
    await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "recall", version: "1" } });
    server.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
    await ask("tools/list", {});
    const result = await run((name, args) => ask("tools/call", { name, arguments: args }));
    completed = true;
    return result;
  } finally {
    server.stdin.end();
    const timeout = setTimeout(() => server.kill(), 5000);
    try {
      const status = await done;
      if (completed) {
        if (inputError) throw inputError;
        assert.deepEqual(status, [0, null]);
      }
    } finally {
      clearTimeout(timeout);
    }
  }
}
