"""Parity test (hand-made matrix, user configs, targets, number spellings):
bloody-tools-git vs official mcp-server-git 2026.12.25 on identical temp repos and git.

Companion script `test_parity_random.py` runs the seeded randomized suite separately so
each script stays comfortably under one minute.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

from mcp_client import (
    McpStdioClient,
    assert_no_host_privacy_leak,
    extract_tool_outcome,
    git_run,
    make_isolated_env,
    resolve_bloody_tools_git,
    resolve_official_cmd,
)

READ_TOOLS = [
    "git_status",
    "git_diff_unstaged",
    "git_diff_staged",
    "git_diff",
    "git_diff_summary",
    "git_log",
    "git_show",
    "git_branch",
    "git_remote",
]


class ParityTracker:
    def __init__(self, temp_root: Path) -> None:
        self.temp_root = temp_root
        self.total = 0
        self.exact_ok = 0
        self.both_err = 0
        self.expected_diffs: list[str] = []
        self.unexpected_diffs: list[str] = []

    def compare(
        self,
        label: str,
        bloody_tools: McpStdioClient,
        official: McpStdioClient,
        tool: str,
        args: dict[str, Any],
        *,
        expected_diff: str | None = None,
        expected_sha: str | None = None,
    ) -> None:
        self.total += 1
        r_b = bloody_tools.call_tool(tool, args)
        r_o = official.call_tool(tool, args)
        kb, tb, sb = extract_tool_outcome(r_b)
        ko, to, so = extract_tool_outcome(r_o)

        if isinstance(tb, str):
            assert_no_host_privacy_leak(tb, self.temp_root, f"{label} bloody-tools text")
        if sb is not None:
            assert_no_host_privacy_leak(json.dumps(sb), self.temp_root, f"{label} bloody-tools structured")

        # Exact verification for each documented expected difference — never a loose catch-all.
        if expected_diff == "iso8859_cafe":
            if kb == "ok" and ko == "ok" and sb == so and tb != to and tb.replace("café", "caf\ufffd") == to:
                self.expected_diffs.append(f"[iso8859_cafe] {label}: exact after replacing 'café'->'caf\\ufffd'")
                return
            self.unexpected_diffs.append(
                f"{label}: iso8859_cafe exact check failed: kb={kb} ko={ko}\n"
                f"  bloody-tools:    {tb[:240]!r}\n  official: {to[:240]!r}"
            )
            return

        if expected_diff == "sha_dirty_show":
            assert expected_sha is not None
            if (
                kb == "tool_error"
                and tb.startswith("git cat-file failed (exit 128): fatal: ")
                and ko == "ok"
                and isinstance(to, str)
                and to.startswith(f"commit {expected_sha}\n")
            ):
                self.expected_diffs.append(f"[sha_dirty_show] {label}: bloody-tools exit 128, official showed commit {expected_sha[:7]}")
                return
            self.unexpected_diffs.append(
                f"{label}: sha_dirty_show exact check failed: bloody-tools=({kb}, {tb!r}) official=({ko}, {str(to)[:120]!r})"
            )
            return

        if expected_diff == "head_sub_slash_diff":
            if (
                kb == "ok"
                and isinstance(tb, str)
                and len(tb) > 0
                and ko == "tool_error"
                and "Blob or Tree named '' not found" in str(to)
            ):
                self.expected_diffs.append(f"[head_sub_slash_diff] {label}: bloody-tools ok (git diff accepts tree path), official GitPython error")
                return
            self.unexpected_diffs.append(
                f"{label}: head_sub_slash_diff exact check failed: bloody-tools=({kb}, {str(tb)[:120]!r}) official=({ko}, {str(to)[:120]!r})"
            )
            return

        if expected_diff == "bool_or_overflow_int":
            if kb == "tool_error" and ko == "ok":
                self.expected_diffs.append(f"[bool_or_overflow_int] {label}: bloody-tools refused ({tb!r}), official accepted")
                return
            self.unexpected_diffs.append(
                f"{label}: bool_or_overflow_int exact check failed: bloody-tools=({kb}, {tb!r}) official=({ko}, {str(to)[:120]!r})"
            )
            return

        assert expected_diff is None, f"Unknown expected_diff kind: {expected_diff!r}"

        if kb == "ok" and ko == "ok":
            if tool == "git_diff_summary":
                pb = json.loads(tb)
                po = json.loads(to)
                if pb == po and sb == so and sb == pb:
                    self.exact_ok += 1
                    return
                detail = f"{label}: diff_summary mismatch\n  bloody-tools:    {sb!r}\n  official: {so!r}"
            else:
                if tb == to and sb == so:
                    self.exact_ok += 1
                    return
                detail = (
                    f"{label}: text mismatch\n"
                    f"  bloody-tools ({len(tb)}):    {tb[:240]!r}\n"
                    f"  official ({len(to)}): {to[:240]!r}"
                )
        elif kb == "tool_error" and ko == "tool_error":
            sdk_prefix = f"Error executing tool {tool}: "
            to_body = to.removeprefix(sdk_prefix)
            if (
                "cannot start with '-'" in to_body
                or "must be at least" in to_body
                or "cannot be used with scope" in to_body
                or "needs a target" in to_body
                or "Invalid branch type:" in to_body
            ):
                if tb == to_body:
                    self.both_err += 1
                    return
                detail = f"{label}: guard/validation error text mismatch\n  bloody-tools:    {tb!r}\n  official: {to_body!r}"
            else:
                self.both_err += 1
                return
        elif kb == "rpc_error" and ko == "rpc_error" and tb == to:
            self.both_err += 1
            return
        else:
            detail = (
                f"{label}: outcome mismatch bloody-tools=({kb}, {str(tb)[:160]!r}) "
                f"official=({ko}, {str(to)[:160]!r})"
            )

        self.unexpected_diffs.append(detail)


def check_schema_and_unknown_tool(bloody_tools: McpStdioClient, official: McpStdioClient) -> None:
    b_tools = bloody_tools.list_tools()
    o_all = official.list_tools()
    o_read = [t for t in o_all if t["name"] in READ_TOOLS]

    b_names = [t["name"] for t in b_tools]
    o_names = [t["name"] for t in o_read]
    assert b_names == READ_TOOLS, f"bloody-tools tool order mismatch: {b_names}"
    assert b_names == o_names, f"tool order mismatch vs official: {b_names} vs {o_names}"

    for bt, ot in zip(b_tools, o_read):
        for field in ("name", "description", "inputSchema", "outputSchema", "annotations"):
            bv = bt.get(field)
            ov = ot.get(field)
            assert bv == ov, (
                f"Schema mismatch on {bt['name']}.{field}:\n"
                f"  bloody-tools:    {json.dumps(bv, sort_keys=True)}\n"
                f"  official: {json.dumps(ov, sort_keys=True)}"
            )

    for bad_name in ("git_add", "git_commit", "no_such_tool"):
        rb = bloody_tools.call_tool(bad_name, {})
        ro = official.call_tool(bad_name, {})
        if bad_name == "no_such_tool":
            assert rb.get("error", {}).get("code") == -32602, f"bloody-tools unknown tool not -32602: {rb}"
            assert ro.get("error", {}).get("code") == -32602, f"official unknown tool not -32602: {ro}"
        else:
            assert rb.get("error", {}).get("code") == -32602, f"bloody-tools excluded tool {bad_name} not -32602: {rb}"


def write_bytes(p: Path, data: bytes) -> None:
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)


def make_helper_script(td: Path, name: str, body_py: str) -> str:
    py_exe = sys.executable.replace("\\", "/")
    script = td / f"{name}.py"
    script.write_text(body_py, encoding="utf-8")
    return f'"{py_exe}" "{str(script).replace(chr(92), "/")}"'


def run_handmade_suite(
    td: Path, env: dict[str, str], bloody_tools: McpStdioClient, official: McpStdioClient, tr: ParityTracker
) -> dict[str, Any]:
    notes: dict[str, Any] = {"symlinks_supported": False, "posix_special_names": os.name != "nt"}

    # 1. Empty / unborn repository
    r_empty = td / "repo_empty"
    r_empty.mkdir()
    git_run(["init", "-b", "main"], r_empty, env)
    for t, a in [
        ("git_status", {"repo_path": str(r_empty)}),
        ("git_diff_unstaged", {"repo_path": str(r_empty)}),
        ("git_diff_staged", {"repo_path": str(r_empty)}),
        ("git_diff_summary", {"repo_path": str(r_empty), "scope": "unstaged"}),
        ("git_diff_summary", {"repo_path": str(r_empty), "scope": "staged"}),
        ("git_log", {"repo_path": str(r_empty)}),
        ("git_show", {"repo_path": str(r_empty), "revision": "HEAD"}),
        ("git_branch", {"repo_path": str(r_empty), "branch_type": "local"}),
        ("git_branch", {"repo_path": str(r_empty), "branch_type": "remote"}),
        ("git_branch", {"repo_path": str(r_empty), "branch_type": "all"}),
    ]:
        tr.compare(f"unborn:{t}:{a.get('scope', a.get('branch_type', ''))}", bloody_tools, official, t, a)

    write_bytes(r_empty / "first.txt", b"hello\n")
    git_run(["add", "first.txt"], r_empty, env)
    for t, a in [
        ("git_status", {"repo_path": str(r_empty)}),
        ("git_diff_staged", {"repo_path": str(r_empty)}),
        ("git_diff_summary", {"repo_path": str(r_empty), "scope": "staged"}),
    ]:
        tr.compare(f"unborn_staged:{t}", bloody_tools, official, t, a)

    # 2. Rich main repository
    r = td / "repo_main"
    r.mkdir()
    git_run(["init", "-b", "main"], r, env)
    git_run(["config", "core.autocrlf", "false"], r, env)
    if os.name == "nt":
        git_run(["config", "core.filemode", "false"], r, env)

    write_bytes(r / "a.txt", b"line1\nline2\nline3\nline4\nline5\n")
    write_bytes(r / "crlf.txt", b"one\r\ntwo\r\nthree\r\n")
    write_bytes(r / "nonl.txt", b"no newline here")
    write_bytes(r / "latin1.txt", b"caf\xe9\nna\xefve\n")
    write_bytes(r / "bin.dat", b"\x00\x01\x02\x03\xff\xfe\x00")
    write_bytes(r / "empty.txt", b"")
    write_bytes(r / "copy_src.txt", b"alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\n")
    write_bytes(r / "sub" / "nested.txt", b"nested content\n")
    write_bytes(r / "sub" / "a_dir" / "deep.txt", b"deep\n")
    write_bytes(r / "with space.txt", b"sp1\nsp2\n")
    write_bytes(r / "über.txt", "über\n".encode("utf-8"))
    write_bytes(r / "日本語.txt", "こんにちは\n".encode("utf-8"))
    write_bytes(r / "-dash.txt", b"leading dash file\n")
    if os.name != "nt":
        write_bytes(r / "tab\tname.txt", b"tab\n")
        write_bytes(r / 'quote"name.txt', b"quote\n")
        write_bytes(r / "back\\slash.txt", b"backslash\n")
        write_bytes(r / "new\nline.txt", b"newline\n")
    try:
        os.symlink("a.txt", r / "link_to_a")
        notes["symlinks_supported"] = True
    except OSError:
        notes["symlinks_supported"] = False

    git_run(["add", "-A"], r, env)
    git_run(["commit", "-m", "root commit\n\nsecond paragraph"], r, env)
    c1 = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    # Commit 2: rename, copy, mode change, binary modify, empty delete, Latin-1, CRLF, empty msg
    (r / "sub" / "nested.txt").rename(r / "sub" / "renamed.txt")
    write_bytes(r / "copy_dst.txt", b"alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\n")
    write_bytes(r / "bin.dat", b"\x00\x01\x02\x03\xaa\xbb\xcc\x00")
    (r / "empty.txt").unlink()
    write_bytes(r / "latin1.txt", b"caf\xe9!\nna\xefve\n")
    write_bytes(r / "crlf.txt", b"one\r\nTWO\r\nthree\r\n")
    write_bytes(r / "nonl.txt", b"no newline here either")
    write_bytes(r / "with space.txt", b"sp1\nsp2 modified\n")
    write_bytes(r / "über.txt", "über changed\n".encode("utf-8"))
    write_bytes(r / "日本語.txt", "こんにちは世界\n".encode("utf-8"))
    write_bytes(r / "-dash.txt", b"leading dash modified\n")
    git_run(["add", "-A"], r, env)
    git_run(["update-index", "--chmod=+x", "a.txt"], r, env)
    git_run(
        ["commit", "--allow-empty-message", "-m", ""],
        r,
        env,
        extra_env={
            "GIT_AUTHOR_DATE": "2026-01-03T04:05:06+00:00",
            "GIT_COMMITTER_DATE": "2026-01-03T04:05:06+00:00",
        },
    )
    c2 = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    # Commit 3: ISO-8859-1 commit encoding + message containing `fix..bug`
    write_bytes(r / "a.txt", b"line1\nline2 changed\nline3\nline4\nline5\n")
    git_run(["add", "a.txt"], r, env)
    msg_file = td / "iso_msg.txt"
    msg_file.write_bytes(b"fix..bug caf\xe9\n")
    git_run(
        ["-c", "i18n.commitEncoding=ISO-8859-1", "commit", "-F", str(msg_file)],
        r,
        env,
        extra_env={
            "GIT_AUTHOR_DATE": "2026-01-04T05:06:07-05:00",
            "GIT_COMMITTER_DATE": "2026-01-04T05:06:07-05:00",
        },
    )
    c3 = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    # Commit 3b: raw invalid UTF-8 bytes in commit message WITHOUT an encoding header
    tree_c3 = git_run(["rev-parse", "HEAD^{tree}"], r, env).stdout.decode().strip()
    raw_commit_obj = (
        f"tree {tree_c3}\n"
        f"parent {c3}\n"
        "author Ada Test <ada@example.test> 1767521167 -0500\n"
        "committer Ada Test <ada@example.test> 1767521167 -0500\n\n"
    ).encode("utf-8") + b"raw invalid utf8 \xff\xfe bytes\n"
    ho = subprocess.run(
        ["git", "hash-object", "-t", "commit", "-w", "--stdin"],
        cwd=str(r),
        env=env,
        input=raw_commit_obj,
        capture_output=True,
        check=True,
    )
    c_raw_bad_utf8 = ho.stdout.decode().strip()
    git_run(["update-ref", "refs/heads/main", c_raw_bad_utf8], r, env)
    git_run(["reset", "--hard", "HEAD"], r, env)

    # Feature branch + merge commit + ambiguous branch/file name
    git_run(["checkout", "-b", "feature", c2], r, env)
    write_bytes(r / "feat.txt", b"feature line 1\nfeature line 2\n")
    git_run(["add", "feat.txt"], r, env)
    git_run(
        ["commit", "-m", "add feature file"],
        r,
        env,
        extra_env={
            "GIT_AUTHOR_DATE": "2026-01-05T06:07:08+02:00",
            "GIT_COMMITTER_DATE": "2026-01-05T06:07:08+02:00",
        },
    )
    c_feat = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    git_run(["checkout", "main"], r, env)
    git_run(
        ["merge", "--no-ff", "feature", "-m", "Merge branch 'feature'"],
        r,
        env,
        extra_env={
            "GIT_AUTHOR_DATE": "2026-01-06T07:08:09+00:00",
            "GIT_COMMITTER_DATE": "2026-01-06T07:08:09+00:00",
        },
    )
    c_merge = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    git_run(["branch", "ambig", c2], r, env)
    write_bytes(r / "ambig", b"i am a file with same name as a branch\n")
    git_run(["add", "ambig"], r, env)
    git_run(
        ["commit", "-m", "add file named ambig"],
        r,
        env,
        extra_env={
            "GIT_AUTHOR_DATE": "2026-01-07T08:09:10+00:00",
            "GIT_COMMITTER_DATE": "2026-01-07T08:09:10+00:00",
        },
    )

    # Tags + origin + packed refs
    git_run(["tag", "-a", "v1", "-m", "tag commit", c3], r, env)
    git_run(["tag", "-a", "v1-outer", "-m", "tag of tag", "v1"], r, env)
    tree_sha = git_run(["rev-parse", "HEAD^{tree}"], r, env).stdout.decode().strip()
    blob_sha = git_run(["rev-parse", "HEAD:a.txt"], r, env).stdout.decode().strip()
    git_run(["tag", "-a", "t-tree", "-m", "tag of tree", tree_sha], r, env)
    git_run(["tag", "-a", "t-blob", "-m", "tag of blob", blob_sha], r, env)

    r_origin = td / "origin.git"
    git_run(["clone", "--bare", str(r), str(r_origin)], td, env)
    git_run(["remote", "add", "origin", str(r_origin)], r, env)
    git_run(["fetch", "origin"], r, env)
    git_run(["branch", "--set-upstream-to=origin/main", "main"], r, env)
    git_run(["pack-refs", "--all"], r, env)

    # Submodule (moved + dirty)
    r_sub = td / "sub_upstream"
    r_sub.mkdir()
    git_run(["init", "-b", "main"], r_sub, env)
    write_bytes(r_sub / "s.txt", b"sub v1\n")
    git_run(["add", "."], r_sub, env)
    git_run(["commit", "-m", "sub v1"], r_sub, env)
    write_bytes(r_sub / "s.txt", b"sub v2\n")
    git_run(["add", "."], r_sub, env)
    git_run(["commit", "-m", "sub v2"], r_sub, env)
    sub_c1 = git_run(["rev-parse", "HEAD~1"], r_sub, env).stdout.decode().strip()

    git_run(["-c", "protocol.file.allow=always", "submodule", "add", "../sub_upstream", "deps/submod"], r, env)
    git_run(["commit", "-m", "add submodule"], r, env)
    git_run(["checkout", sub_c1], r / "deps" / "submod", env)
    write_bytes(r / "deps" / "submod" / "s.txt", b"sub local dirty\n")
    write_bytes(r / "deps" / "submod" / "untracked_in_sub.txt", b"hi\n")

    write_bytes(r / "staged_new.txt", b"staged line 1\nstaged line 2\n")
    git_run(["add", "staged_new.txt"], r, env)
    write_bytes(r / "a.txt", b"line1\nline2 unstaged\nline3\nline4\nline5\n")
    write_bytes(r / "untracked.txt", b"not tracked\n")

    wt = td / "linked_wt"
    git_run(["worktree", "add", str(wt), "feature"], r, env)

    # Compare all 8 tools on main repo
    for t, a in [
        ("git_status", {"repo_path": str(r)}),
        ("git_diff_unstaged", {"repo_path": str(r)}),
        ("git_diff_unstaged", {"repo_path": str(r), "context_lines": 0}),
        ("git_diff_unstaged", {"repo_path": str(r), "context_lines": -1}),
        ("git_diff_staged", {"repo_path": str(r)}),
        ("git_diff_staged", {"repo_path": str(r), "context_lines": 1}),
        ("git_diff_summary", {"repo_path": str(r), "scope": "unstaged"}),
        ("git_diff_summary", {"repo_path": str(r), "scope": "staged"}),
        ("git_diff_summary", {"repo_path": str(r), "scope": "unstaged", "target": "HEAD"}),
        ("git_diff_summary", {"repo_path": str(r), "scope": "revision"}),
        ("git_log", {"repo_path": str(r), "max_count": 3}),
        ("git_log", {"repo_path": str(r), "max_count": 0}),
        ("git_log", {"repo_path": str(r), "start_timestamp": "2026-01-03T00:00:00Z", "end_timestamp": "2026-01-06T23:59:59Z"}),
        ("git_log", {"repo_path": str(r), "start_timestamp": "2030-01-01"}),
        ("git_log", {"repo_path": str(r), "start_timestamp": "--exec=evil"}),
        ("git_log", {"repo_path": str(r), "end_timestamp": "-n"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "local"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "remote"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "all"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "local", "contains": c_feat}),
        ("git_branch", {"repo_path": str(r), "branch_type": "local", "not_contains": c_feat}),
        ("git_branch", {"repo_path": str(r), "branch_type": "all", "contains": "-v"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "local", "not_contains": "--bad"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "bogus"}),
        ("git_branch", {"repo_path": str(r), "branch_type": "local", "contains": ""}),
    ]:
        tr.compare(f"main:{t}:{a}", bloody_tools, official, t, a)

    tr.compare(
        "main:git_log:full_with_iso8859_commit",
        bloody_tools,
        official,
        "git_log",
        {"repo_path": str(r)},
        expected_diff="iso8859_cafe",
    )

    # Number spellings for context_lines and max_count (Review Point 3 & 7)
    for val in ["3", " 3 ", "3.0", 3.0, 1e2, 3.5, "abc", "", -2**64]:
        tr.compare(f"num_ctx:{val!r}", bloody_tools, official, "git_diff_unstaged", {"repo_path": str(r), "context_lines": val})
        exp_log = "iso8859_cafe" if val == 1e2 else None
        tr.compare(f"num_log:{val!r}", bloody_tools, official, "git_log", {"repo_path": str(r), "max_count": val}, expected_diff=exp_log)
    # Booleans and >64-bit integers: bloody-tools-git refuses (Point 3 & 10)
    for val in [True, False, 2**63, 2**64]:
        tr.compare(
            f"num_ctx_refused:{val!r}",
            bloody_tools,
            official,
            "git_diff_unstaged",
            {"repo_path": str(r), "context_lines": val},
            expected_diff="bool_or_overflow_int",
        )
    tr.compare(
        "num_log_refused:True",
        bloody_tools,
        official,
        "git_log",
        {"repo_path": str(r), "max_count": True},
        expected_diff="bool_or_overflow_int",
    )
    # False (0) and 2**63 on max_count are both refused by official too (ge=1 / git) or exact match
    for val in [False, 2**63]:
        tr.compare(f"num_log_edge:{val!r}", bloody_tools, official, "git_log", {"repo_path": str(r), "max_count": val})

    # git_show including :/text commit searches (Review Point 2 & 7)
    for rev in [
        c1, c2, c3, c_raw_bad_utf8, c_merge, "HEAD", "HEAD~1", "v1", "v1-outer", "t-tree", "t-blob",
        ":/add feature", ":/fix..bug", ":/!-add feature", ":/nothing_matches_this_xyz",
        "HEAD:a.txt", "HEAD:bin.dat", "HEAD:latin1.txt", "HEAD:./a.txt",
        "HEAD:sub", "HEAD:sub/", "HEAD:./", "HEAD^{tree}",
        "-p", "--format=evil", "", "does-not-exist", "a\x00b", f"{c2}-dirty",
    ]:
        exp = None
        sha_arg = None
        if rev in (c3, "v1", "v1-outer", ":/fix..bug"):
            exp = "iso8859_cafe"
        elif rev == f"{c2}-dirty":
            exp = "sha_dirty_show"
            sha_arg = c2
        tr.compare(
            f"show:{rev!r}",
            bloody_tools,
            official,
            "git_show",
            {"repo_path": str(r), "revision": rev},
            expected_diff=exp,
            expected_sha=sha_arg,
        )

    # All diff & diff_summary targets
    targets = [
        "HEAD~1",
        f"{c1}..{c2}",
        f"{c2}..{c_merge}",
        "main...feature",
        f"..{c2}",
        f"{c2}..",
        "..",
        "...",
        ":/add feature",
        ":/fix..bug",
        "HEAD:./a.txt",
        "HEAD:sub/",
        "HEAD^{tree}",
        "@{u}",
        "ambig",
        "-x",
        "main..-x",
        "main...-x",
        "unknown_ref_xyz",
        "",
        "a\x00b",
        f"{c2}-dirty",
    ]
    for tgt in targets:
        exp = "head_sub_slash_diff" if tgt == "HEAD:sub/" else None
        tr.compare(
            f"diff:{tgt!r}",
            bloody_tools,
            official,
            "git_diff",
            {"repo_path": str(r), "target": tgt},
            expected_diff=exp,
        )
        tr.compare(
            f"diff_summary:{tgt!r}",
            bloody_tools,
            official,
            "git_diff_summary",
            {"repo_path": str(r), "scope": "revision", "target": tgt},
            expected_diff=exp,
        )

    # Repo path variants (including Windows drive-less path `\Users\...\repo_main` from Review Point 4)
    places_list: list[tuple[str, str]] = [
        ("worktree", str(wt)),
        ("submodule_repo", str(r / "deps" / "submod")),
        ("bare", str(r_origin)),
        ("dotgit_dir", str(r / ".git")),
        ("subfolder_refused", str(r / "sub")),
        ("nonexistent", str(td / "does_not_exist")),
        ("not_a_repo", str(td)),
    ]
    if os.name == "nt" and len(str(r)) > 2 and str(r)[1] == ":":
        places_list.append(("win_no_drive", str(r)[2:]))
    for label, rp in places_list:
        for t, extra in [
            ("git_status", {}),
            ("git_diff_unstaged", {}),
            ("git_diff_staged", {}),
            ("git_log", {"max_count": 2}),
            ("git_show", {"revision": "HEAD"}),
            ("git_branch", {"branch_type": "all"}),
        ]:
            tr.compare(f"{label}:{t}", bloody_tools, official, t, {"repo_path": rp, **extra})

    # Detached HEAD repo
    r_det = td / "repo_detached"
    git_run(["clone", str(r_origin), str(r_det)], td, env)
    git_run(["checkout", "--detach", "HEAD"], r_det, env)
    for t, extra in [
        ("git_status", {}),
        ("git_log", {"max_count": 2}),
        ("git_branch", {"branch_type": "all"}),
        ("git_show", {"revision": "HEAD"}),
    ]:
        tr.compare(f"detached:{t}", bloody_tools, official, t, {"repo_path": str(r_det), **extra})

    # Literal $NAME and ~ paths
    for lit_name in ("$LITERAL_VAR", "~"):
        lit_dir = td / lit_name
        lit_dir.mkdir()
        git_run(["init", "-b", "main"], lit_dir, env)
        write_bytes(lit_dir / "x.txt", b"lit\n")
        git_run(["add", "x.txt"], lit_dir, env)
        git_run(["commit", "-m", "literal path"], lit_dir, env)
        tr.compare(f"literal:{lit_name}:status", bloody_tools, official, "git_status", {"repo_path": str(lit_dir)})
        tr.compare(f"literal:{lit_name}:log", bloody_tools, official, "git_log", {"repo_path": str(lit_dir)})
    tr.compare("literal_unexpanded_tilde", bloody_tools, official, "git_status", {"repo_path": "~/no_such_repo"})
    tr.compare("literal_unexpanded_var", bloody_tools, official, "git_status", {"repo_path": "$HOME"})

    # 3. GIT_DIR set in server's environment
    r2 = td / "repo_other"
    r2.mkdir()
    git_run(["init", "-b", "other"], r2, env)
    write_bytes(r2 / "o.txt", b"other\n")
    git_run(["add", "o.txt"], r2, env)
    git_run(["commit", "-m", "other repo commit"], r2, env)
    env_gitdir = dict(env)
    env_gitdir["GIT_DIR"] = str(r2 / ".git")
    b_gd = McpStdioClient([str(resolve_bloody_tools_git())], env_gitdir)
    o_gd = McpStdioClient(resolve_official_cmd(), env_gitdir)
    try:
        b_gd.initialize()
        o_gd.initialize()
        for label, rp in [("r1", r), ("subfolder", r / "sub"), ("nonrepo", td)]:
            tr.compare(f"GIT_DIR:{label}:status", b_gd, o_gd, "git_status", {"repo_path": str(rp)})
            tr.compare(f"GIT_DIR:{label}:branch", b_gd, o_gd, "git_branch", {"repo_path": str(rp), "branch_type": "local"})
    finally:
        b_gd.close()
        o_gd.close()

    # 4. User git config settings (including all 5 from Review Point 1) on root, ordinary, and merge commits
    ext_diff_cmd = make_helper_script(
        td, "ext_diff", "import sys; print('EXTERNAL_DIFF_RAN', len(sys.argv))\n"
    )
    textconv_cmd = make_helper_script(
        td, "textconv", "import sys; print('TEXTCONV_RAN', len(open(sys.argv[1], 'rb').read()))\n"
    )
    pager_cmd = make_helper_script(
        td, "fake_pager", "import sys; sys.stdout.write('PAGER_RAN:' + sys.stdin.read())\n"
    )

    r_cfg = td / "repo_cfg"
    r_cfg.mkdir()
    git_run(["init", "-b", "main"], r_cfg, env)
    git_run(["config", "core.autocrlf", "false"], r_cfg, env)
    write_bytes(r_cfg / ".gitattributes", b"*.tc diff=tcdrv\n")
    write_bytes(r_cfg / "f1.txt", b"".join(f"line {i}\n".encode() for i in range(40)))
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2\n")
    write_bytes(r_cfg / "über.txt", "über1\n".encode("utf-8"))
    write_bytes(r_cfg / "ren_a.txt", b"alpha\nbeta\ngamma\ndelta\n")
    git_run(["add", "."], r_cfg, env)
    git_run(["commit", "-m", "cfg root"], r_cfg, env)
    cfg_root = git_run(["rev-parse", "HEAD"], r_cfg, env).stdout.decode().strip()

    # Ordinary commit modifying separated lines (so diff.interHunkContext=20 is exercised)
    f1_lines = [f"line {i}\n" for i in range(40)]
    f1_lines[4] = "LINE 4\n"
    f1_lines[20] = "LINE 20\n"
    write_bytes(r_cfg / "f1.txt", "".join(f1_lines).encode())
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2X\n")
    write_bytes(r_cfg / "über.txt", "über2\n".encode("utf-8"))
    (r_cfg / "ren_a.txt").rename(r_cfg / "ren_b.txt")
    write_bytes(r_cfg / "copy_b.txt", b"".join(f"line {i}\n".encode() for i in range(40)))
    git_run(["add", "-A"], r_cfg, env)
    git_run(["commit", "-m", "cfg ordinary"], r_cfg, env)
    cfg_ord = git_run(["rev-parse", "HEAD"], r_cfg, env).stdout.decode().strip()

    # Side branch + merge commit (so log.diffMerges=off/combined is exercised)
    git_run(["checkout", "-b", "cfg_side", cfg_root], r_cfg, env)
    write_bytes(r_cfg / "side.txt", b"from side branch\n")
    git_run(["add", "side.txt"], r_cfg, env)
    git_run(["commit", "-m", "cfg side"], r_cfg, env)
    git_run(["checkout", "main"], r_cfg, env)
    git_run(["merge", "--no-ff", "cfg_side", "-m", "cfg merge"], r_cfg, env)
    cfg_merge = git_run(["rev-parse", "HEAD"], r_cfg, env).stdout.decode().strip()

    # Leave unstaged and staged changes
    f1_lines[30] = "LINE 30 UNSTAGED\n"
    write_bytes(r_cfg / "f1.txt", "".join(f1_lines).encode())
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2Y\n")
    write_bytes(r_cfg / "staged.txt", b"s1\n")
    git_run(["add", "staged.txt"], r_cfg, env)

    config_cases: list[tuple[str, list[tuple[str, str]]]] = [
        ("color.ui=always", [("color.ui", "always")]),
        ("core.quotepath=true", [("core.quotepath", "true")]),
        ("core.quotepath=false", [("core.quotepath", "false")]),
        ("diff.noprefix=true", [("diff.noprefix", "true")]),
        ("diff.mnemonicPrefix=true", [("diff.mnemonicPrefix", "true")]),
        ("diff.srcPrefix=x/", [("diff.srcPrefix", "x/")]),
        ("diff.dstPrefix=y/", [("diff.dstPrefix", "y/")]),
        ("diff.interHunkContext=20", [("diff.interHunkContext", "20")]),
        ("diff.context=1", [("diff.context", "1")]),
        ("diff.renames=false", [("diff.renames", "false")]),
        ("diff.renames=copies", [("diff.renames", "copies")]),
        ("diff.algorithm=patience", [("diff.algorithm", "patience")]),
        ("diff.external", [("diff.external", ext_diff_cmd)]),
        ("diff.textconv", [("diff.tcdrv.textconv", textconv_cmd)]),
        ("status.short=true", [("status.short", "true")]),
        ("status.branch=true", [("status.branch", "true")]),
        ("log.showSignature=true", [("log.showSignature", "true")]),
        ("log.date=short", [("log.date", "short")]),
        ("log.showRoot=false", [("log.showRoot", "false")]),
        ("log.diffMerges=off", [("log.diffMerges", "off")]),
        ("log.diffMerges=combined", [("log.diffMerges", "combined")]),
        ("core.pager", [("core.pager", pager_cmd)]),
        ("core.abbrev=12", [("core.abbrev", "12")]),
    ]
    gc_path = Path(env["GIT_CONFIG_GLOBAL"])
    for cname, pairs in config_cases:
        lines = []
        for k, v in pairs:
            sec, _, key = k.rpartition(".")
            if "." in sec:
                s0, _, sub = sec.partition(".")
                lines.append(f'[{s0} "{sub}"]\n\t{key} = {v}\n')
            else:
                lines.append(f"[{sec}]\n\t{key} = {v}\n")
        gc_path.write_text("".join(lines), encoding="utf-8")
        for label_t, t, extra in [
            ("show_root", "git_show", {"revision": cfg_root}),
            ("show_ord", "git_show", {"revision": cfg_ord}),
            ("show_merge", "git_show", {"revision": cfg_merge}),
            ("status", "git_status", {}),
            ("diff_unstaged", "git_diff_unstaged", {}),
            ("diff_staged", "git_diff_staged", {}),
            ("diff", "git_diff", {"target": cfg_ord}),
            ("diff_summary", "git_diff_summary", {"scope": "revision", "target": f"{cfg_root}..{cfg_merge}"}),
            ("log", "git_log", {"max_count": 3}),
            ("branch", "git_branch", {"branch_type": "local"}),
        ]:
            tr.compare(f"cfg:{cname}:{label_t}", bloody_tools, official, t, {"repo_path": str(r_cfg), **extra})
    gc_path.write_text("", encoding="utf-8")
    return notes


def main() -> int:
    t0 = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="bloody_tools_git_parity_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        bloody_tools = McpStdioClient([str(resolve_bloody_tools_git())], env)
        official = McpStdioClient(resolve_official_cmd(), env)
        try:
            bloody_tools.initialize()
            official.initialize()
            check_schema_and_unknown_tool(bloody_tools, official)
            tr = ParityTracker(td)
            notes = run_handmade_suite(td, env, bloody_tools, official, tr)
        finally:
            bloody_tools.close()
            official.close()

        elapsed = time.monotonic() - t0
        print(
            f"PARITY summary: total={tr.total} exact_ok={tr.exact_ok} both_err={tr.both_err} "
            f"expected_diffs={len(tr.expected_diffs)} unexpected_diffs={len(tr.unexpected_diffs)} "
            f"symlinks={notes['symlinks_supported']} posix_names={notes['posix_special_names']} "
            f"elapsed={elapsed:.1f}s"
        )
        for d in tr.expected_diffs:
            print("EXPECTED_DIFF:", d)
        for d in tr.unexpected_diffs[:30]:
            print("UNEXPECTED_DIFF:", d)
        if tr.unexpected_diffs:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
