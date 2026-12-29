"""Parity test: brisk-git vs official mcp-server-git 2026.12.25 on identical temp repos and git.

Covers:
- tools/list schema, descriptions, annotations, and order (8 read-only tools)
- Unknown tool JSON-RPC -32602
- Full hand-made scenario matrix (empty/unborn, detached HEAD, root, 1-parent, merge, bare,
  linked worktree, moved/dirty submodules, rename, copy, mode change, symlink where allowed,
  binary, CRLF, no trailing newline, Latin-1 content, non-UTF-8 / ISO-8859-1 commit messages,
  empty message, annotated tags / tag of tag / tag of tree / tag of blob, packed refs,
  branch checked out in 2nd worktree, odd filenames, GIT_DIR in env, literal $NAME / ~, subfolder)
- All 15 user git config settings
- All diff/show targets (HEAD~1, ranges, :/, paths, tree, @{u}, ambiguous branch/file, flags, NUL)
- Seeded randomized repositories and random calls
- Explicit privacy check that no answer leaks the host username or home directory.
"""

from __future__ import annotations

import json
import os
import random
import shutil
import stat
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
    resolve_brisk_git,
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
        brisk: McpStdioClient,
        official: McpStdioClient,
        tool: str,
        args: dict[str, Any],
        *,
        allow_diff_reason: str | None = None,
    ) -> None:
        self.total += 1
        r_b = brisk.call_tool(tool, args)
        r_o = official.call_tool(tool, args)
        kb, tb, sb = extract_tool_outcome(r_b)
        ko, to, so = extract_tool_outcome(r_o)

        if isinstance(tb, str):
            assert_no_host_privacy_leak(tb, self.temp_root, f"{label} brisk text")
        if sb is not None:
            assert_no_host_privacy_leak(json.dumps(sb), self.temp_root, f"{label} brisk structured")

        if kb == "ok" and ko == "ok":
            # For git_diff_summary, compare parsed JSON text and structuredContent strictly
            if tool == "git_diff_summary":
                pb = json.loads(tb)
                po = json.loads(to)
                if pb == po and sb == so and sb == pb:
                    self.exact_ok += 1
                    return
                detail = f"{label}: diff_summary mismatch\n  brisk:    {sb!r}\n  official: {so!r}"
            else:
                if tb == to and sb == so:
                    self.exact_ok += 1
                    return
                detail = (
                    f"{label}: text mismatch\n"
                    f"  brisk ({len(tb)}):    {tb[:240]!r}\n"
                    f"  official ({len(to)}): {to[:240]!r}"
                )
        elif kb == "tool_error" and ko == "tool_error":
            # Python MCP SDK prefixes ToolError with "Error executing tool <name>: ".
            sdk_prefix = f"Error executing tool {tool}: "
            to_body = to.removeprefix(sdk_prefix)
            # For flag-injection guards and parameter checks, require exact text parity!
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
                detail = f"{label}: guard/validation error text mismatch\n  brisk:    {tb!r}\n  official: {to_body!r}"
            else:
                self.both_err += 1
                return
        elif kb == "rpc_error" and ko == "rpc_error" and tb == to:
            self.both_err += 1
            return
        else:
            detail = (
                f"{label}: outcome mismatch brisk=({kb}, {str(tb)[:160]!r}) "
                f"official=({ko}, {str(to)[:160]!r})"
            )

        if allow_diff_reason:
            self.expected_diffs.append(f"[{allow_diff_reason}] {detail}")
        else:
            self.unexpected_diffs.append(detail)


def check_schema_and_unknown_tool(brisk: McpStdioClient, official: McpStdioClient) -> None:
    b_tools = brisk.list_tools()
    o_all = official.list_tools()
    o_read = [t for t in o_all if t["name"] in READ_TOOLS]

    b_names = [t["name"] for t in b_tools]
    o_names = [t["name"] for t in o_read]
    assert b_names == READ_TOOLS, f"brisk tool order mismatch: {b_names}"
    assert b_names == o_names, f"tool order mismatch vs official: {b_names} vs {o_names}"

    for bt, ot in zip(b_tools, o_read):
        for field in ("name", "description", "inputSchema", "outputSchema", "annotations"):
            bv = bt.get(field)
            ov = ot.get(field)
            assert bv == ov, (
                f"Schema mismatch on {bt['name']}.{field}:\n"
                f"  brisk:    {json.dumps(bv, sort_keys=True)}\n"
                f"  official: {json.dumps(ov, sort_keys=True)}"
            )

    for bad_name in ("git_add", "git_commit", "git_remote", "no_such_tool"):
        rb = brisk.call_tool(bad_name, {})
        ro = official.call_tool(bad_name, {})
        if bad_name == "no_such_tool":
            assert rb.get("error", {}).get("code") == -32602, f"brisk unknown tool not -32602: {rb}"
            assert ro.get("error", {}).get("code") == -32602, f"official unknown tool not -32602: {ro}"
        else:
            assert rb.get("error", {}).get("code") == -32602, f"brisk excluded tool {bad_name} not -32602: {rb}"


