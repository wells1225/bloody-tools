"""Shared stdio MCP client and isolated temporary Git repo helpers for bloody-tools-git tests."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import Any


ROOT_DIR = Path(__file__).resolve().parents[3]
DEFAULT_BLOODY_TOOLS_GIT = ROOT_DIR / "target" / ("bloody-tools-git.exe" if os.name == "nt" else "bloody-tools-git")
DEFAULT_OFFICIAL_VENV_PY = (
    Path(tempfile.gettempdir()) / "bloody-tools-official-git-2026.12.25" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
)


def host_private_tokens() -> list[str]:
    """Host-identifying strings that must never appear in any tool output or error."""
    tokens: list[str] = []
    for k in ("USERNAME", "USER"):
        v = os.environ.get(k, "").strip()
        if v and len(v) >= 3:
            tokens.append(v)
    for k in ("USERPROFILE", "HOME"):
        v = os.environ.get(k, "").strip()
        if v and len(v) >= 4:
            tokens.append(v)
            tokens.append(v.replace("\\", "/"))
    seen: set[str] = set()
    out: list[str] = []
    for t in tokens:
        tl = t.lower()
        if tl not in seen:
            seen.add(tl)
            out.append(t)
    return out


def assert_no_host_privacy_leak(text: str, allowed_temp_root: Path, label: str = "") -> None:
    """Assert `text` contains no real host username or home directory outside `allowed_temp_root`."""
    # Redact the temporary directory path itself (which on Windows lives under C:\Users\<name>\AppData\Local\Temp\...)
    # before checking for accidental leaks of the host username or real home directory.
    t_norm = text.replace("\\", "/")
    temp_norm = str(allowed_temp_root.resolve()).replace("\\", "/")
    temp_raw = str(allowed_temp_root).replace("\\", "/")
    scrubbed = t_norm.replace(temp_norm, "<TMP>").replace(temp_raw, "<TMP>")
    if os.name == "nt":
        # Case-insensitive removal of temp root on Windows
        import re
        scrubbed = re.sub(re.escape(temp_norm), "<TMP>", scrubbed, flags=re.IGNORECASE)
        scrubbed = re.sub(re.escape(temp_raw), "<TMP>", scrubbed, flags=re.IGNORECASE)
    low = scrubbed.lower()
    for tok in host_private_tokens():
        if tok.lower() in low:
            raise AssertionError(
                f"Privacy leak ({label}): found private token {tok!r} in output: {scrubbed[:300]!r}"
            )


def make_isolated_env(temp_root: Path, extra: dict[str, str] | None = None) -> dict[str, str]:
    """Build an isolated environment pointing all Git/home config inside `temp_root`."""
    home = temp_root / "isolated_home"
    xdg = temp_root / "isolated_xdg"
    sub_tmp = temp_root / "isolated_tmp"
    home.mkdir(parents=True, exist_ok=True)
    xdg.mkdir(parents=True, exist_ok=True)
    sub_tmp.mkdir(parents=True, exist_ok=True)
    gitconfig = temp_root / "isolated_gitconfig"
    if not gitconfig.exists():
        gitconfig.write_text("", encoding="utf-8")

    env: dict[str, str] = {}
    keep = ("PATH", "SYSTEMROOT", "COMSPEC", "WINDIR", "PATHEXT")
    for k in keep:
        if k in os.environ:
            env[k] = os.environ[k]
    env.update(
        {
            "HOME": str(home),
            "USERPROFILE": str(home),
            "XDG_CONFIG_HOME": str(xdg),
            "TMP": str(sub_tmp),
            "TEMP": str(sub_tmp),
            "TMPDIR": str(sub_tmp),
            "GIT_CONFIG_GLOBAL": str(gitconfig),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "Ada Test",
            "GIT_AUTHOR_EMAIL": "ada@example.test",
            "GIT_COMMITTER_NAME": "Ada Test",
            "GIT_COMMITTER_EMAIL": "ada@example.test",
            "GIT_AUTHOR_DATE": "2026-01-02T03:04:05+05:30",
            "GIT_COMMITTER_DATE": "2026-01-02T03:04:05+05:30",
            "PYTHONUTF8": "1",
            "PYTHONIOENCODING": "utf-8",
        }
    )
    if extra:
        for k, v in extra.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
    return env


def git_run(
    args: list[str],
    cwd: Path,
    env: dict[str, str],
    *,
    check: bool = True,
    extra_env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    run_env = dict(env)
    if extra_env:
        run_env.update(extra_env)
    res = subprocess.run(
        ["git", *args],
        cwd=str(cwd),
        env=run_env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
    )
    if check and res.returncode != 0:
        raise RuntimeError(
            f"git {args} failed (exit {res.returncode}): {res.stderr.decode('utf-8', 'replace')}"
        )
    return res


def resolve_bloody_tools_git() -> Path:
    env_bin = os.environ.get("BLOODY_TOOLS_GIT_BIN")
    p = Path(env_bin) if env_bin else DEFAULT_BLOODY_TOOLS_GIT
    if not p.is_file():
        raise FileNotFoundError(f"bloody-tools-git binary not found at {p}")
    return p


def resolve_official_cmd() -> list[str]:
    env_py = os.environ.get("OFFICIAL_GIT_PYTHON")
    py = Path(env_py) if env_py else DEFAULT_OFFICIAL_VENV_PY
    if not py.is_file():
        raise FileNotFoundError(
            f"Official mcp-server-git Python not found at {py}; set OFFICIAL_GIT_PYTHON"
        )
    return [str(py), "-X", "utf8", "-m", "mcp_server_git"]


class McpStdioClient:
    """Minimal newline-delimited JSON-RPC 2.0 stdio MCP client."""

    def __init__(
        self,
        argv: list[str],
        env: dict[str, str],
        cwd: Path | None = None,
        *,
        drain_stderr: bool = True,
        max_stderr_bytes: int = 8192,
    ) -> None:
        self.argv = argv
        self._drain_stderr = drain_stderr
        self._max_stderr_bytes = max(0, max_stderr_bytes)
        self._stderr_lock = threading.Lock()
        self._stderr_buf = bytearray()
        self._stderr_thread: threading.Thread | None = None
        self.proc = subprocess.Popen(
            argv,
            cwd=str(cwd) if cwd else None,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self._next_id = 1
        if self._drain_stderr and self.proc.stderr is not None:
            self._stderr_thread = threading.Thread(
                target=self._drain_stderr_loop,
                name="mcp-client-stderr-drain",
                daemon=True,
            )
            self._stderr_thread.start()

    def _drain_stderr_loop(self) -> None:
        stream = self.proc.stderr
        if stream is None:
            return
        try:
            while True:
                chunk = stream.read(4096)
                if not chunk:
                    break
                if self._max_stderr_bytes == 0:
                    continue
                with self._stderr_lock:
                    if len(chunk) >= self._max_stderr_bytes:
                        self._stderr_buf[:] = chunk[-self._max_stderr_bytes :]
                    else:
                        self._stderr_buf.extend(chunk)
                        excess = len(self._stderr_buf) - self._max_stderr_bytes
                        if excess > 0:
                            del self._stderr_buf[:excess]
        except (OSError, ValueError):
            pass

    def _kept_stderr(self, *, wait: bool = False) -> bytes:
        if self._stderr_thread is not None:
            if wait:
                self._stderr_thread.join(timeout=2.0)
            with self._stderr_lock:
                return bytes(self._stderr_buf)
        if self.proc.stderr is not None:
            try:
                return self.proc.stderr.read()
            except (OSError, ValueError):
                return b""
        return b""

    def send(self, obj: dict[str, Any]) -> None:
        assert self.proc.stdin is not None
        line = (json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8")
        self.proc.stdin.write(line)
        self.proc.stdin.flush()

    def recv(self) -> dict[str, Any]:
        assert self.proc.stdout is not None
        line = self.proc.stdout.readline()
        if not line:
            err = self._kept_stderr(wait=True)
            raise EOFError(
                f"Server exited early (rc={self.proc.poll()}): {err.decode('utf-8', 'replace')[-400:]}"
            )
        return json.loads(line.decode("utf-8"))

    def request(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        rid = self._next_id
        self._next_id += 1
        msg: dict[str, Any] = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)
        resp = self.recv()
        assert resp.get("id") == rid, f"Mismatched id: expected {rid}, got {resp}"
        return resp

    def initialize(self, protocol_version: str = "2025-11-25") -> dict[str, Any]:
        resp = self.request(
            "initialize",
            {
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "bloody-tools-git-test", "version": "0.1.0"},
            },
        )
        assert "result" in resp, f"initialize failed: {resp}"
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return resp["result"]

    def list_tools(self) -> list[dict[str, Any]]:
        resp = self.request("tools/list", {})
        assert "result" in resp, f"tools/list failed: {resp}"
        return resp["result"]["tools"]

    def call_tool(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        return self.request("tools/call", {"name": name, "arguments": arguments})

    def close(self) -> tuple[int, bytes]:
        if self.proc.stdin and not self.proc.stdin.closed:
            try:
                self.proc.stdin.close()
            except OSError:
                pass
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
        err = self._kept_stderr(wait=True)
        if self.proc.stdout:
            try:
                self.proc.stdout.close()
            except OSError:
                pass
        if self.proc.stderr:
            try:
                self.proc.stderr.close()
            except OSError:
                pass
        return self.proc.returncode or 0, err


def extract_tool_outcome(resp: dict[str, Any]) -> tuple[str, Any, Any]:
    """Return `(kind, text_or_code, structured)` for comparing two MCP tools/call responses."""
    if "error" in resp:
        err = resp["error"]
        return ("rpc_error", err.get("code"), err.get("message"))
    res = resp["result"]
    is_err = bool(res.get("isError", False))
    content = res.get("content", [])
    text = content[0].get("text", "") if content else ""
    structured = res.get("structuredContent")
    return ("tool_error" if is_err else "ok", text, structured)
