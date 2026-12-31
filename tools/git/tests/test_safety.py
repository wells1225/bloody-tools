"""Safety tests for bloody-tools-git: `--repository`, hidden credentials, the climb limit and `git_remote`.

Every answer that can be compared is compared with the real mcp-server-git 2026.12.25, named by
`OFFICIAL_GIT_PYTHON`; without it, or with another version, nothing runs. Many cases are ports of
its test_root_identity, test_remote, test_error_redaction, test_entrypoints and test_protocol
(MIT, see NOTICES.txt). Two workers. All credentials are made up. No other computer is contacted:
git talks to a server this script runs on 127.0.0.1, and one path goes through this PC's own share.

    test_safety.py [name ...]      run all tests, or only the named ones
"""

from __future__ import annotations

import ctypes
import hashlib
import http.server
import json
import os
import random
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Callable, Sequence

from mcp_client import (
    McpStdioClient,
    assert_no_host_privacy_leak,
    extract_tool_outcome,
    git_run,
    make_isolated_env,
    resolve_bloody_tools_git,
)

WINDOWS = os.name == "nt"
OFFICIAL_VERSION = "2026.12.25"
SECRET = "MADEUPTOKEN7f3a"
ROOT_TEXT = "root content\n"
OTHER_TEXT = "other content\n"
HIDDEN = "<redacted>"
CANNOT_READ = "git's message is not shown because the configured remote addresses could not be read"
IN_PIECES = "git's message is not shown because it could repeat a configured remote address that may hold a credential"
NEWLINE_REFUSAL = (
    "A configured remote URL contains a newline, so the remotes cannot be listed without risking "
    "a credential in it; git refuses such URLs as well"
)
TOOLS: dict[str, dict[str, Any]] = {
    "git_status": {},
    "git_diff_unstaged": {},
    "git_diff_staged": {},
    "git_diff": {"target": "HEAD"},
    "git_diff_summary": {"scope": "staged"},
    "git_log": {},
    "git_show": {"revision": "HEAD"},
    "git_branch": {"branch_type": "local"},
    "git_remote": {},
}
LISTED = "git cannot be kept inside a folder whose path holds a list separator"
NOT_RUN: list[str] = []


class Server(McpStdioClient):
    """A client that keeps every byte the server writes."""

    def __init__(self, argv: list[str], env: dict[str, str], cwd: Path | None = None) -> None:
        super().__init__(argv, env, cwd)
        self.seen = b""
        self.initialize()

    def recv(self) -> dict[str, Any]:
        assert self.proc.stdout is not None
        line = self.proc.stdout.readline()
        self.seen += line
        if not line:
            raise EOFError(f"server ended, exit {self.proc.wait(timeout=5)}")
        return json.loads(line)

    def ask(self, tool: str, repo_path: Any, **arguments: Any) -> tuple[str, str]:
        kind, text, _ = extract_tool_outcome(self.call_tool(tool, {"repo_path": str(repo_path), **arguments}))
        return kind, str(text).removeprefix(f"Error executing tool {tool}: ")

    def end(self) -> None:
        rc, err = self.close()
        self.seen += err
        assert rc == 0, f"exit {rc}: {err[-300:]!r}"


class Pair:
    """bloody-tools-git and the official server, started the same way."""

    def __init__(self, box: "Box", *argv: Any, cwd: Path | None = None, **env: str) -> None:
        full = {**box.env, **env}
        args = [str(a) for a in argv]
        self.box = box
        self.bloody_tools = Server([str(BLOODY_TOOLS), *args], full, cwd)
        self.official = Server([OFFICIAL, "-X", "utf8", "-m", "mcp_server_git", *args], full, cwd)

    def __enter__(self) -> "Pair":
        return self

    def __exit__(self, kind: Any, *_: Any) -> None:
        for server in (self.bloody_tools, self.official):
            if kind is None:
                server.end()
            else:
                server.proc.kill()
                server.close()
        if kind is None:
            seen = self.bloody_tools.seen.decode("utf-8", "replace").replace("\\\\", "\\").replace("\\localhost\\C$", "C:")
            assert_no_host_privacy_leak(seen, self.box.td, "bloody-tools")

    def same(self, tool: str, repo_path: Any, **arguments: Any) -> tuple[str, str]:
        """Ask both; the answers must be the same. Returns the answer."""
        b = self.bloody_tools.ask(tool, repo_path, **arguments)
        o = self.official.ask(tool, repo_path, **arguments)
        assert b == o, f"{tool} {repo_path} {arguments}:\n  bloody-tools    {b!r}\n  official {o!r}"
        return b


class Box:
    """A temporary folder with its own git configuration."""

    def __init__(self, td: Path) -> None:
        self.td = td
        self.env = make_isolated_env(td, {"GIT_TERMINAL_PROMPT": "0", "NO_PROXY": "*", "PYTHONDONTWRITEBYTECODE": "1"})

    def git(self, cwd: Path, *args: str, check: bool = True) -> str:
        return git_run(list(args), cwd, self.env, check=check).stdout.decode("utf-8", "replace")

    def repo(self, name: str, text: str = ROOT_TEXT) -> Path:
        path = self.td / name
        path.mkdir(parents=True)
        self.git(path, "init", "-qb", "main")
        (path / "f.txt").write_bytes(text.encode())
        self.git(path, "add", ".")
        self.git(path, "commit", "-qm", f"commit in {name}")
        return path

    def partial_clone(self) -> Path:
        """A clone without file contents: reading one makes git contact the remote."""
        source = self.repo("source")
        (source / "f.txt").write_bytes(b"changed\n")
        self.git(source, "commit", "-qam", "second")
        self.git(source, "config", "uploadpack.allowfilter", "true")
        self.git(self.td, "clone", "-q", "--filter=blob:none", "--no-checkout", source.as_uri(), "clone")
        return self.td / "clone"


def outside(path: Any, root: Path) -> tuple[str, str]:
    return "tool_error", f"Repository path '{path}' is outside the allowed repository '{root}'"


def link(at: Path, to: Path) -> None:
    at.symlink_to(to, target_is_directory=True)


def junction(at: Path, to: Path) -> None:
    import _winapi

    _winapi.CreateJunction(str(to), str(at))


def short_name(path: Path) -> str | None:
    buf = ctypes.create_unicode_buffer(1024)
    n = ctypes.windll.kernel32.GetShortPathNameW(str(path), buf, 1024)
    return buf.value if n and buf.value.lower() != str(path).lower() else None


def spellings(path: Path) -> dict[str, str]:
    """Other ways to write `path` that name the same folder."""
    out = {"plain": str(path), "dot": f"{path}{os.sep}.", "slash": f"{path}{os.sep}"}
    if WINDOWS:
        out["lowercase drive"] = str(path)[0].lower() + str(path)[1:]
        out["capitals"] = str(path).upper()
        out["forward slashes"] = path.as_posix()
        short = short_name(path)
        if short:
            out["8.3 name"] = short
            out["8.3 name, lowercase drive"] = short[0].lower() + short[1:]
        elif "8.3 names (this disk makes none)" not in NOT_RUN:
            NOT_RUN.append("8.3 names (this disk makes none)")
    return out


def start_refused(box: Box, *argv: Any, cwd: Path | None = None) -> str:
    res = subprocess.run(
        [str(BLOODY_TOOLS), *map(str, argv)], env=box.env, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, timeout=20
    )
    err = res.stderr.decode()
    assert res.returncode == 1 and res.stdout == b"", f"{argv}: exit {res.returncode}, {res.stdout!r}"
    assert err.endswith("\n") and len(err.splitlines()) == 1, f"{argv}: {err!r}"
    assert SECRET not in err, err
    return err


# --- `--repository` at the start ---


def test_start_refusals(box: Box) -> None:
    root = box.repo("root")
    plain = box.td / "plain"
    plain.mkdir()
    for argv, want in [
        (["--repository"], "--repository needs a path"),
        (["-r"], "--repository needs a path"),
        (["--repository="], "--repository needs a path"),
        (["--repository", ""], "--repository needs a path"),
        (["--repository", root, "--repository", root], "Repeated option '--repository'"),
        (["-r", root, f"--repository={root}"], "Repeated option '--repository'"),
        (["--repository", root, "--version"], "cannot be combined"),
        ([f"-r{root}"], "-r"),
        (["--repository", box.td / "missing"], "missing does not exist"),
        (["--repository", plain], "plain is not a valid Git repository"),
        (["--repository", root / "f.txt" / "x"], "does not exist"),
        (["--repository", root / ".git"], "is inside the Git directory"),
        (["--repository", root / ".git" / "refs"], "is inside the Git directory"),
        (["--repository", f"https://u:{SECRET}@host/r"], "does not exist"),
        (["--repository", f"https://u:a\n{SECRET}@host/r"], "does not exist"),
        (["--repository", "missing\nfolder"], "missing folder does not exist"),
        ([f"--{SECRET[:3]}=https://u:{SECRET}@host/r"], ""),
    ]:
        err = start_refused(box, *argv)
        assert want in err, f"{argv}: {err!r}"

    # A tracked folder laid out as a git directory may name any folder as its work tree.
    other = box.repo("other")
    for n, worktree in enumerate([Path(box.td.anchor), other]):
        fake = root / f"fake{n}"
        (fake / "objects").mkdir(parents=True)
        (fake / "refs").mkdir()
        (fake / "HEAD").write_text("ref: refs/heads/main\n")
        (fake / "config").write_text(f"[core]\n\tbare = false\n\tworktree = {worktree.as_posix()}\n")
        assert "is inside the Git directory" in start_refused(box, "--repository", fake)

    # `.git` leads nowhere: git stops here, so the repository above is not meant.
    (root / "broken").mkdir()
    (root / "broken" / ".git").write_text("gitdir: nowhere\n")
    assert "is not a valid Git repository" in start_refused(box, "--repository", root / "broken")

    # `.git` leads to a bare repository, which has no working tree.
    (root / "to bare").mkdir()
    box.git(box.td, "init", "-q", "--bare", "bare.git")
    (root / "to bare" / ".git").write_text(f"gitdir: {(box.td / 'bare.git').as_posix()}\n")
    assert "is outside the working tree" in start_refused(box, "--repository", root / "to bare")

    # git could not be kept inside this one: its list of folders cannot name the parent.
    listed = box.repo(f"a{os.pathsep}b/root")
    assert "list separator" in start_refused(box, "--repository", listed)
    with Pair(box) as pair:
        assert pair.same("git_status", listed)[0] == "ok"
    # Nor inside this one, whose own subfolders could not be kept apart.
    listed = box.repo(f"r{os.pathsep}s")
    assert "list separator" in start_refused(box, "--repository", listed)

    if WINDOWS:
        for path in (f"\\\\?\\{root}", f"\\\\.\\{root}"):
            start_refused(box, "--repository", path)


