"""bloody-tools-git own-rules tests:
1. --repository / -r that cannot be honored refused at start (exit 1, single error line, never starts).
2. No credential in git's message (partial clone failing lazy fetch with made-up token).
3. Output over 10 MiB capture limit fails cleanly (never returns a cut diff/blob).
4. Missing `git` on PATH returns clean tool error and server stays alive.
5. Child git never reads parent MCP stdin (pipelined calls while slow git hook runs).
6. Closed stdout exits quietly with code 0.
7. Stdin closed during an in-flight call finishes the call, writes the reply, then exits 0.
8. 3,000 calls with unread stderr complete cleanly with 0 stderr bytes and exit 0.
9. GIT_CONFIG_COUNT preservation & non-numeric rejection.
10. Privacy check: no host username or home folder in any answer.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from mcp_client import (
    McpStdioClient,
    assert_no_host_privacy_leak,
    extract_tool_outcome,
    git_run,
    make_isolated_env,
    resolve_bloody_tools_git,
)


def make_repo(td: Path, name: str, env: dict[str, str]) -> Path:
    r = td / name
    r.mkdir()
    git_run(["init", "-b", "main"], r, env)
    git_run(["config", "core.autocrlf", "false"], r, env)
    (r / "a.txt").write_bytes(b"hello\n")
    git_run(["add", "a.txt"], r, env)
    git_run(["commit", "-m", "init"], r, env)
    return r


def test_repository_flag_refused(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_flag", env)
    missing = td / "repo_flag_missing"
    cases = [
        ["--repository", str(missing)],
        [f"--repository={missing}"],
        ["-r", str(missing)],
        [f"-r={repo}"],
        [f"-r{repo}"],
        ["--repository", str(repo), "-r", str(repo)],
        ["--repository"],
    ]
    for argv in cases:
        res = subprocess.run(
            [str(bloody_tools_bin), *argv],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=10,
        )
        assert res.returncode == 1, f"{argv}: expected exit 1, got {res.returncode}"
        assert res.stdout == b"", f"{argv}: expected empty stdout, got {res.stdout!r}"
        err = res.stderr.decode("utf-8", "replace").strip()
        assert "\n" not in err and ("--repository" in err or "does not exist" in err), f"{argv}: unexpected stderr {err!r}"
        assert_no_host_privacy_leak(err, td, f"flag:{argv}")


def test_no_git_stderr_leak_partial_clone(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    # Build an upstream bare repo with a commit holding a blob
    up_src = make_repo(td, "partial_src", env)
    (up_src / "secret_target.txt").write_bytes(b"lazy blob content\n")
    git_run(["add", "secret_target.txt"], up_src, env)
    git_run(["commit", "-m", "add blob"], up_src, env)
    blob_sha = git_run(["rev-parse", "HEAD:secret_target.txt"], up_src, env).stdout.decode().strip()

    bare = td / "partial_origin.git"
    git_run(["clone", "--bare", str(up_src), str(bare)], td, env)
    git_run(["config", "uploadpack.allowFilter", "true"], bare, env)

    # Partial clone with --filter=blob:none and --no-checkout so blob_sha is NOT fetched locally
    pc = td / "partial_clone"
    bare_url = bare.as_uri()
    git_run(
        ["-c", "protocol.file.allow=always", "clone", "--filter=blob:none", "--no-checkout", bare_url, str(pc)],
        td,
        env,
    )

    # Point promisor remote `origin` at a failing URL containing a made-up secret token
    token = "MADEUP_SECRET_TOKEN_987654321"
    bad_url = f"https://alice:{token}@127.0.0.1:1/private/repo.git?api_key={token}#frag_{token}"
    git_run(["remote", "set-url", "origin", bad_url], pc, env)

    # Verify raw git itself fails and mentions the URL/token on stderr
    raw_fail = git_run(["cat-file", "blob", blob_sha], pc, env, check=False)
    assert raw_fail.returncode != 0, "Expected partial clone lazy fetch to fail"

    # Now call bloody-tools-git `git_show` on the unfetched blob: git's message is shown, without the token.
    c = McpStdioClient([str(bloody_tools_bin)], env)
    try:
        c.initialize()
        resp = c.call_tool("git_show", {"repo_path": str(pc), "revision": blob_sha})
        kind, text, _ = extract_tool_outcome(resp)
        assert kind == "tool_error", f"Expected tool_error on failing lazy fetch, got {kind}: {text!r}"
        assert text.startswith("git ") and " failed (exit " in text, f"Unexpected error text: {text!r}"
        assert text.endswith("127.0.0.1:1/private/repo.git?<redacted>"), f"Unexpected error text: {text!r}"
        for forbidden in (token, "alice", "api_key"):
            assert forbidden not in text, f"git stderr leaked {forbidden!r} into answer: {text!r}"
        assert_no_host_privacy_leak(text, td, "partial_clone_err")

        # Ordinary failed git commands say `git <cmd> failed (exit N): <git's message>`
        for tool, args in [
            ("git_diff", {"repo_path": str(up_src), "target": "no_such_ref_xyz"}),
            ("git_show", {"repo_path": str(up_src), "revision": "no_such_ref_xyz"}),
            ("git_branch", {"repo_path": str(up_src), "branch_type": "local", "contains": "no_such_ref_xyz"}),
        ]:
            r2 = c.call_tool(tool, args)
            k2, t2, _ = extract_tool_outcome(r2)
            assert k2 == "tool_error", f"{tool}: expected tool_error, got {k2}"
            assert t2.startswith("git ") and " failed (exit " in t2, f"{tool}: unexpected error {t2!r}"
            assert "): " in t2 and "no_such_ref_xyz" in t2, f"{tool}: git's message is missing: {t2!r}"
            assert_no_host_privacy_leak(t2, td, f"failed_{tool}")
    finally:
        rc, err = c.close()
        assert rc == 0 and err == b"", f"partial_clone server exit={rc} err={err!r}"


def test_capture_limit_exceeded(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_huge", env)
    # Write > 10.5 MiB text file (capture limit is 10 MiB = 10,485,760 bytes)
    big_chunk = (b"0123456789abcdef" * 4 + b"\n")  # 65 bytes
    big_data = big_chunk * 170_000  # ~11.05 MiB
    (repo / "big.txt").write_bytes(big_data)
    git_run(["add", "big.txt"], repo, env)
    git_run(["commit", "-m", "add huge file"], repo, env)

    # Modify huge file so unstaged diff also exceeds 10 MiB
    (repo / "big.txt").write_bytes(b"X" + big_data[1:])

    c = McpStdioClient([str(bloody_tools_bin)], env)
    try:
        c.initialize()
        for label, tool, args in [
            ("huge_show_blob", "git_show", {"repo_path": str(repo), "revision": "HEAD:big.txt"}),
            ("huge_diff_unstaged", "git_diff_unstaged", {"repo_path": str(repo), "context_lines": 170000}),
        ]:
            resp = c.call_tool(tool, args)
            kind, text, _ = extract_tool_outcome(resp)
            assert kind == "tool_error", f"{label}: expected error on >10MiB output, got {kind} len={len(text)}"
            assert "exceeded" in text.lower() and "limit" in text.lower(), f"{label}: unclear error {text!r}"
            assert_no_host_privacy_leak(text, td, label)
    finally:
        rc, err = c.close()
        assert rc == 0 and err == b"", f"huge server exit={rc} err={err!r}"


def test_missing_git_on_path(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_nogit", env)
    empty_dir = td / "empty_path"
    empty_dir.mkdir()
    no_git_env = dict(env)
    no_git_env["PATH"] = str(empty_dir)

    c = McpStdioClient([str(bloody_tools_bin)], no_git_env)
    try:
        c.initialize()
        resp = c.call_tool("git_status", {"repo_path": str(repo)})
        kind, text, _ = extract_tool_outcome(resp)
        assert kind == "tool_error", f"Expected tool_error when git missing, got {kind}: {text!r}"
        assert "git" in text.lower(), f"Expected git mention in error: {text!r}"
        assert_no_host_privacy_leak(text, td, "missing_git")
        # Server must stay alive after missing-git error
        tools = c.list_tools()
        assert len(tools) == 9
    finally:
        rc, err = c.close()
        assert rc == 0 and err == b"", f"missing_git server exit={rc} err={err!r}"


def test_child_never_reads_stdin_and_eof_during_inflight(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_slow", env)
    # Create a slow core.fsmonitor hook that tries to read ALL of its own stdin AND sleeps 0.4s
    marker = td / "fsmonitor_stdin.txt"
    hook = td / "slow_fsmonitor.py"
    hook.write_text(
        "import sys, time\n"
        "data = sys.stdin.read()\n"
        f"open({str(marker)!r}, 'w', encoding='utf-8').write(repr(data))\n"
        "time.sleep(0.35)\n"
        "sys.stdout.write('\\x00')\n",
        encoding="utf-8",
    )
    py_exe = sys.executable.replace("\\", "/")
    hook_cmd = f'"{py_exe}" "{str(hook).replace(chr(92), "/")}"'
    git_run(["config", "core.fsmonitor", hook_cmd], repo, env)

    # Part A: pipeline 3 calls while slow git_status runs; child must NOT eat parent MCP stdin
    c = McpStdioClient([str(bloody_tools_bin)], env)
    try:
        c.initialize()
        c.send({"jsonrpc": "2.0", "id": 101, "method": "tools/call", "params": {"name": "git_status", "arguments": {"repo_path": str(repo)}}})
        c.send({"jsonrpc": "2.0", "id": 102, "method": "tools/call", "params": {"name": "git_branch", "arguments": {"repo_path": str(repo), "branch_type": "local"}}})
        c.send({"jsonrpc": "2.0", "id": 103, "method": "tools/call", "params": {"name": "git_log", "arguments": {"repo_path": str(repo), "max_count": 1}}})
        r1 = c.recv()
        r2 = c.recv()
        r3 = c.recv()
        assert [r1["id"], r2["id"], r3["id"]] == [101, 102, 103]
        assert extract_tool_outcome(r1)[0] == "ok"
        assert extract_tool_outcome(r2)[0] == "ok"
        assert extract_tool_outcome(r3)[0] == "ok"
        assert marker.exists(), f"core.fsmonitor hook did not execute (marker {marker} missing)"
        assert marker.read_text(encoding="utf-8") == "''", f"Child git saw non-empty stdin: {marker.read_text()!r}"
    finally:
        rc, err = c.close()
        assert rc == 0 and err == b"", f"pipeline server exit={rc} err={err!r}"

    # Part B: close stdin IMMEDIATELY after sending slow git_status; must finish call, reply, then exit 0
    c2 = McpStdioClient([str(bloody_tools_bin)], env)
    try:
        c2.initialize()
        c2.send({"jsonrpc": "2.0", "id": 201, "method": "tools/call", "params": {"name": "git_status", "arguments": {"repo_path": str(repo)}}})
        assert c2.proc.stdin is not None
        c2.proc.stdin.close()
        r_inflight = c2.recv()
        assert r_inflight["id"] == 201
        kind, text, _ = extract_tool_outcome(r_inflight)
        assert kind == "ok" and "On branch main" in text, f"In-flight reply failed: {kind} {text!r}"
        rc2 = c2.proc.wait(timeout=10)
        assert rc2 == 0, f"Expected exit 0 after in-flight completion, got {rc2}"
    finally:
        c2.close()


def test_closed_stdout_exits_zero(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    proc = subprocess.Popen(
        [str(bloody_tools_bin)],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None
        # Close our read end of stdout first, then send an initialize request so the server's write fails
        proc.stdout.close()
        req = json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}},
            }
        ) + "\n"
        proc.stdin.write(req.encode("utf-8"))
        proc.stdin.flush()
        rc = proc.wait(timeout=10)
        err = proc.stderr.read() if proc.stderr else b""
        assert rc == 0, f"Closed stdout expected exit 0, got {rc} (stderr={err!r})"
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def test_3000_calls_unread_stderr(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_3k", env)
    # Keep stderr genuinely unread for the entire run (no background drainer).
    c = McpStdioClient([str(bloody_tools_bin)], env, drain_stderr=False)
    try:
        c.initialize()
        # 50 real git calls + 2,950 fast guarded/validation tool calls = 3,000 total calls with stderr NEVER read
        for i in range(3000):
            if i % 60 == 0:
                resp = c.call_tool("git_branch", {"repo_path": str(repo), "branch_type": "local"})
                kind, text, _ = extract_tool_outcome(resp)
                assert kind == "ok" and text == "main", f"call {i} failed: {kind} {text!r}"
            else:
                resp = c.call_tool("git_diff", {"repo_path": str(repo), "target": "-p"})
                kind, text, _ = extract_tool_outcome(resp)
                assert kind == "tool_error" and "cannot start with '-'" in text
    finally:
        rc, err = c.close()
        assert rc == 0, f"3000 calls server exit={rc}"
        assert err == b"", f"Expected 0 bytes on stderr after 3,000 calls, got {len(err)} bytes: {err[:200]!r}"


def test_client_drains_large_stderr(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    del bloody_tools_bin, td
    # Child writes > 1 MiB to stderr before answering, then exits after stdin closes.
    child_code = (
        "import sys, json\n"
        "for line in sys.stdin:\n"
        "    req = json.loads(line)\n"
        "    if req.get('method') == 'ping':\n"
        "        sys.stderr.buffer.write(b'E' * (1024 * 1024 + 65536) + b'\\nTAIL_MARKER\\n')\n"
        "        sys.stderr.buffer.flush()\n"
        "        sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': req['id'], 'result': {'ok': True}}) + '\\n')\n"
        "        sys.stdout.flush()\n"
    )
    c = McpStdioClient([sys.executable, "-X", "utf8", "-c", child_code], env)
    try:
        resp = c.request("ping", {})
        assert resp.get("result") == {"ok": True}, f"unexpected reply: {resp}"
    finally:
        rc, err = c.close()
        assert rc == 0, f"noisy child exit={rc}"
        assert len(err) <= 8192, f"expected bounded stderr tail <= 8192, got {len(err)}"
        assert err.endswith(b"\nTAIL_MARKER\n"), f"expected kept stderr tail, got {err[-64:]!r}"

    # Early-exit error message includes the kept stderr tail.
    die_code = (
        "import sys\n"
        "sys.stderr.buffer.write(b'X' * 16384 + b'\\nEARLY_EXIT_TAIL\\n')\n"
        "sys.stderr.buffer.flush()\n"
        "sys.exit(2)\n"
    )
    c2 = McpStdioClient([sys.executable, "-X", "utf8", "-c", die_code], env)
    try:
        try:
            c2.request("ping", {})
            raise AssertionError("expected EOFError from early-exiting child")
        except EOFError as exc:
            assert "EARLY_EXIT_TAIL" in str(exc), f"missing kept stderr tail in EOFError: {exc}"
    finally:
        c2.close()


def test_git_config_count_env(bloody_tools_bin: Path, td: Path, env: dict[str, str]) -> None:
    repo = make_repo(td, "repo_cfgcnt", env)
    (repo / "untracked.txt").write_bytes(b"hi\n")

    # 1. Valid user GIT_CONFIG_COUNT=1 preserved alongside our 5 OUTPUT_CONFIG entries
    env_valid = dict(env)
    env_valid["GIT_CONFIG_COUNT"] = "1"
    env_valid["GIT_CONFIG_KEY_0"] = "status.short"
    env_valid["GIT_CONFIG_VALUE_0"] = "true"
    c1 = McpStdioClient([str(bloody_tools_bin)], env_valid)
    try:
        c1.initialize()
        resp = c1.call_tool("git_status", {"repo_path": str(repo)})
        kind, text, _ = extract_tool_outcome(resp)
        assert kind == "ok" and "?? untracked.txt" in text, f"User GIT_CONFIG_COUNT entry not preserved: {kind} {text!r}"
    finally:
        rc, err = c1.close()
        assert rc == 0 and err == b""

    # 2. Non-numeric GIT_CONFIG_COUNT returns clean tool error and keeps server alive
    env_bad = dict(env)
    env_bad["GIT_CONFIG_COUNT"] = "not-a-number"
    c2 = McpStdioClient([str(bloody_tools_bin)], env_bad)
    try:
        c2.initialize()
        resp = c2.call_tool("git_status", {"repo_path": str(repo)})
        kind, text, _ = extract_tool_outcome(resp)
        assert kind == "tool_error" and "GIT_CONFIG_COUNT" in text, f"Bad GIT_CONFIG_COUNT not refused cleanly: {kind} {text!r}"
        assert_no_host_privacy_leak(text, td, "bad_git_config_count")
        assert len(c2.list_tools()) == 9
    finally:
        rc, err = c2.close()
        assert rc == 0 and err == b""


def main() -> int:
    t0 = time.monotonic()
    bloody_tools_bin = resolve_bloody_tools_git()
    with tempfile.TemporaryDirectory(prefix="bloody_tools_git_rules_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        tests = [
            ("repository_flag_refused", test_repository_flag_refused),
            ("no_git_stderr_leak_partial_clone", test_no_git_stderr_leak_partial_clone),
            ("capture_limit_exceeded", test_capture_limit_exceeded),
            ("missing_git_on_path", test_missing_git_on_path),
            ("child_stdin_and_inflight_eof", test_child_never_reads_stdin_and_eof_during_inflight),
            ("closed_stdout_exits_zero", test_closed_stdout_exits_zero),
            ("3000_calls_unread_stderr", test_3000_calls_unread_stderr),
            ("client_drains_large_stderr", test_client_drains_large_stderr),
            ("git_config_count_env", test_git_config_count_env),
        ]
        for name, fn in tests:
            ts = time.monotonic()
            fn(bloody_tools_bin, td, env)
            print(f"RULES PASS {name} ({time.monotonic() - ts:.2f}s)")
    print(f"RULES summary: passed={len(tests)}/{len(tests)} elapsed={time.monotonic() - t0:.1f}s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
