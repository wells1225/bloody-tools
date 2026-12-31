// Installs @modelcontextprotocol/server-sequential-thinking@2.2.2 into a temporary folder
// and verifies SHA-256 of dist/index.js and dist/lib.js.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const OFFICIAL_VERSION = "2.2.2";
export const OFFICIAL_INDEX_SHA256 = "c0b9e03bfc93ac4e9cd8b0c45490e920e5eda0c823f19a3c13c006ed9c528ada";
export const OFFICIAL_LIB_SHA256 = "996798fb3c1f1d4c5705263f1209474f2703c82376be5fb5b9c87673fd157199";

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function verifyInstalled(indexPath, libPath, pkgJsonPath) {
  if (!fs.existsSync(indexPath) || !fs.existsSync(libPath) || !fs.existsSync(pkgJsonPath)) return false;
  const pkg = JSON.parse(fs.readFileSync(pkgJsonPath, "utf8"));
  if (pkg.version !== OFFICIAL_VERSION) return false;
  return sha256File(indexPath) === OFFICIAL_INDEX_SHA256 && sha256File(libPath) === OFFICIAL_LIB_SHA256;
}

export function ensureOfficialThinking222(explicitPath) {
  if (explicitPath) {
    const resolved = path.resolve(explicitPath);
    const libPath = path.join(path.dirname(resolved), "lib.js");
    assert(fs.existsSync(resolved), `Official index.js not found: ${resolved}`);
    assert.equal(sha256File(resolved), OFFICIAL_INDEX_SHA256, `SHA-256 mismatch for ${resolved}`);
    assert.equal(sha256File(libPath), OFFICIAL_LIB_SHA256, `SHA-256 mismatch for ${libPath}`);
    return resolved;
  }
  const cacheDir = path.join(os.tmpdir(), `bloody-tools-official-sequential-${OFFICIAL_VERSION}`);
  const pkgRoot = path.join(cacheDir, "node_modules", "@modelcontextprotocol", "server-sequential-thinking");
  const indexPath = path.join(pkgRoot, "dist", "index.js");
  const libPath = path.join(pkgRoot, "dist", "lib.js");
  const pkgJsonPath = path.join(pkgRoot, "package.json");
  if (verifyInstalled(indexPath, libPath, pkgJsonPath)) {
    return indexPath;
  }
  fs.rmSync(cacheDir, { recursive: true, force: true });
  fs.mkdirSync(cacheDir, { recursive: true });
  fs.writeFileSync(path.join(cacheDir, "package.json"), JSON.stringify({ name: "tmp-official-thinking", private: true }) + "\n");
  const npmCli = path.join(path.dirname(process.execPath), "node_modules", "npm", "bin", "npm-cli.js");
  execFileSync(
    process.execPath,
    [
      npmCli,
      "install",
      "--ignore-scripts",
      "--no-audit",
      "--no-fund",
      `--prefix=${cacheDir}`,
      `@modelcontextprotocol/server-sequential-thinking@${OFFICIAL_VERSION}`,
    ],
    { cwd: cacheDir, stdio: ["ignore", "pipe", "pipe"], windowsHide: true }
  );
  assert(verifyInstalled(indexPath, libPath, pkgJsonPath), `Installed @modelcontextprotocol/server-sequential-thinking@${OFFICIAL_VERSION} failed SHA-256 check`);
  return indexPath;
}
