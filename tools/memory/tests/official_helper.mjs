// Installs @modelcontextprotocol/server-memory@2.2.4 into a temporary folder and verifies its SHA-256.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const OFFICIAL_VERSION = "2.2.4";
export const OFFICIAL_INDEX_SHA256 = "c2f7c11e923063b2bae9d4e0a56756666251ba42b646a9fa63d9cb0f0d38457c";

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function verifyInstalled(indexPath, pkgJsonPath) {
  if (!fs.existsSync(indexPath) || !fs.existsSync(pkgJsonPath)) return false;
  const pkg = JSON.parse(fs.readFileSync(pkgJsonPath, "utf8"));
  if (pkg.version !== OFFICIAL_VERSION) return false;
  return sha256File(indexPath) === OFFICIAL_INDEX_SHA256;
}

export function ensureOfficialMemory224(explicitPath) {
  if (explicitPath) {
    const resolved = path.resolve(explicitPath);
    assert(fs.existsSync(resolved), `Official index.js not found: ${resolved}`);
    const actual = sha256File(resolved);
    assert.equal(actual, OFFICIAL_INDEX_SHA256, `SHA-256 mismatch for ${resolved}: got ${actual}`);
    return resolved;
  }
  const cacheDir = path.join(os.tmpdir(), `bloody-tools-official-memory-${OFFICIAL_VERSION}`);
  const pkgRoot = path.join(cacheDir, "node_modules", "@modelcontextprotocol", "server-memory");
  const indexPath = path.join(pkgRoot, "dist", "index.js");
  const pkgJsonPath = path.join(pkgRoot, "package.json");
  if (verifyInstalled(indexPath, pkgJsonPath)) {
    return indexPath;
  }
  fs.rmSync(cacheDir, { recursive: true, force: true });
  fs.mkdirSync(cacheDir, { recursive: true });
  fs.writeFileSync(path.join(cacheDir, "package.json"), JSON.stringify({ name: "tmp-official-memory", private: true }) + "\n");
  const npmCli = path.join(path.dirname(process.execPath), "node_modules", "npm", "bin", "npm-cli.js");
  execFileSync(
    process.execPath,
    [npmCli, "install", "--ignore-scripts", "--no-audit", "--no-fund", `--prefix=${cacheDir}`, `@modelcontextprotocol/server-memory@${OFFICIAL_VERSION}`],
    { cwd: cacheDir, stdio: ["ignore", "pipe", "pipe"], windowsHide: true }
  );
  assert(verifyInstalled(indexPath, pkgJsonPath), `Installed @modelcontextprotocol/server-memory@${OFFICIAL_VERSION} failed SHA-256 check`);
  return indexPath;
}