def test_start_finds_the_root(box: Box) -> None:
    root = box.repo("root folder")
    sub = root / "sub" / "deeper"
    sub.mkdir(parents=True)
    link(box.td / "link", root)
    bare = box.td / "bare.git"
    box.git(box.td, "init", "-q", "--bare", str(bare))
    box.git(root, "worktree", "add", "-q", str(box.td / "worktree"))
    starts: list[tuple[list[Any], Path | None, Path]] = [
        (["--repository", sub], None, root),
        (["--repository", "."], sub, root),
        (["-r", box.td / "link"], None, root),
        ([f"--repository={root}", "--transport", "stdio"], None, root),
        (["--repository", bare], None, bare),
        (["--repository", box.td / "worktree"], None, box.td / "worktree"),
    ]
    starts += [(["--repository", s], None, root) for s in spellings(root).values()]
    for argv, cwd, want in starts:
        server = Server([str(BLOODY_TOOLS), *map(str, argv)], box.env, cwd)
        assert server.ask("git_branch", want, branch_type="local")[0] == "ok", argv
        kind, text = server.ask("git_status", box.td)
        assert kind == "tool_error" and " is outside the allowed repository " in text, (argv, text)
        server.end()


# --- `--repository` on each call ---


def test_paths_match_official(box: Box) -> None:
    td, root = box.td, box.repo("root folder")
    other = box.repo("other", OTHER_TEXT)
    box.repo("root folder-evil", OTHER_TEXT)
    nested = box.repo("root folder/vendor/nested")
    box.git(td, "init", "-q", "--bare", str(root / "bare.git"))
    (root / "sub").mkdir()
    link(td / "to root", root)
    link(root / "escape", other)
    link(root / "up", td)
    link(root / "inside", nested)
    link(root / "loop", root / "loop")
    link(root / "to nothing", td / "gone" / "x")
    link(root / "to nothing inside", root / "gone")
    escapes = [root / "escape", root / "up" / "other", root / "up" / "missing"]
    escapes += [root / "to nothing", root / "to nothing" / "x", root / "missing" / ".." / ".." / "other"]
    if WINDOWS:
        junction(root / "junction", other)
        junction(root / "junction up", td)
        (td / "gone too").mkdir()
        junction(root / "junction to nothing", td / "gone too")
        os.rmdir(td / "gone too")
        escapes += [root / "junction", root / "junction up" / "other", root / "junction to nothing"]

    with Pair(box, "--repository", root, cwd=root) as pair:
        show = {"revision": "HEAD:f.txt"}
        for path in [root, nested, root / "inside", td / "to root", *spellings(root).values(), "."]:
            assert pair.same("git_show", path, **show) == ("ok", ROOT_TEXT), path
        assert pair.same("git_branch", root / "bare.git", branch_type="local")[0] == "ok"
        for path in [
            other,
            td / "missing",
            td / "root folder-evil",
            td / "root folder-missing",
            td,
            Path(td.anchor),
            root / ".." / "other",
            root / ".." / "missing",
            *escapes,
        ]:
            assert pair.same("git_show", path, **show) == outside(path, root)

        # Inside, but no repository.
        for path in (root / "sub", root / "missing", root / "f.txt"):
            b, o = pair.bloody_tools.ask("git_status", path), pair.official.ask("git_status", path)
            assert b[0] == o[0] == "tool_error" and "outside" not in b[1] + o[1], (b, o)
            assert str(path) in b[1] and str(path) in o[1], (b, o)

        # What `..` means after a missing part cannot be known: refused on every system.
        for path in (root / "missing" / "..", root / "missing" / ".." / "sub", root / "missing" / ".." / "vendor"):
            assert pair.bloody_tools.ask("git_status", path) == outside(path, root)

        # A link to a missing folder inside.
        b = pair.bloody_tools.ask("git_status", root / "to nothing inside")
        assert b == ("tool_error", f"Repository path does not exist: {root / 'gone'}"), b

        # The path after the link and `..` must be the path that was checked.
        for path in (root / "escape" / ".." / "x", root / "escape" / ".." / "other"):
            for server in (pair.bloody_tools, pair.official):
                kind, text = server.ask("git_show", f"{path}", **show)
                assert kind == "tool_error" and OTHER_TEXT not in text, (path, text)
        # The official server says "Invalid path" here, which tells that the path is there.
        assert pair.bloody_tools.ask("git_status", root / "loop") == outside(root / "loop", root)
        assert pair.official.ask("git_status", root / "loop") == ("tool_error", f"Invalid path: {root / 'loop'}")

        # The one check covers each tool and comes before every other answer.
        for tool, arguments in TOOLS.items():
            for path in (other, td / "missing"):
                assert pair.same(tool, path, **arguments) == outside(path, root)
        assert pair.bloody_tools.ask("git_show", other, revision="-x") == outside(other, root)

        # Only Windows refuses `:` in a name. Elsewhere this is a missing path inside the root, whose
        # `:` git would read as a list separator. The credential is hidden in both refusals.
        shown = f"https://{HIDDEN}@host/r"
        listed = ("tool_error", f"Repository path '{shown}' cannot be used with --repository: {LISTED}")
        b = pair.bloody_tools.ask("git_status", f"https://u:{SECRET}@host/r")
        assert b == (outside(shown, root) if WINDOWS else listed), b

        if WINDOWS:
            # Windows opens these under another name than the one that would be compared.
            for path in (f"\\\\?\\{root}", f"\\\\.\\{root}", f"{root}.", f"{root} ", f"{root}::$INDEX_ALLOCATION"):
                assert pair.bloody_tools.ask("git_show", path, **show) == outside(path, root)
            own = f"\\\\localhost\\{root.drive[0]}$\\{root.relative_to(root.anchor)}"
            if os.path.isdir(own):
                assert pair.bloody_tools.ask("git_show", own, **show) == outside(own, root)
                # From a network folder, Windows opens these as network paths. This shows the
                # refusal; that nothing is asked first is shown by the unit test of `may_ask_about`.
                server = Server([str(BLOODY_TOOLS), "--repository", own], box.env, Path(own))
                # Git may refuse a network folder as not this user's own. The limit does not.
                kind, text = server.ask("git_show", own, **show)
                assert (kind, text) == ("ok", ROOT_TEXT) or "dubious ownership" in text, text
                for path in ("\\??\\UNC\\127.0.0.1\\none\\r", "/??/UNC/127.0.0.1/none/r", f"\\??\\{root}"):
                    assert server.ask("git_show", path, **show) == outside(path, Path(own)), path
                server.end()
            else:
                NOT_RUN.append("the root through this PC's own network share (not reachable)")

    # A relative path is read from the server's folder, not from the root.
    with Pair(box, "--repository", root, cwd=td) as pair:
        assert pair.same("git_status", ".") == outside(".", root)