def write_bytes(p: Path, data: bytes) -> None:
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)


def make_helper_script(td: Path, name: str, body_py: str) -> str:
    """Create a tiny cross-platform helper script invoked by git config (ext-diff, textconv, pager)."""
    py_exe = sys.executable.replace("\\", "/")
    script = td / f"{name}.py"
    script.write_text(body_py, encoding="utf-8")
    return f'"{py_exe}" "{str(script).replace(chr(92), "/")}"'


def run_handmade_suite(
    td: Path, env: dict[str, str], brisk: McpStdioClient, official: McpStdioClient, tr: ParityTracker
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
        tr.compare(f"unborn:{t}:{a.get('scope', a.get('branch_type', ''))}", brisk, official, t, a)

    # Unborn with a staged file (no commits yet)
    write_bytes(r_empty / "first.txt", b"hello\n")
    git_run(["add", "first.txt"], r_empty, env)
    for t, a in [
        ("git_status", {"repo_path": str(r_empty)}),
        ("git_diff_staged", {"repo_path": str(r_empty)}),
        ("git_diff_summary", {"repo_path": str(r_empty), "scope": "staged"}),
    ]:
        tr.compare(f"unborn_staged:{t}", brisk, official, t, a)

    # 2. Rich main repository
    r = td / "repo_main"
    r.mkdir()
    git_run(["init", "-b", "main"], r, env)
    git_run(["config", "core.autocrlf", "false"], r, env)
    if os.name == "nt":
        git_run(["config", "core.filemode", "false"], r, env)

    # Commit 1 (root commit): text, binary, CRLF, no-trailing-newline, Latin-1, empty file, subdir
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
    # Try symlink
    try:
        os.symlink("a.txt", r / "link_to_a")
        notes["symlinks_supported"] = True
    except OSError:
        notes["symlinks_supported"] = False

    git_run(["add", "-A"], r, env)
    git_run(["commit", "-m", "root commit\n\nsecond paragraph"], r, env)
    c1 = git_run(["rev-parse", "HEAD"], r, env).stdout.decode().strip()

    # Commit 2: rename, copy, mode change, binary modify, empty delete, Latin-1 edit, CRLF edit, empty msg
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
    # Both git (with lossy decode) and GitPython must replace invalid UTF-8 with U+FFFD identically.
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

    # Branch whose name is also a file in the working tree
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

    # Tags: annotated, tag of tag, tag of tree, tag of blob
    git_run(["tag", "-a", "v1", "-m", "tag commit", c3], r, env)
    git_run(["tag", "-a", "v1-outer", "-m", "tag of tag", "v1"], r, env)
    tree_sha = git_run(["rev-parse", "HEAD^{tree}"], r, env).stdout.decode().strip()
    blob_sha = git_run(["rev-parse", "HEAD:a.txt"], r, env).stdout.decode().strip()
    git_run(["tag", "-a", "t-tree", "-m", "tag of tree", tree_sha], r, env)
    git_run(["tag", "-a", "t-blob", "-m", "tag of blob", blob_sha], r, env)

    # Remote + upstream tracking branch `@{u}` + packed refs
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

    # Move submodule commit + add local dirty edit inside submodule
    git_run(["checkout", sub_c1], r / "deps" / "submod", env)
    write_bytes(r / "deps" / "submod" / "s.txt", b"sub local dirty\n")
    write_bytes(r / "deps" / "submod" / "untracked_in_sub.txt", b"hi\n")

    # Add staged and unstaged changes in main repo
    write_bytes(r / "staged_new.txt", b"staged line 1\nstaged line 2\n")
    git_run(["add", "staged_new.txt"], r, env)
    write_bytes(r / "a.txt", b"line1\nline2 unstaged\nline3\nline4\nline5\n")
    write_bytes(r / "untracked.txt", b"not tracked\n")

    # Linked worktree with a branch checked out in 2nd worktree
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
        allow = "git honors commit encoding ISO-8859-1; GitPython replaces with U+FFFD" if (t == "git_log" and "start_timestamp" in a and "end_timestamp" in a) else None
        tr.compare(f"main:{t}:{a}", brisk, official, t, a, allow_diff_reason=allow)

    tr.compare(
        "main:git_log:full_with_iso8859_commit",
        brisk,
        official,
        "git_log",
        {"repo_path": str(r)},
        allow_diff_reason="git honors commit encoding ISO-8859-1; GitPython replaces with U+FFFD",
    )

    # Compare git_show across root, c2 (empty msg/rename/copy/mode/binary/del empty), c3 (ISO-8859-1),
    # raw invalid UTF-8 commit, merge commit, tags, tree, blob, paths, flags, unknown, <sha>-dirty
    for rev in [
        c1, c2, c3, c_raw_bad_utf8, c_merge, "HEAD", "HEAD~1", "v1", "v1-outer", "t-tree", "t-blob",
        "HEAD:a.txt", "HEAD:bin.dat", "HEAD:latin1.txt", "HEAD:./a.txt",
        "HEAD:sub", "HEAD:sub/", "HEAD:./", "HEAD^{tree}",
        "-p", "--format=evil", "", "does-not-exist", "a\x00b", f"{c2}-dirty",
    ]:
        allow = None
        if rev in (c3, "v1", "v1-outer"):
            allow = "git honors commit encoding ISO-8859-1; GitPython replaces with U+FFFD"
        elif rev == f"{c2}-dirty":
            allow = "git rejects <sha>-dirty (GitPython quirk)"
        tr.compare(f"show:{rev!r}", brisk, official, "git_show", {"repo_path": str(r), "revision": rev}, allow_diff_reason=allow)

    # Compare ALL targets in git_diff and git_diff_summary(scope="revision")
    targets = [
        "HEAD~1",
        f"{c1}..{c2}",
        f"{c2}..{c_merge}",
        f"main...feature",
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
        allow = None
        if tgt == f"{c2}-dirty":
            allow = "git rejects <sha>-dirty (GitPython quirk)"
        elif tgt in ("HEAD:sub/", "HEAD:./a.txt"):
            allow = "git vs GitPython path-spec diff target"
        tr.compare(
            f"diff:{tgt!r}",
            brisk,
            official,
            "git_diff",
            {"repo_path": str(r), "target": tgt},
            allow_diff_reason=allow,
        )
        tr.compare(
            f"diff_summary:{tgt!r}",
            brisk,
            official,
            "git_diff_summary",
            {"repo_path": str(r), "scope": "revision", "target": tgt},
            allow_diff_reason=allow,
        )

    # Linked worktree, submodule opened as repo, bare repo, r/.git, detached HEAD, subfolder refused
    for label, rp in [
        ("worktree", wt),
        ("submodule_repo", r / "deps" / "submod"),
        ("bare", r_origin),
        ("dotgit_dir", r / ".git"),
        ("subfolder_refused", r / "sub"),
        ("nonexistent", td / "does_not_exist"),
        ("not_a_repo", td),
    ]:
        for t, extra in [
            ("git_status", {}),
            ("git_diff_unstaged", {}),
            ("git_diff_staged", {}),
            ("git_log", {"max_count": 3}),
            ("git_show", {"revision": "HEAD"}),
            ("git_branch", {"branch_type": "all"}),
        ]:
            tr.compare(f"{label}:{t}", brisk, official, t, {"repo_path": str(rp), **extra})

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
        tr.compare(f"detached:{t}", brisk, official, t, {"repo_path": str(r_det), **extra})

    # Literal $NAME and ~ paths (never expanded)
    for lit_name in ("$LITERAL_VAR", "~"):
        lit_dir = td / lit_name
        lit_dir.mkdir()
        git_run(["init", "-b", "main"], lit_dir, env)
        write_bytes(lit_dir / "x.txt", b"lit\n")
        git_run(["add", "x.txt"], lit_dir, env)
        git_run(["commit", "-m", "literal path"], lit_dir, env)
        tr.compare(f"literal:{lit_name}:status", brisk, official, "git_status", {"repo_path": str(lit_dir)})
        tr.compare(f"literal:{lit_name}:log", brisk, official, "git_log", {"repo_path": str(lit_dir)})
    tr.compare("literal_unexpanded_tilde", brisk, official, "git_status", {"repo_path": "~/no_such_repo"})
    tr.compare("literal_unexpanded_var", brisk, official, "git_status", {"repo_path": "$HOME"})

    # 3. GIT_DIR set in server's environment (separate server pair)
    r2 = td / "repo_other"
    r2.mkdir()
    git_run(["init", "-b", "other"], r2, env)
    write_bytes(r2 / "o.txt", b"other\n")
    git_run(["add", "o.txt"], r2, env)
    git_run(["commit", "-m", "other repo commit"], r2, env)
    env_gitdir = dict(env)
    env_gitdir["GIT_DIR"] = str(r2 / ".git")
    b_gd = McpStdioClient([str(resolve_brisk_git())], env_gitdir)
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

    # 4. All 15 user git config settings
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
    write_bytes(r_cfg / "f1.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n")
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2\n")
    write_bytes(r_cfg / "über.txt", "über1\n".encode("utf-8"))
    write_bytes(r_cfg / "ren_a.txt", b"alpha\nbeta\ngamma\ndelta\n")
    git_run(["add", "."], r_cfg, env)
    git_run(["commit", "-m", "cfg base"], r_cfg, env)
    write_bytes(r_cfg / "f1.txt", b"1\n2\n3\n4X\n5\n6\n7\n8\n")
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2X\n")
    write_bytes(r_cfg / "über.txt", "über2\n".encode("utf-8"))
    (r_cfg / "ren_a.txt").rename(r_cfg / "ren_b.txt")
    write_bytes(r_cfg / "copy_b.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n")
    git_run(["add", "-A"], r_cfg, env)
    git_run(["commit", "-m", "cfg second"], r_cfg, env)
    write_bytes(r_cfg / "f1.txt", b"1\n2\n3\n4Y\n5\n6\n7\n8\n")
    write_bytes(r_cfg / "f2.tc", b"raw1\nraw2Y\n")
    write_bytes(r_cfg / "staged.txt", b"s1\n")
    git_run(["add", "staged.txt"], r_cfg, env)

    config_cases: list[tuple[str, list[tuple[str, str]]]] = [
        ("color.ui=always", [("color.ui", "always")]),
        ("core.quotepath=true", [("core.quotepath", "true")]),
        ("core.quotepath=false", [("core.quotepath", "false")]),
        ("diff.noprefix=true", [("diff.noprefix", "true")]),
        ("diff.mnemonicPrefix=true", [("diff.mnemonicPrefix", "true")]),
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
        for t, extra in [
            ("git_status", {}),
            ("git_diff_unstaged", {}),
            ("git_diff_staged", {}),
            ("git_diff", {"target": "HEAD~1"}),
            ("git_diff_summary", {"scope": "unstaged"}),
            ("git_diff_summary", {"scope": "revision", "target": "HEAD~1"}),
            ("git_log", {"max_count": 2}),
            ("git_show", {"revision": "HEAD"}),
            ("git_branch", {"branch_type": "local"}),
        ]:
            tr.compare(f"cfg:{cname}:{t}", brisk, official, t, {"repo_path": str(r_cfg), **extra})
    gc_path.write_text("", encoding="utf-8")
    return notes


def run_random_suite(
    td: Path, env: dict[str, str], brisk: McpStdioClient, official: McpStdioClient, tr: ParityTracker, budget_s: float = 20.0
) -> int:
    rng = random.Random(20261229)
    repos: list[tuple[Path, list[str], list[str]]] = []
    for ri in range(4):
        rp = td / f"rand_repo_{ri}"
        rp.mkdir()
        git_run(["init", "-b", "main"], rp, env)
        git_run(["config", "core.autocrlf", "false"], rp, env)
        commits: list[str] = []
        branches = ["main"]
        for ci in range(5):
            if ci == 2:
                git_run(["checkout", "-b", "side"], rp, env)
                branches.append("side")
            elif ci == 4:
                git_run(["checkout", "main"], rp, env)
            fname = rng.choice(["a.txt", "b.txt", "dir/c.txt", "with space.txt", "bin.dat"])
            if fname == "bin.dat":
                data = bytes(rng.randrange(0, 256) for _ in range(32))
            else:
                data = "".join(f"line-{k}-{rng.randrange(100)}\n" for k in range(rng.randrange(1, 8))).encode("utf-8")
            write_bytes(rp / fname, data)
            git_run(["add", "-A"], rp, env)
            day = 10 + ci
            git_run(
                ["commit", "--allow-empty", "-m", f"rand commit {ri}-{ci}"],
                rp,
                env,
                extra_env={
                    "GIT_AUTHOR_DATE": f"2026-02-{day:02d}T10:00:00+00:00",
                    "GIT_COMMITTER_DATE": f"2026-02-{day:02d}T10:00:00+00:00",
                },
            )
            commits.append(git_run(["rev-parse", "HEAD"], rp, env).stdout.decode().strip())
        # Leave random staged & unstaged modifications
        write_bytes(rp / "a.txt", b"staged rand\n")
        git_run(["add", "a.txt"], rp, env)
        write_bytes(rp / "b.txt", b"unstaged rand\n")
        repos.append((rp, commits, branches))

    deadline = time.monotonic() + budget_s
    calls = 0
    while time.monotonic() < deadline:
        rp, commits, branches = rng.choice(repos)
        tool = rng.choice(READ_TOOLS)
        args: dict[str, Any] = {"repo_path": str(rp)}
        if tool in ("git_diff_unstaged", "git_diff_staged"):
            args["context_lines"] = rng.choice([0, 1, 3, 5])
        elif tool == "git_diff":
            c_a = rng.choice(commits + branches + ["HEAD", "HEAD~1"])
            c_b = rng.choice(commits + branches + ["HEAD"])
            args["target"] = rng.choice([c_a, f"{c_a}..{c_b}", f"{c_a}...{c_b}", f"..{c_b}", f"{c_a}.."])
            args["context_lines"] = rng.choice([0, 3])
        elif tool == "git_diff_summary":
            scope = rng.choice(["unstaged", "staged", "revision"])
            args["scope"] = scope
            if scope == "revision":
                c_a = rng.choice(commits + branches + ["HEAD~1"])
                c_b = rng.choice(commits + branches + ["HEAD"])
                args["target"] = rng.choice([c_a, f"{c_a}..{c_b}"])
        elif tool == "git_log":
            args["max_count"] = rng.choice([1, 2, 5, 10])
            if rng.random() < 0.3:
                args["start_timestamp"] = rng.choice(["2026-02-11T00:00:00Z", "2026-02-20T00:00:00Z"])
            if rng.random() < 0.3:
                args["end_timestamp"] = "2026-02-13T23:59:59Z"
        elif tool == "git_show":
            c_a = rng.choice(commits + branches + ["HEAD", "HEAD:a.txt", "HEAD^{tree}"])
            args["revision"] = c_a
        elif tool == "git_branch":
            args["branch_type"] = rng.choice(["local", "remote", "all"])
            if rng.random() < 0.3:
                args["contains"] = rng.choice(commits)
            if rng.random() < 0.3:
                args["not_contains"] = rng.choice(commits)
        tr.compare(f"rand#{calls}:{tool}", brisk, official, tool, args)
        calls += 1
    return calls


def main() -> int:
    t0 = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="brisk_git_parity_") as tmp:
        td = Path(tmp)
        env = make_isolated_env(td)
        brisk = McpStdioClient([str(resolve_brisk_git())], env)
        official = McpStdioClient(resolve_official_cmd(), env)
        try:
            brisk.initialize()
            official.initialize()
            check_schema_and_unknown_tool(brisk, official)
            tr = ParityTracker(td)
            notes = run_handmade_suite(td, env, brisk, official, tr)
            rand_calls = run_random_suite(td, env, brisk, official, tr, budget_s=20.0)
        finally:
            brisk.close()
            official.close()

        elapsed = time.monotonic() - t0
        print(
            f"PARITY summary: total={tr.total} exact_ok={tr.exact_ok} both_err={tr.both_err} "
            f"expected_diffs={len(tr.expected_diffs)} unexpected_diffs={len(tr.unexpected_diffs)} "
            f"rand_calls={rand_calls} symlinks={notes['symlinks_supported']} "
            f"posix_names={notes['posix_special_names']} elapsed={elapsed:.1f}s"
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