def test_link_then_dotdot(box: Box) -> None:
    # `<root>/link/../../sub` is `<root>/sub` when the link is followed first, and the repository
    # `<td>/sub` outside the root when `..` is applied to the text first, as GitPython does.
    root = box.repo("root")
    (root / "a" / "b").mkdir(parents=True)
    link(root / "link", root / "a" / "b")
    box.repo("root/sub")
    box.repo("sub", OTHER_TEXT)
    path = f"{root}{os.sep}link{os.sep}..{os.sep}..{os.sep}sub"
    with Pair(box, "--repository", root) as pair:
        assert pair.bloody_tools.ask("git_show", path, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
        want = outside(path, root) if WINDOWS else ("ok", ROOT_TEXT)
        assert pair.official.ask("git_show", path, revision="HEAD:f.txt") == want


def test_root_swapped(box: Box) -> None:
    def removed(at: Path, to: Path) -> None:
        pass

    def directory(at: Path, to: Path) -> None:
        to.rename(at)

    swaps: dict[str, Callable[[Path, Path], None]] = {"link": link, "directory": directory, "removed": removed}
    if WINDOWS:
        swaps["junction"] = junction
    for name, swap in swaps.items():
        root = box.repo(f"{name}/root")
        other = box.repo(f"{name}/other", OTHER_TEXT)
        held = root.with_name("held")
        with Pair(box, "--repository", root) as pair:
            assert pair.same("git_show", root, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
            root.rename(held)
            swap(root, other)
            want = (
                f"The allowed repository '{root}' is no longer the directory the server started with; "
                "restart the server to use the directory now at this path"
            )
            for tool, arguments in TOOLS.items():
                assert pair.same(tool, root, **arguments) == ("tool_error", want), name
            # The old folder under its new name is not the root either.
            assert pair.same("git_status", held) == ("tool_error", want)
            if name in ("link", "junction"):
                os.rmdir(root) if WINDOWS else os.unlink(root)
                held.rename(root)
                assert pair.same("git_show", root, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)


def test_git_directories_are_gits_business(box: Box) -> None:
    # As the official server: the limit is on the path a call names, not on where git keeps its data.
    main = box.repo("main")
    worktree = box.td / "worktree"
    box.git(main, "worktree", "add", "-q", str(worktree))
    box.git(box.td, "clone", "-q", "--shared", str(main), "shared")
    box.git(main, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", str(box.td / "shared"), "sm")
    link(main / ".git" / "head-link", main / ".git" / "HEAD")
    for root in (worktree, box.td / "shared", main, main / "sm"):
        with Pair(box, "--repository", root) as pair:
            assert pair.same("git_show", root, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
            assert pair.same("git_status", root)[0] == "ok"
    with Pair(box, "--repository", main) as pair:
        assert pair.same("git_show", main / "sm", revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
        assert pair.same("git_status", worktree) == outside(worktree, main)


def test_named_git_directories(box: Box) -> None:
    # A git directory named by the call works when all it leads to is inside.
    main = box.repo("main")
    source = box.repo("source")
    box.git(main, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", str(source), "sm")
    box.git(box.td, "clone", "-q", "--bare", str(main), str(main / "bare.git"))
    box.git(main, "worktree", "add", "-q", str(main / "inside"))
    box.git(main, "worktree", "add", "-q", str(box.td / "outside"))
    admin = main / ".git" / "worktrees"
    with Pair(box, "--repository", main) as pair:
        for path in (main / ".git", main / "bare.git", admin / "inside", main / "inside"):
            assert pair.same("git_show", path, revision="HEAD:f.txt") == ("ok", ROOT_TEXT), path
        # The official server looks for this one's content in the repository above.
        assert pair.bloody_tools.ask("git_show", main / ".git" / "modules" / "sm", revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
        # Not when its worktree is outside. The official server opens that one.
        for tool, arguments in TOOLS.items():
            assert pair.bloody_tools.ask(tool, admin / "outside", **arguments) == outside(admin / "outside", main)
        assert pair.official.ask("git_show", admin / "outside", revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
    with Pair(box) as pair:
        assert pair.same("git_show", admin / "outside", revision="HEAD:f.txt") == ("ok", ROOT_TEXT)


def test_tracked_git_directories(box: Box) -> None:
    # Ordinary tracked files can be laid out as a git directory that points anywhere. None of the
    # nine tools may follow one out of the root.
    source, other = box.repo("source"), box.repo("other", OTHER_TEXT)
    bare = box.td / "bare.git"
    box.git(box.td, "clone", "-q", "--bare", str(other), str(bare))

    def track(name: str, files: dict[str, str]) -> None:
        for file, text in {"HEAD": "ref: refs/heads/main\n", "objects/k": "", "refs/k": "", **files}.items():
            at = source / name / file
            at.parent.mkdir(parents=True, exist_ok=True)
            at.write_text(text)

    track("gitdir relative", {"commondir": ".\n", "gitdir": "../../other/.git\n"})
    track("gitdir absolute", {"commondir": ".\n", "gitdir": f"{(other / '.git').as_posix()}\n"})
    track("commondir relative", {"commondir": "../../other/.git\n"})
    track("commondir absolute", {"commondir": f"{(other / '.git').as_posix()}\n"})
    track("gitdir missing", {"commondir": ".\n", "gitdir": "../../missing/.git\n"})
    # All three of its folders are inside, but git starts in the second, which leads out.
    track("nested", {"commondir": ".\n", "gitdir": "inner/.git\n"})
    track("nested/inner", {"commondir": "../../../other/.git\n"})
    names = ["gitdir relative", "gitdir absolute", "commondir relative", "commondir absolute", "gitdir missing", "nested"]
    leaks = names[:4] + ["nested"]
    if WINDOWS:
        # Git takes this from the top of the drive. The same folders inside make it look harmless.
        rooted = bare.as_posix()[2:]
        track("rooted", {"commondir": f"{rooted}\n", f".{rooted}/objects/k": "", f".{rooted}/refs/k": ""})
        track("gitdir rooted", {"commondir": ".\n", "gitdir": f"{(other / '.git').as_posix()[2:]}\n"})
        track("network", {"commondir": "//127.0.0.1/none/r.git\n"})
        names += ["rooted", "gitdir rooted", "network"]
        leaks += ["rooted", "gitdir rooted"]
    box.git(source, "add", "-A")
    box.git(source, "commit", "-qm", "folders laid out as git directories")
    box.git(box.td, "clone", "-q", str(source), "victim")
    root = box.td / "victim"

    server = Server([str(BLOODY_TOOLS), "--repository", str(root)], box.env)
    for name in names:
        for tool, arguments in TOOLS.items():
            assert server.ask(tool, root / name, **arguments) == outside(root / name, root), (name, tool)
        assert server.ask("git_show", root / name, revision="HEAD:f.txt") == outside(root / name, root), name
    assert server.ask("git_show", root, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
    server.end()
    assert b"commit in other" not in server.seen and OTHER_TEXT.strip().encode() not in server.seen
    # Without the limit each of them does lead out, so the refusals above mean something.
    server = Server([str(BLOODY_TOOLS)], box.env)
    for name in leaks:
        assert server.ask("git_show", root / name, revision="HEAD:f.txt") == ("ok", OTHER_TEXT), name
    server.end()


class CountingPipe:
    """A pipe on this PC that counts who opens it. Named as `//127.0.0.1/pipe/...` it looks like a
    path on another computer."""

    def __init__(self) -> None:
        self.name = f"bgs_{os.getpid()}_{os.urandom(4).hex()}"
        self.opened = 0
        self.next = self.instance()
        threading.Thread(target=self.count, daemon=True).start()

    def instance(self) -> int:
        import _winapi

        return _winapi.CreateNamedPipe(f"\\\\.\\pipe\\{self.name}", _winapi.PIPE_ACCESS_DUPLEX, 0, 255, 512, 512, 0, 0)

    def count(self) -> None:
        import _winapi

        while True:
            pipe = self.next
            try:
                _winapi.ConnectNamedPipe(pipe, False)
            except OSError as e:
                # Someone came before the wait began, and may have left again.
                if e.winerror not in (232, 535):
                    raise
            self.next = self.instance()
            self.opened += 1
            _winapi.CloseHandle(pipe)

    def new(self) -> int:
        """How often it was opened since the last call."""
        time.sleep(0.2)
        count, self.opened = self.opened, 0
        return count


def test_tracked_gitdir_of_the_start_folder(box: Box) -> None:
    # `x` leads to `y`, which is inside and has no `.git`. Git fails there. The `gitdir` file in `y`
    # names a path on another computer, which may not be opened to explain the failure either.
    if not WINDOWS:
        NOT_RUN.append("a `gitdir` file that names another computer (Windows only)")
        return
    pipe = CountingPipe()
    source = box.repo("source")
    for name, gitdir in {"x": "../y/.git", "y": f"//127.0.0.1/pipe/{pipe.name}/.git"}.items():
        for file, text in {"HEAD": NO_COMMIT, "objects/k": "", "refs/k": "", "commondir": ".\n", "gitdir": f"{gitdir}\n"}.items():
            (source / name / file).parent.mkdir(parents=True, exist_ok=True)
            (source / name / file).write_text(text)
    # A worktree's own files may include one with that name.
    (source / "gitdir").write_text("just a file\n")
    box.git(source, "add", "-A")
    box.git(source, "commit", "-qm", "folders laid out as git directories")
    root = box.td / "victim"
    box.git(box.td, "clone", "-q", str(source), str(root))
    box.git(root, "worktree", "add", "-q", "--detach", str(root / "inside"))

    wrong = []
    server = Server([str(BLOODY_TOOLS), "--repository", str(root)], box.env)
    for name in ("x", "y"):
        for tool, arguments in TOOLS.items():
            answer = server.ask(tool, root / name, **arguments)
            opened = pipe.new()
            if answer != outside(root / name, root) or opened:
                wrong.append(f"{name} ({tool}): {answer[0]}, opened {opened} times")
    for path in (root / "inside", root / ".git" / "worktrees" / "inside"):
        assert server.ask("git_show", path, revision="HEAD:f.txt") == ("ok", ROOT_TEXT), path
    server.end()
    # Without a limit only naming `y` itself looks the name up, as in the official server.
    server = Server([str(BLOODY_TOOLS)], box.env)
    for tool, arguments in TOOLS.items():
        server.ask(tool, root / "x", **arguments)
        if opened := pipe.new():
            wrong.append(f"x without a limit ({tool}): opened {opened} times")
    server.ask("git_status", root / "y")
    assert pipe.new(), "naming `y` without a limit does not open the pipe: the test proves nothing"
    server.end()
    assert not wrong, "; ".join(wrong)


def link_file(at: Path, to: Path | str) -> None:
    at.symlink_to(to, target_is_directory=False)


class Tracked:
    """A cloned repository `root` whose tracked folders are laid out as git directories, next to
    `other`, a repository outside it that none of them may reach."""

    def __init__(self, box: Box) -> None:
        self.box = box
        self.source, self.other = box.repo("source"), box.repo("other", OTHER_TEXT)
        self.root = box.td / "victim"
        self.sha = box.git(self.other, "rev-parse", "HEAD").strip()
        self.names: list[str] = []
        (self.source / "sub").mkdir()
        (self.source / "sub" / "k").write_text("")
        box.git(self.source, "config", "core.symlinks", "true")

    def add(self, name: str, files: dict[str, str | bytes] | None = None, links: dict[str, str] | None = None) -> None:
        """Lay out `name`. A link's target is relative to the folder the link is in."""
        self.names.append(name)
        links = links or {}
        base = {"HEAD": "ref: refs/heads/main\n", "refs/heads/main": self.sha + "\n", "objects/k": ""}
        for file, text in {**base, **(files or {})}.items():
            if any(file == at or file.startswith(at + "/") for at in links):
                continue
            path = self.source / name / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text if isinstance(text, bytes) else text.encode())
        for at, to in links.items():
            path = self.source / name / at
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(to.replace("/", os.sep), target_is_directory=(path.parent / to).is_dir())

    def clone(self) -> None:
        self.box.git(self.source, "add", "-f", "-A")
        self.box.git(self.source, "commit", "-qm", "folders laid out as git directories")
        self.box.git(self.box.td, "clone", "-q", "-c", "core.symlinks=true", str(self.source), str(self.root))

    def check(self, asks: dict[str, tuple[str, dict[str, Any], str]]) -> None:
        """No tool may answer for any of the folders. `asks` holds the call that shows content of
        `other` without a limit, so that the refusals mean something."""
        want = {name: outside(self.root / name, self.root) for name in self.names}
        let_in: list[str] = []
        server = Server([str(BLOODY_TOOLS), "--repository", str(self.root)], self.box.env)
        for name in self.names:
            calls = [(tool, arguments) for tool, arguments in TOOLS.items()]
            if name in asks:
                calls.insert(0, asks[name][:2])
            for tool, arguments in calls:
                if server.ask(tool, self.root / name, **arguments) != want[name]:
                    let_in.append(f"{name} ({tool})")
                    break
        assert server.ask("git_show", self.root, revision="HEAD:f.txt") == ("ok", ROOT_TEXT)
        server.end()
        server = Server([str(BLOODY_TOOLS)], self.box.env)
        for name, (tool, arguments, shown) in asks.items():
            kind, text = server.ask(tool, self.root / name, **arguments)
            assert kind == "ok" and shown in text, f"{name} does not lead out: {text!r}"
        server.end()
        assert not let_in, f"{len(let_in)} of {len(self.names)} not refused: {', '.join(let_in)}"


def index_naming(path: bytes, blob: str) -> bytes:
    """A git `index` that lists the file `path`, which may be anywhere, with the content `blob`."""
    entry = bytes(24) + (0o100644).to_bytes(4, "big") + bytes(12) + bytes.fromhex(blob) + len(path).to_bytes(2, "big") + path
    entry += bytes(8 - len(entry) % 8)
    index = b"DIRC" + (2).to_bytes(4, "big") + (1).to_bytes(4, "big") + entry
    return index + hashlib.sha1(index).digest()


NO_COMMIT = "ref: refs/heads/new\n"
SHOW_OTHER = ("git_show", {"revision": "HEAD:f.txt"}, OTHER_TEXT)


def test_tracked_links(box: Box) -> None:
    # Git checks tracked links out as links (on Windows with `core.symlinks`).
    t = Tracked(box)
    git, up = t.other / ".git", "../../other/.git"
    asks: dict[str, tuple[str, dict[str, Any], str]] = {}
    t.add("objects", links={"objects": f"{up}/objects"})
    t.add("refs and objects", links={"objects": f"{up}/objects", "refs": f"{up}/refs"})
    t.add("a branch", links={"objects": f"{up}/objects", "refs/heads/main": f"../../{up}/refs/heads/main"})
    loose = sorted(p.relative_to(git).as_posix() for p in (git / "objects").glob("??/*"))
    t.add("object folders", links={d: f"../{up}/{d}" for d in {o.rsplit("/", 1)[0] for o in loose}})
    t.add("object files", links={o: f"../../{up}/{o}" for o in loose})
    box.git(box.td, "clone", "-q", "--bare", "--no-local", str(t.other), "packed.git")
    t.add("packs", links={"objects/pack": "../../../packed.git/objects/pack"})
    (box.td / "outside-alternates").write_bytes((git / "objects").as_posix().encode() + b"\n")
    t.add("alternates file", links={"objects/info/alternates": "../../../../outside-alternates"})
    (box.td / "outside-info").mkdir()
    (box.td / "outside-info" / "alternates").write_bytes((git / "objects").as_posix().encode() + b"\n")
    t.add("info folder", links={"objects/info": "../../../outside-info"})
    (box.td / "outside-config").write_bytes(b"[core]\n\trepositoryformatversion = 0\n\tworktree = ../../other\n")
    t.add("config", {"HEAD": NO_COMMIT}, {"config": "../../outside-config"})
    # Through a second link, or a second folder, that is inside.
    (t.source / "to-other").symlink_to(".." + os.sep + "other", target_is_directory=True)
    t.add("two links", links={"objects": "../to-other/.git/objects"})
    (t.source / "stored").mkdir()
    (t.source / "stored" / "pack").symlink_to(os.sep.join(["..", "..", "packed.git", "objects", "pack"]), target_is_directory=True)
    t.add("link to a folder with a link", links={"objects": "../stored"})
    t.add("alternate with a link", {"objects/info/alternates": "../../stored\n"})
    t.add("shared folder", {"commondir": "../objects\n"})
    asks = {name: SHOW_OTHER for name in t.names if name != "config"}
    asks["config"] = ("git_status", {}, "f.txt")
    # These show nothing by themselves. They are refused all the same.
    t.add("deep in refs", links={"refs/remotes/a/b/c": "../../../../../../other"})
    t.add("info", links={"info": "../../other"})
    t.add("to nothing", links={"refs/heads/x": "../../../missing"})
    t.add("to itself", links={"refs/heads/loop": "loop"})
    t.add("inside", links={"objects/sub": "../../sub"})
    t.add("HEAD", links={"HEAD": "../../other/.git/HEAD"})
    t.clone()
    assert (t.root / "objects" / "objects").is_symlink(), "the clone holds no links: the test proves nothing"
    t.check(asks)


def test_tracked_settings(box: Box) -> None:
    t = Tracked(box)
    core = "[core]\n\trepositoryformatversion = 0\n"
    lists = ("git_status", {}, "f.txt")
    asks: dict[str, tuple[str, dict[str, Any], str]] = {}
    other = t.other.as_posix()
    worktrees = {
        "relative": f"{core}\tworktree = ../../other\n",
        "absolute": f"{core}\tworktree = {other}\n",
        "quoted": f'{core}\tworktree = "../../ot"her ; comment\n',
        "capitals": f"[CORE]\n\tRepositoryFormatVersion = 0\n[Core] WorkTree=../../other\n",
        "line ends": f"{core}\tworktree = ../../other\n".replace("\n", "\r\n"),
        "set twice": f"{core}\tworktree = .\n\tworktree = ../../other\n",
        "after a name": f"{core}\tworktree = ../sub/../../other\n",
    }
    if WINDOWS:
        worktrees["no drive"] = f"{core}\tworktree = {other[2:]}\n"
        worktrees["backslashes"] = f"{core}\tworktree = ..\\\\..\\\\other\n"
    for name, config in worktrees.items():
        t.add(name, {"HEAD": NO_COMMIT, "config": config})
        asks[name] = lists
    second = core.replace("= 0", "= 1") + "[extensions]\n\tworktreeConfig = true\n"
    t.add("config.worktree", {"HEAD": NO_COMMIT, "config": second, "config.worktree": "[core]\n\tworktree = ../../other\n"})
    asks["config.worktree"] = lists
    # A worktree inside is enough for a tracked index to name any file, and for a tracked hook.
    blob = box.git(t.other, "rev-parse", "HEAD:f.txt").strip()
    path = b"../../other/new.txt"
    (t.other / "new.txt").write_bytes(b"not committed\n")
    index = index_naming(path, blob)
    objects = {f"objects/{blob[:2]}/{blob[2:]}": (t.other / ".git" / "objects" / blob[:2] / blob[2:]).read_bytes()}
    t.add("index", {"config": f"{core}\tworktree = ../sub\n", "index": index, **objects})
    asks["index"] = ("git_diff_unstaged", {}, "+not committed")
    # Fetched from the address when an object is missing.
    promisor = '[extensions]\n\tpartialClone = o\n[remote "o"]\n\tpromisor = true\n\turl = ../../other\n'
    t.add("promisor", {"config": core.replace("= 0", "= 1") + promisor})
    asks["promisor"] = SHOW_OTHER
    # Programs. Each would write a file.
    ran = (box.td / "ran").as_posix()
    t.add("fsmonitor", {"HEAD": NO_COMMIT, "config": f'{core}\tworktree = ../sub\n\tfsmonitor = "echo ran >{ran}; :"\n'})
    asks["fsmonitor"] = ("git_status", {}, "On branch new")
    # Refused, but nothing is shown by themselves.
    (box.td / "outside.cfg").write_text("[user]\n\tname = x\n")
    t.add("include", {"config": f"{core}[include]\n\tpath = ../../outside.cfg\n"})
    t.add("includeIf", {"config": f'{core}[includeIf "onbranch:main"]\n\tpath = ../../outside.cfg\n'})
    t.add("program", {"config": f"{core}[log]\n\tshowSignature = true\n[gpg]\n\tprogram = nothing\n"})
    t.add("refstorage", {"config": f"{core}[extensions]\n\trefStorage = files://../../other/.git\n"})
    t.add("over two lines", {"config": f"{core}\tworktree = ../../\\\nother\n"})
    t.add("not UTF-8", {"config": core.encode() + b"# \xe9\n"})
    t.add("too long", {"config": core + "#" * 1_048_576})
    t.clone()
    server = Server([str(BLOODY_TOOLS), "--repository", str(t.root)], box.env)
    server.ask("git_status", t.root / "fsmonitor")
    server.end()
    ran_with_limit = Path(ran).exists()
    t.check(asks)
    assert Path(ran).exists(), "the program does not run without a limit: the test proves nothing"
    assert not ran_with_limit


def test_tracked_alternates(box: Box) -> None:
    t = Tracked(box)
    other = (t.other / ".git" / "objects").as_posix()
    given = {
        "relative": "../../../other/.git/objects\n",
        "absolute": f"{other}\n",
        "no line end": other,
        "after others": f"# c\n\n../../sub\n{other}\n",
        "quoted": f'"{other}"\n',
        "after a name": "../../sub/../../other/.git/objects\n",
        "chained": "../../store\n",
        "chained twice": "../../first\n",
    }
    if WINDOWS:
        given["no drive"] = f"{other[2:]}\n"
        given["backslashes"] = "..\\..\\..\\other\\.git\\objects\n"
    for name, text in given.items():
        t.add(name, {"objects/info/alternates": text})
    for name, text in {"store": "../../other/.git/objects\n", "first": "../store\n"}.items():
        (t.source / name / "info").mkdir(parents=True)
        (t.source / name / "info" / "alternates").write_bytes(text.encode())
    asks = {name: SHOW_OTHER for name in t.names}
    t.add("http", {"objects/info/http-alternates": f"{other}\n"})
    t.add("not UTF-8", {"objects/info/alternates": b"\xe9\n"})
    t.add("too long", {"objects/info/alternates": "#" * 1_048_577})
    t.clone()
    t.check(asks)


def test_tracked_root_folder(box: Box) -> None:
    # The top folder of a clone holds tracked files too, so it is no better than a folder below it
    # when it is named as the shared data or as an object store.
    def case(name: str) -> Tracked:
        (box.td / name).mkdir()
        return Tracked(Box(box.td / name))

    def put(t: Tracked, files: dict[str, str]) -> None:
        for file, text in files.items():
            (t.source / file).parent.mkdir(parents=True, exist_ok=True)
            (t.source / file).write_bytes(text.encode())

    failures: list[str] = []

    def check(name: str, t: Tracked, asks: dict[str, tuple[str, dict[str, Any], str]]) -> None:
        t.clone()
        try:
            t.check(asks)
        except AssertionError as e:
            failures.append(f"{name}: {e}")

    t = case("settings")
    ran = (box.td / "settings" / "ran").as_posix()
    config = f'[core]\n\trepositoryformatversion = 1\n\tworktree = ../sub\n\tfsmonitor = "echo ran >{ran}; :"\n'
    put(t, {"config": config + "[extensions]\n\tworktreeConfig = true\n", "objects/k": "", "refs/k": ""})
    t.add("x", {"HEAD": NO_COMMIT, "commondir": "..\n", "config.worktree": "[core]\n\tworktree = ../sub\n"})
    t.add("y", {"HEAD": NO_COMMIT, "commondir": "..\n"})
    t.clone()
    server = Server([str(BLOODY_TOOLS), "--repository", str(t.root)], t.box.env)
    for name in t.names:
        for tool, arguments in TOOLS.items():
            if server.ask(tool, t.root / name, **arguments) != outside(t.root / name, t.root):
                failures.append(f"settings: {name} ({tool})")
    server.end()
    if Path(ran).exists():
        failures.append("settings: a program ran")
        Path(ran).unlink()
    server = Server([str(BLOODY_TOOLS)], t.box.env)
    server.ask("git_status", t.root / "x")
    server.end()
    assert Path(ran).exists(), "the program does not run without a limit: the test proves nothing"

    t = case("alternates")
    put(t, {"objects/info/alternates": "../../other/.git/objects\n", "refs/heads/main": t.sha + "\n"})
    t.add("x", {"commondir": "..\n"})
    check("alternates", t, {"x": SHOW_OTHER})

    t = case("a link in a store")
    t.box.git(t.box.td, "clone", "-q", "--bare", "--no-local", str(t.other), "packed.git")
    (t.source / "pack").symlink_to(os.sep.join(["..", "packed.git", "objects", "pack"]), target_is_directory=True)
    t.add("x", {"objects/info/alternates": "../..\n"})
    check("a link in a store", t, {"x": SHOW_OTHER})
    assert not failures, "; ".join(failures)


def test_tracked_dotdot_after_a_link(box: Box) -> None:
    # Git for Windows applies the `..` to the text, which leads to `other` next to the root. After
    # following the links it is the root's own `.git`.
    t = Tracked(box)
    (t.source / "d1" / "d2").mkdir(parents=True)
    (t.source / "d1" / "d2" / "k").write_text("")
    (t.source / "d1" / "y").mkdir()
    (t.source / "d1" / "y" / "k").write_text("")
    (t.source / "ln").symlink_to(os.sep.join(["d1", "d2"]), target_is_directory=True)
    (t.source / "other").symlink_to(".", target_is_directory=True)
    t.add("commondir", {"commondir": "../ln/../../other/.git\n"})
    t.add("gitdir", {"commondir": ".\n", "gitdir": "../ln/../y/.git\n"})
    if WINDOWS:
        t.add("backslashes", {"commondir": "..\\ln\\..\\..\\other\\.git\n"})
    t.clone()
    assert (t.root / "ln").is_symlink(), "the clone holds no links: the test proves nothing"
    t.check({name: SHOW_OTHER for name in t.names if WINDOWS and name != "gitdir"})


def test_tracked_folder_shares_a_submodule(box: Box) -> None:
    # The submodule's own settings hold its work tree. With a tracked `index`, git would show any file.
    t = Tracked(box)
    source = box.repo("submodule source")
    allow = ("-c", "protocol.file.allow=always")
    box.git(t.source, *allow, "submodule", "--quiet", "add", str(source), "sm")
    blob = box.git(source, "rev-parse", "HEAD:f.txt").strip()
    (t.other / "new.txt").write_bytes(b"not committed\n")
    index = index_naming(b"../../other/new.txt", blob)
    t.add("a/b/x", {"commondir": "../../../.git/modules/sm\n", "index": index})
    t.clone()
    box.git(t.root, *allow, "submodule", "--quiet", "update", "--init")
    module = t.root / ".git" / "modules" / "sm"
    box.git(t.root / "sm", "config", "core.repositoryformatversion", "1")
    box.git(t.root / "sm", "config", "extensions.worktreeConfig", "true")
    assert "worktree = " in (module / "config").read_text(), "the submodule names no work tree: the test proves nothing"
    t.check({"a/b/x": ("git_diff_unstaged", {}, "+not committed")})
    server = Server([str(BLOODY_TOOLS), "--repository", str(t.root)], box.env)
    for path in (module, t.root / "sm"):
        assert server.ask("git_show", path, revision="HEAD:f.txt") == ("ok", ROOT_TEXT), path
        assert server.ask("git_status", path)[0] == "ok", path
    server.end()


def test_worktree_inside_dot_git(box: Box) -> None:
    # What a worktree in `.git` holds was checked out, so it is tracked there as well.
    t = Tracked(box)
    ran = (box.td / "ran").as_posix()
    config = f'[core]\n\trepositoryformatversion = 0\n\tworktree = ../sub\n\tfsmonitor = "echo ran >{ran}; :"\n'
    t.add("y", {"HEAD": NO_COMMIT, "config": config})
    # The top of that worktree as an object store. The link leads out from there.
    box.git(box.td, "clone", "-q", "--bare", "--no-local", str(t.other), "packed.git")
    up = [".."] * 4
    (t.source / "pack").symlink_to(os.sep.join([*up, "packed.git", "objects", "pack"]), target_is_directory=True)
    t.add("store", {"objects/info/alternates": "../../.git/checkouts/w\n"})
    t.clone()
    checkout = t.root / ".git" / "checkouts" / "w"
    box.git(t.root, "worktree", "add", "-q", "--detach", str(checkout))
    server = Server([str(BLOODY_TOOLS), "--repository", str(t.root)], box.env)
    let_in = [tool for tool, arguments in TOOLS.items() if server.ask(tool, checkout / "y", **arguments) != outside(checkout / "y", t.root)]
    server.end()
    ran_with_limit = Path(ran).exists()
    server = Server([str(BLOODY_TOOLS)], box.env)
    server.ask("git_status", checkout / "y")
    server.end()
    assert Path(ran).exists(), "the program does not run without a limit: the test proves nothing"
    assert not let_in and not ran_with_limit, f"not refused: {let_in}, program ran: {ran_with_limit}"
    t.check({"store": SHOW_OTHER})
    # The worktree itself, and its folder in `.git`, still work.
    with Pair(box, "--repository", t.root) as pair:
        for path in (checkout, t.root / ".git" / "worktrees" / "w", t.root / ".git"):
            assert pair.same("git_show", path, revision="HEAD:f.txt") == ("ok", ROOT_TEXT), path


def test_tracked_files_that_take_long_to_read(box: Box) -> None:
    t = Tracked(box)
    t.add("stores", {"objects/info/alternates": "a\n" * 40_000})
    t.add("the same store", {"objects/info/alternates": "../../sub\n" * 40_000})
    # Looking up a missing folder gets slower with its depth.
    t.add("one long line", {"objects/info/alternates": "a/" * 15_000 + "\n"})
    t.add("a long commondir", {"commondir": "a/" * 16_000 + "\n"})
    t.add("a long gitdir", {"commondir": ".\n", "gitdir": "a/" * 16_000 + ".git\n"})
    # Each file is within the limits for one, and all name the same folder.
    for name, line in {"long lines in many stores": "../../sub/" + "a/" * 2_000, "many stores": "../../sub"}.items():
        t.add(name, {"objects/info/alternates": "".join(f"../s{i}\n" for i in range(12))})
        for i in range(12):
            info = t.source / name / f"s{i}" / "info"
            info.mkdir(parents=True)
            (info / "alternates").write_bytes(f"{line}\n".encode() * 32)
    t.add("a long name", {"config": "[core]\n" + "a" * 600_000 + "\n"})
    # Each of the settings repeats the section's name.
    t.add("a long section", {"config": f'[user "{"a" * 10_000}"]\n' + "b\n" * 1_000})
    names = [*t.names, "/".join("a" * 15_000)]
    # Stores inside each other, so that each of them leads to the same 6,000 files and folders. The
    # limit is 100,000 for the whole call: 10 such stores pass, and twice 10 or 31 do not.
    for i in range(3_000):
        file = t.source / "deep" / "/".join("a" * 30) / f"d{i}" / "k"
        file.parent.mkdir(parents=True)
        file.write_bytes(b"")
    few, many = ("".join(f"../../deep{'/a' * i}\n" for i in range(count)) for count in (10, 31))
    t.add("few nested stores", {"objects/info/alternates": few})
    nested = {
        "few and a commondir": {"objects/info/alternates": few, "commondir": "../few nested stores\n"},
        "few and a start folder": {"objects/info/alternates": few, "commondir": ".\n", "gitdir": "../few nested stores/.git\n"},
        "nested stores": {"objects/info/alternates": many},
        "nested stores and a commondir": {"objects/info/alternates": many, "commondir": "../nested stores\n"},
    }
    for name, files in nested.items():
        t.add(name, files)
    t.clone()
    server = Server([str(BLOODY_TOOLS), "--repository", str(t.root)], box.env)
    wrong = []
    for name in names:
        times = []
        for _ in range(3):
            start = time.perf_counter()
            answer = server.ask("git_branch", t.root / name, branch_type="local")
            times.append(time.perf_counter() - start)
            if answer != outside(t.root / name, t.root) or times[-1] > 2:
                break
        if answer != outside(t.root / name, t.root) or min(times) >= 0.5:
            wrong.append(f"{name[:40]}: {answer[0]} after {min(times):.2f}s")
    for name in nested:
        start = time.perf_counter()
        answer = server.ask("git_branch", t.root / name, branch_type="local")
        took = time.perf_counter() - start
        # Looking through 100,000 files and folders takes about 2 seconds.
        if answer != outside(t.root / name, t.root) or took >= 6:
            wrong.append(f"{name}: {answer[0]} after {took:.2f}s")
    answer = server.ask("git_branch", t.root / "few nested stores", branch_type="local")
    assert answer == ("ok", "main"), f"a folder within the limit is refused: {answer}"
    server.end()
    assert not wrong, "; ".join(wrong)


def test_untracked_git_directories(box: Box) -> None:
    # What git keeps in `.git` cannot come with a clone, and the root was named by the owner.
    other = box.repo("other", OTHER_TEXT)
    root = box.repo("root")
    show = {"revision": "HEAD:f.txt"}
    bare = root / "bare.git"
    box.git(box.td, "clone", "-q", "--bare", "--no-local", str(root), str(bare))
    box.git(bare, "config", "branch.main.remote", "origin")
    # A store and a worktree inside the root.
    box.git(box.td, "clone", "-q", "--bare", "--shared", str(root), str(root / "shared.git"))
    box.git(bare, "worktree", "add", "-q", "--detach", str(root / "wt"))
    dot_git = root / ".git"
    config = (dot_git / "config").read_bytes()
    with Pair(box, "--repository", root) as pair:
        for path in (root, dot_git, bare, root / "shared.git", root / "wt", bare / "worktrees" / "wt"):
            assert pair.same("git_show", path, **show) == ("ok", ROOT_TEXT), path
        # Settings of the owner's own that a tracked folder may not have.
        for more in (b"[diff]\n\texternal = x\n", b"[core]\n\tworktree = ../../root\n", b'[alias]\n\tx = "!a \\\\ b" # c\n'):
            (dot_git / "config").write_bytes(config + more)
            for path in (dot_git, root / ".GIT") if WINDOWS else (dot_git,):
                assert pair.bloody_tools.ask("git_show", path, **show) == ("ok", ROOT_TEXT), (path, more)
        # Those that lead git out, when the call names `.git` itself. By way of the repository
        # they are git's business.
        (box.td / "outside.cfg").write_text("")
        alternates = dot_git / "objects" / "info" / "alternates"
        for more in (b"[core]\n\tworktree = ../../other\n", b"[include]\n\tpath = ../../outside.cfg\n"):
            (dot_git / "config").write_bytes(config + more)
            assert pair.bloody_tools.ask("git_show", dot_git, **show) == outside(dot_git, root), more
            assert pair.same("git_show", root, **show) == ("ok", ROOT_TEXT)
        (dot_git / "config").write_bytes(config)
        alternates.write_text((other / ".git" / "objects").as_posix() + "\n")
        for path in (dot_git, root / "shared.git"):
            assert pair.bloody_tools.ask("git_show", path, **show) == outside(path, root)
        assert pair.same("git_show", root, **show) == ("ok", ROOT_TEXT)
        alternates.unlink()
        for part, is_dir in (("objects", True), ("refs", True), ("config", False)):
            (dot_git / part).rename(box.td / part)
            (dot_git / part).symlink_to(box.td / part, target_is_directory=is_dir)
            assert pair.bloody_tools.ask("git_show", dot_git, **show) == outside(dot_git, root), part
            assert pair.same("git_show", root, **show) == ("ok", ROOT_TEXT)
            (dot_git / part).rmdir() if WINDOWS and is_dir else (dot_git / part).unlink()
            (box.td / part).rename(dot_git / part)
        assert pair.same("git_show", dot_git, **show) == ("ok", ROOT_TEXT)
        if WINDOWS:
            junction(bare / "refs" / "junction", root / "wt")
            assert pair.bloody_tools.ask("git_show", bare, **show) == outside(bare, root)
    # A bare root itself may borrow from anywhere, also when a worktree of it is named.
    borrowing = box.td / "borrowing.git"
    box.git(box.td, "clone", "-q", "--bare", "--shared", str(other), str(borrowing))
    box.git(borrowing, "config", "include.path", "../outside.cfg")
    box.git(borrowing, "worktree", "add", "-q", "--detach", str(borrowing / "wt"))
    with Pair(box, "--repository", borrowing) as pair:
        for path in (borrowing, borrowing / "wt", borrowing / "worktrees" / "wt"):
            assert pair.same("git_show", path, **show) == ("ok", OTHER_TEXT), path


# --- git does not climb into a parent repository ---


def test_git_stays_in_the_named_folder(box: Box) -> None:
    outer = box.repo("outer folder", OTHER_TEXT)
    inner = box.repo("outer folder/inner folder")
    # bloody-tools-git accepts this HEAD and git does not, so git would go on to the repository above.
    (inner / ".git" / "HEAD").write_bytes(b"ref:\x0crefs/heads/main\n")
    assert box.git(inner, "show", "HEAD:f.txt") == OTHER_TEXT, "git no longer climbs: the test proves nothing"
    starts: list[tuple[list[Any], dict[str, str]]] = [
        ([], {}),
        ([], {"GIT_CEILING_DIRECTORIES": str(inner)}),
        ([], {"git_ceiling_directories": str(inner)}),
        (["--repository", outer], {"GIT_CEILING_DIRECTORIES": str(box.td)}),
        (["--repository", inner], {}),
    ]
    for argv, extra in starts:
        server = Server([str(BLOODY_TOOLS), *map(str, argv)], {**box.env, **extra})
        for name, path in spellings(inner).items():
            for tool, arguments in TOOLS.items() if name == "plain" else [("git_show", TOOLS["git_show"])]:
                kind, text = server.ask(tool, path, **arguments)
                assert kind == "tool_error" and "failed (exit" in text, (argv, name, tool, text)
        server.end()
        assert b"commit in outer" not in server.seen and OTHER_TEXT.strip().encode() not in server.seen
        assert b"not a git repository" in server.seen


def test_parent_that_cannot_be_listed(box: Box) -> None:
    # Git's list of folders to stay below has no way to name a path with the separator in it.
    root = box.repo("root", OTHER_TEXT)
    folder = root / f"a{os.pathsep}b"
    box.repo(f"root/a{os.pathsep}b")
    inner = box.repo(f"root/a{os.pathsep}b/inner")
    (inner / ".git" / "HEAD").write_bytes(b"ref:\x0crefs/heads/main\n")
    show = {"revision": "HEAD:f.txt"}
    server = Server([str(BLOODY_TOOLS), "--repository", str(root)], box.env)
    for tool, arguments in TOOLS.items():
        want = f"Repository path '{inner}' cannot be used with --repository: {LISTED}"
        assert server.ask(tool, inner, **arguments) == ("tool_error", want), tool
    # The folder with the separator has a parent that can be listed.
    assert server.ask("git_show", folder, **show) == ("ok", ROOT_TEXT)
    # An outside path keeps the one answer for outside paths.
    path = box.td / f"a{os.pathsep}b" / "x"
    assert server.ask("git_show", path, **show) == outside(path, root)
    server.end()
    # Without a limit git climbs here, as docs/git.md says.
    server = Server([str(BLOODY_TOOLS)], box.env)
    assert server.ask("git_show", inner, **show) == ("ok", ROOT_TEXT)
    server.end()


# --- Credentials in git's messages ---


class FailingHost(http.server.BaseHTTPRequestHandler):
    """Asks for a login under /401, fails elsewhere."""

    def do_GET(self) -> None:
        self.send_response(401 if "/401/" in self.path else 500)
        self.send_header("WWW-Authenticate", 'Basic realm="git"')
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, format: str, *args: object) -> None:
        pass


def test_errors_hide_credentials(box: Box) -> None:
    clone = box.partial_clone()
    config = clone / ".git" / "config"
    base = config.read_bytes()
    host = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FailingHost)
    threading.Thread(target=host.serve_forever, daemon=True).start()
    at = f"127.0.0.1:{host.server_address[1]}"
    s, url = SECRET, "remote.origin.url"
    ext = ("protocol.ext.allow", "always")

    # The same words as the official server, credential hidden.
    same: dict[str, tuple[str, list[tuple[str, str]]]] = {
        "user name": (f"'http://{HIDDEN}@{at}'", [(url, f"http://{s}@{at}/401/r.git")]),
        "password": ("requested URL returned error: 500", [(url, f"http://alice:{s}@{at}/r.git")]),
        "query": (f"http://{at}/r.git?{HIDDEN}", [(url, f"http://{at}/r.git?private_token={s}")]),
        "query, no name": (f"http://{at}/r.git?{HIDDEN}", [(url, f"http://{at}/r.git?{s}")]),
        "query, space": (f"http://{at}/r.git?{HIDDEN}", [(url, f"http://{at}/r.git?t=x {s}")]),
        "query, line separator": (f"http://{at}/r.git?{HIDDEN}", [(url, f"http://{at}/r.git?t=x\u2028{s}")]),
        "query, line break": (f"http://{HIDDEN}", [(url, f"http://{at}/r.git?t=x\n{s}")]),
        "fragment": (f"http://{at}/r.git#{HIDDEN}", [(url, f"http://{at}/r.git#{s}")]),
        "fragment, space": (f"http://{at}/r.git#{HIDDEN}", [(url, f"http://{at}/r.git#x {s}")]),
        "http::": (HIDDEN, [(url, f"http::{s}@{at}/r.git")]),
        "ssh": ("", [(url, f"ssh://alice:{s}@{at}/r.git")]),
        "unknown transport": ("", [(url, f"zz://{s}@{at}/r.git")]),
        "short address /": ("", [(url, f"http://{s}@{at}/401/r.git"), ("remote.other.url", "file::/")]),
        "short address http": ("", [(url, f"http://{s}@{at}/401/r.git"), ("remote.other.url", "file::http")]),
        "short address //": ("", [(url, f"http://{s}@{at}/401/r.git"), ("remote.other.url", "file:://")]),
        "longer address first": (
            f"url has no scheme: {HIDDEN}/\n",
            [(url, f"http::{at}/{s}"), ("remote.other.url", f"http::{at}")],
        ),
    }
    # git repeats these in pieces or in another form, so its message is left out. The official
    # server returns the credential in the ones marked True.
    withheld: dict[str, tuple[bool, list[tuple[str, str]]]] = {
        "http::, control character": (True, [(url, f"http::{s}\x01b@{at}/r.git")]),
        "http::, line break": (False, [(url, f"http::x\n{s}@{at}/r.git")]),
        "http::, very long": (True, [(url, f"http::{s}{'b' * 5000}@{at}/r.git")]),
        "http::, encoded": (False, [(url, f"http::%41{s}@{at}/r.git")]),
        "ext::, not allowed": (False, [(url, f"ext::sh -c 'x {s}'")]),
        "ext::, no such program": (True, [(url, f"ext::nosuch-{s} x"), ext]),
        "ext::, repeated by the program": (True, [(url, f"ext::git --{s} x"), ext]),
        "http::, quote": (False, [(url, f"http::{s}'q@{at}/r.git")]),
        "http::, exclamation mark": (False, [(url, f"http::{s}!q@{at}/r.git")]),
        "helper named by vcs": (True, [(url, f"{s}@{at}/r.git"), ("remote.origin.vcs", "http")]),
    }
    # Git also takes addresses from places other than a URL setting, and saves the first of these
    # itself. The official server returns the credential in all of them.
    gone: list[tuple[str, str | None]] = [("remote.origin", None)]
    named: dict[str, list[tuple[str, str | None]]] = {
        "name": [*gone, (f"remote.http::{s}@{at}/r.git.promisor", "true")],
        "name, rewritten": [*gone, (f"remote.al:{s}@{at}/r.git.promisor", "true"), ("url.http::.insteadOf", "al:")],
        "name in extensions.partialClone": [
            *gone, ("core.repositoryformatversion", "1"), ("extensions.partialClone", f"http::{s}@{at}/r.git")
        ],
    }
    old_files = {"remotes": f"URL: http::{s}@{at}/r.git\n", "branches": f"http::{s}@{at}/r.git\n"}
    with Pair(box) as pair:

        def ask(settings: Sequence[tuple[str, str | None]]) -> tuple[str, str]:
            config.write_bytes(base)
            for key, value in settings:
                box.git(clone, "config", *(["--remove-section", key] if value is None else [key, value]))
            (kb, b), (ko, o) = (x.ask("git_diff", clone, target="HEAD~1") for x in (pair.bloody_tools, pair.official))
            assert kb == ko == "tool_error", (settings, b, o)
            assert SECRET not in b, (settings, b)
            return b, o

        for name, (shown, settings) in same.items():
            b, o = ask(settings)
            start = "git diff failed (exit 128): "
            assert b.startswith(start) and shown in b, f"{name}: {b!r}"
            assert SECRET not in o and b[len(start) :].strip() in o, f"{name}:\n  bloody-tools    {b!r}\n  official {o!r}"
        for name, (leaks, settings) in withheld.items():
            b, o = ask(settings)
            assert b == f"git diff failed (exit 128); {IN_PIECES}", f"{name}: {b!r}"
            assert (SECRET in o) == leaks, f"{name}: official {o!r}"
        for name, places in named.items():
            b, o = ask(places)
            assert b.startswith("git diff failed (exit 128): ") and f"no scheme: {HIDDEN}/" in b, f"{name}: {b!r}"
            assert SECRET in o, f"{name}: official {o!r}"
        # Remotes in git's old files: nothing here reads those, so git's message is left out.
        for folder, text in old_files.items():
            at_folder = clone / ".git" / folder
            at_folder.mkdir(exist_ok=True)
            b, o = ask([(url, f"http://{at}/r.git")])
            assert IN_PIECES not in b, f"empty {folder}: {b!r}"
            (at_folder / "origin").write_text(text)
            b, o = ask([*gone, ("remote.origin.promisor", "true")])
            assert b == f"git diff failed (exit 128); {IN_PIECES}" and SECRET in o, f"{folder}:\n  {b!r}\n  {o!r}"
            (at_folder / "origin").unlink()
            at_folder.rmdir()
            at_folder.write_text("no folder")
            assert ask([(url, f"http://{at}/r.git")])[0] == f"git diff failed (exit 128); {IN_PIECES}", folder
            at_folder.unlink()
        # An address from a rewrite, hidden here with the part the remote's own URL adds.
        b, o = ask([(url, "alias:r.git"), (f"url.http::{s}@{at}/.insteadOf", "alias:")])
        assert f"no scheme: {HIDDEN}/" in b and f"no scheme: {HIDDEN}r.git/" in o and SECRET not in o, (b, o)
        # An address put together from two settings: hidden here, shown by the official server.
        b, o = ask([(url, f"al:{s}@{at}/r.git"), ("url.http::.insteadOf", "al:")])
        assert HIDDEN in b and SECRET in o, (b, o)

        # Bytes that are not UTF-8 do not stop the hiding.
        for start, path, want in ((b"http://", b"/401/r.git", f"http://{HIDDEN}@{at}"), (b"http::", b"/r.git", IN_PIECES)):
            value = start + b"\xff" + s.encode() + b"@" + at.encode() + path
            config.write_bytes(base.replace(b"url = ", b"url = " + value + b" ;"))
            kind, b = pair.bloody_tools.ask("git_diff", clone, target="HEAD~1")
            assert kind == "tool_error" and want in b, b
    host.shutdown()
    host.server_close()
    assert SECRET.encode() not in pair.bloody_tools.seen


def test_trace_switches(box: Box) -> None:
    # Git's trace writes the commands it runs, addresses included, in shell quotes.
    clone = box.partial_clone()
    switches = {"GIT_TRACE": "1", "GIT_TRACE2_EVENT": "1", "GIT_TRACE_CURL": "1", "GIT_CURL_VERBOSE": "1"}
    with Pair(box, **switches) as pair:
        for address, want in ((f"http::{SECRET}'q@127.0.0.1:1/r.git", IN_PIECES), ("http::x@127.0.0.1:1/r.git", HIDDEN)):
            box.git(clone, "config", "remote.origin.url", address)
            kind, text = pair.bloody_tools.ask("git_diff", clone, target="HEAD~1")
            assert kind == "tool_error" and want in text and "trace" not in text and "child_start" not in text, text
            kind, text = pair.official.ask("git_diff", clone, target="HEAD~1")
            assert "trace: " in text and (want == HIDDEN or SECRET in text), text
    assert SECRET.encode() not in pair.bloody_tools.seen


def test_error_text(box: Box) -> None:
    root = box.repo("root")
    config = root / ".git" / "config"
    base = config.read_bytes()
    server = Server([str(BLOODY_TOOLS)], box.env)

    def diff(target: str) -> str:
        kind, text = server.ask("git_diff", root, target=target)
        assert kind == "tool_error" and SECRET not in text, (target[:80], kind, text)
        return text

    # No remote is configured: that is no failure to read the remotes.
    start = "git diff failed (exit 128): fatal: "
    text = diff("nosuch")
    assert text.startswith(start) and "'nosuch'" in text, text
    # Hidden first, then cut: here the cut falls between the scheme and the `@`.
    for pad in range(1800, 2000, 20):
        text = diff(f"{'x' * pad} https://u:{SECRET}{'y' * 300}@host/r")
        assert len(text) <= 2000, len(text)
    text = diff("x" * 3000)
    assert len(text) == 2000, (len(text), text[:200])
    assert len(diff("\u00e9\U0001f600" * 700)) <= 2000
    # The answer to a refused argument repeats it, credential hidden.
    kind, text = server.ask("git_show", root, revision=f"-https://u:{SECRET}@host/r")
    assert kind == "tool_error" and f"https://{HIDDEN}@host/r" in text, text

    # The addresses cannot be read, or not all of them: nothing of git's message is shown.
    config.write_bytes(base + b'[remote "x"]\n\turl = http::tok@h\n[bro\n')
    assert diff("HEAD") == f"git diff failed (exit 128); {CANNOT_READ}"
    kind, text = server.ask("git_remote", root)
    assert kind == "tool_error" and text.endswith(CANNOT_READ), text
    config.write_bytes(base + b'[remote "x"]\n\turl = http::' + b"a" * (11 << 20) + SECRET.encode() + b"\n")
    assert diff("nosuch") == f"git diff failed (exit 128); {CANNOT_READ}"
    kind, text = server.ask("git_remote", root)
    assert kind == "tool_error" and len(text) < 300, text[:300]
    server.end()
    assert SECRET.encode() not in server.seen


# --- git_remote ---


def config_value(value: str) -> bytes:
    for plain, written in (("\\", "\\\\"), ('"', '\\"'), ("\n", "\\n"), ("\t", "\\t")):
        value = value.replace(plain, written)
    return f'"{value}"'.encode()


def random_url(rng: random.Random) -> str:
    parts = ["https", "http", "ssh", "file", "ext", "foo", "", ":", "::", "://", "//", "/", "@", "@", "?", "#", "&"]
    parts += ["=", "a", "tok", "9", "+", "-", ".", " ", "\t", "\u2028", "\u00a0", "\u3000", "\x1c", "\u00e9", "'", "%41"]
    parts += ["git", "host/r", "SSH", "https://", "ssh://", "https::", "u:p@h", "x=1"]
    return "".join(rng.choice(parts) for _ in range(rng.randint(1, 9)))


def test_remote_matches_official(box: Box) -> None:
    root = box.repo("root")
    with Pair(box, "--repository", root) as pair:
        assert pair.same("git_remote", root) == ("ok", "No remotes configured")

        s, config = SECRET, root / ".git" / "config"
        base = config.read_bytes()
        rng = random.Random(20261229)
        urls = [
            f"https://alice:{s}@example.test/r.git",
            f"https://alice:a\u2028{s}@example.test/r.git",
            f"https::https://alice:{s}@example.test/r.git",
            f"ext::sh -c 'git-upload-pack --token {s} %S'",
            f"9ext::sh -c '{s}'",
            f"::sh -c '{s}'",
            f"foo::ext::sh -c '{s}'",
            f"//user:{s}@example.test/r.git?t={s}",
            f"https://example.test/r.git?private_token={s}&&flag",
            f"https://example.test/r.git#{s}",
            f"https://u:p?{s}@example.test",
            f" https://bob:{s}@example.test/r.git",
            f"ext::ssh://git:{s}@example.test/r.git",
            f"https://alice:{s} (fetch)@example.test/r.git",
            f"https://alice:{s} (fetch) [x]@example.test/r.git",
            "git@example.test:org/r.git",
            "C:\\some where\\r.git",
        ]
        plain = len(urls)
        urls += [u for u in (random_url(rng) for _ in range(1500)) if u.strip()]
        text = base
        for n, url in enumerate(urls):
            text += b'[remote "r%d"]\n\turl = %s\n' % (n, config_value(url))
            if n % 5 == 0:
                text += b"\tpushurl = %s\n" % config_value(rng.choice(urls))
            if n % 7 == 0:
                text += b"\tpromisor = true\n\tpartialclonefilter = blob:none\n"
        # A name that starts like another and holds a tab, and a rewrite with a credential.
        text += b'[remote "c"]\n\turl = https://srv.example.test/a\n[remote "c\td"]\n\turl = https://srv.example.test/b\n'
        text += b'[url "https://alice:%s@srv.example.test/"]\n\tinsteadOf = https://srv.example.test/\n' % s.encode()
        config.write_bytes(text)
        kind, listing = pair.same("git_remote", root)
        assert kind == "ok" and listing.count("\n") > 2 * plain, listing[:200]
        assert f"c\td\thttps://{HIDDEN}@srv.example.test/b (fetch)" in listing
        assert f"r0\thttps://{HIDDEN}@example.test/r.git (fetch) [blob:none]" in listing

        # Hidden here, shown by the official server: a credential in a name, and the URL of a
        # remote whose helper is named by `vcs`.
        address = f"{s}@example.test/r.git"
        config.write_bytes(
            base
            + b'[remote "http::%s"]\n\turl = https://example.test/a\n' % address.encode()
            + b'[remote "a\thttps://u:%s@example.test"]\n\turl = https://example.test/b\n' % s.encode()
            + b'[remote "v"]\n\tvcs = http\n\turl = %s\n\tpushurl = x%s\n' % (address.encode(), address.encode())
            + b'[remote "w"]\n\turl = git@example.test:c.git\n'
        )
        kind, listing = pair.bloody_tools.ask("git_remote", root)
        assert kind == "ok" and sorted(listing.split("\n")) == [
            f"a\thttps://{HIDDEN}@example.test\thttps://example.test/b (fetch)",
            f"a\thttps://{HIDDEN}@example.test\thttps://example.test/b (push)",
            f"http::{HIDDEN}\thttps://example.test/a (fetch)",
            f"http::{HIDDEN}\thttps://example.test/a (push)",
            f"v\t{HIDDEN} (fetch)",
            f"v\t{HIDDEN} (push)",
            "w\tgit@example.test:c.git (fetch)",
            "w\tgit@example.test:c.git (push)",
        ], listing
        assert pair.official.ask("git_remote", root)[1].count(s) == 6

        # A URL with a line break could pass for two lines.
        for key in ("remote.o.url", "remote.o.pushurl", "url.https://x/.insteadOf", "url.https://x/.pushInsteadOf"):
            config.write_bytes(base)
            box.git(root, "config", "remote.o.url", "https://example.test/r.git")
            box.git(root, "config", key, f"https://alice:{s} (fetch)\nrest@example.test/r.git")
            assert pair.same("git_remote", root) == ("tool_error", NEWLINE_REFUSAL)
    assert SECRET.encode() not in pair.bloody_tools.seen


def test_random_texts_match_official(box: Box) -> None:
    # A refused revision comes back in the answer, through the same function as git's messages.
    rng = random.Random(4711)
    texts = [" ".join(random_url(rng) for _ in range(rng.randint(1, 4))) for _ in range(4000)]
    script = (
        "import json, sys\nfrom mcp_server_git.server import redact_urls_in\n"
        "print(json.dumps([redact_urls_in(t) for t in json.load(sys.stdin)]))"
    )
    messages = [f"Invalid revision: '-{t}' - cannot start with '-'" for t in texts]
    res = subprocess.run(
        [OFFICIAL, "-X", "utf8", "-c", script], input=json.dumps(messages).encode(), env=box.env, capture_output=True, check=True
    )
    root = box.repo("root")
    server = Server([str(BLOODY_TOOLS)], box.env)
    hidden = 0
    for text, want in zip(texts, json.loads(res.stdout), strict=True):
        got = server.ask("git_show", root, revision=f"-{text}")
        assert got == ("tool_error", want), f"{text!r}:\n  bloody-tools    {got!r}\n  official {want!r}"
        hidden += HIDDEN in want
    server.end()
    assert hidden > 500, hidden


TESTS: dict[str, Callable[[Box], None]] = {
    name.removeprefix("test_"): fn for name, fn in list(globals().items()) if name.startswith("test_")
}


def official_python() -> str:
    """The Python with the reference server, or an end of the run."""
    path = os.environ.get("OFFICIAL_GIT_PYTHON", "")
    if not Path(path).is_file():
        sys.exit("SAFETY cannot run: set OFFICIAL_GIT_PYTHON to the Python that has mcp-server-git " + OFFICIAL_VERSION)
    code = "from importlib.metadata import version; print(version('mcp-server-git'))"
    found = subprocess.run([path, "-c", code], capture_output=True, text=True).stdout.strip()
    if found != OFFICIAL_VERSION:
        sys.exit(f"SAFETY cannot run: mcp-server-git {OFFICIAL_VERSION} is needed, found {found or 'none'}")
    return path


def run_one(name: str) -> str | None:
    start = time.monotonic()
    try:
        with tempfile.TemporaryDirectory(prefix="bgs_", ignore_cleanup_errors=True) as tmp:
            TESTS[name](Box(Path(tmp).resolve()))
    except Exception as e:
        where = traceback.extract_tb(e.__traceback__)
        line = next((f.lineno for f in reversed(where) if f.filename == __file__), 0)
        return f"SAFETY FAIL {name} (line {line}): {type(e).__name__}: {str(e)[:900]}"
    print(f"SAFETY PASS {name} ({time.monotonic() - start:.1f}s)", flush=True)
    return None


def main() -> int:
    start = time.monotonic()
    names = sys.argv[1:] or list(TESTS)
    with ThreadPoolExecutor(2) as pool:
        failures = [f for f in pool.map(run_one, names) if f]
    for failure in failures:
        print(failure)
    for gap in dict.fromkeys(NOT_RUN):
        print(f"SAFETY NOT RUN: {gap}")
    print(f"SAFETY summary: passed={len(names) - len(failures)}/{len(names)} elapsed={time.monotonic() - start:.1f}s")
    return 1 if failures else 0


if __name__ == "__main__":
    OFFICIAL = official_python()
    BLOODY_TOOLS = resolve_bloody_tools_git()
    sys.exit(main())
