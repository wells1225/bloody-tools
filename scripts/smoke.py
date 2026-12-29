"""Test the README install commands with a local release and disposable settings."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from functools import partial
import hashlib
from http.server import HTTPServer, SimpleHTTPRequestHandler
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import tomllib

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
WINDOWS = os.name == "nt"
UTF8 = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); "
LATEST = "https://github.com/wells1225/brisk/releases/latest/download"
LINES = {
    "install.ps1": f"irm {LATEST}/install.ps1 | iex",
    "install.sh": f"curl -fsSL {LATEST}/install.sh | sh",
}


def run(args, cwd, env, stdin="", expected=0):
    result = subprocess.run(
        args, cwd=cwd, env=env, input=stdin, capture_output=True, timeout=60,
        encoding="utf-8", errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW if WINDOWS else 0,
        start_new_session=not WINDOWS,
    )
    if result.returncode != expected:
        raise RuntimeError(f"{args[0]} exited {result.returncode}: {result.stderr[:500]} {result.stdout[:300]}")
    return result


class Release(SimpleHTTPRequestHandler):
    extensions_map = {".ps1": "application/octet-stream"}

    def log_message(self, *args):
        pass


@contextmanager
def serve(archive, web):
    readme = (ROOT / "README.md").read_text(encoding="utf-8").splitlines()
    sums = archive.with_name("SHA256SUMS")
    checksums = sums.read_text(encoding="ascii").splitlines()
    web.mkdir()
    with HTTPServer(("127.0.0.1", 0), partial(Release, directory=web)) as server:
        url = f"http://127.0.0.1:{server.server_port}"
        for name, line in LINES.items():
            assert readme.count(line) == 1, f"README must contain exactly one line: {line}"
            script = archive.with_name(name).read_bytes()
            assert f"{hashlib.sha256(script).hexdigest()}  {name}" in checksums
            source = b"https://github.com/wells1225/brisk/releases/download/v$version"
            assert script.count(source) == 1
            (web / name).write_bytes(script.replace(source, url.encode()))
        shutil.copyfile(sums, web / sums.name)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield LINES["install.ps1" if WINDOWS else "install.sh"].replace(LATEST, url)
        finally:
            server.shutdown()
            thread.join()


def terminal_install(line, work, env):
    import errno
    import pty
    import select
    import signal
    import time

    # Give the shell a controlling terminal even when the test runs in CI.
    attach = ("import fcntl, os, sys, termios; fcntl.ioctl(0, termios.TIOCSCTTY, 0); "
              "os.execlp('sh', 'sh', '-c', sys.argv[1])")
    master, slave = pty.openpty()
    output = bytearray()
    try:
        with subprocess.Popen([sys.executable, "-c", attach, line], cwd=work, env=env,
                              stdin=slave, stdout=slave, stderr=slave, start_new_session=True) as proc:
            os.close(slave)
            deadline = time.monotonic() + 60
            try:
                while select.select([master], [], [], max(0, deadline - time.monotonic()))[0]:
                    try:
                        data = os.read(master, 4096)
                    except OSError as exc:
                        if exc.errno != errno.EIO:
                            raise
                        break
                    if not data:
                        break
                    output.extend(data)
                    if output.endswith((b"[y/N] ", b"skip: ")):
                        os.write(master, b"\n")
                assert proc.wait(timeout=max(0, deadline - time.monotonic())) == 0, output
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
    finally:
        os.close(master)
    assert b"Allow your agent to use Blood Browser?" in output, output
    return output.decode().replace("\r\n", "\n")


def commands(output):
    assert "works without other servers" in output and "file not found" not in output, output
    assert "mcpServers" not in output and "[mcp_servers" not in output and "--json" in output
    lines = output.splitlines()
    result = {}
    for client, label in (("claude", "Claude Code"), ("codex", "Codex")):
        command = lines[lines.index(label) + 1]
        assert command.startswith((f"{client} mcp add ", f"{client}.cmd mcp add ")), command
        result[client] = command
    return result


def install(archive, shell, work, env):
    home = Path(env["HOME"])
    exe = home / (f"Brisk/{VERSION}/brisk.exe" if WINDOWS else f".local/share/brisk/{VERSION}/brisk")
    web = home / "release"
    with serve(archive, web) as line:
        print(shell[0], line, flush=True)

        def fail(message, environment=env):
            cmd = line
            if WINDOWS:
                cmd = UTF8 + line + "; 'still here'"
            result = run([*shell, cmd], work, environment, expected=0 if WINDOWS else 1)
            assert result.stdout.strip() == ("still here" if WINDOWS else ""), result
            assert len(result.stderr.splitlines()) == 1 and message in result.stderr, result

        if WINDOWS:
            fail("Windows x64", dict(env, PROCESSOR_ARCHITECTURE="ARM64", PROCESSOR_ARCHITEW6432=""))
        else:
            script = (web / "install.sh").read_text(encoding="utf-8")
            run(["sh"], work, env, script.rsplit("\ninstall_brisk ", 1)[0])
            assert not exe.parent.exists()
        fail("download")
        (web / archive.name).write_bytes(b"wrong archive")
        fail("SHA-256")
        assert not exe.parent.exists()
        shutil.copyfile(archive, web / archive.name)
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(lambda _: run([*shell, line], work, env), range(2)))
        assert exe.is_file() and not (exe.parent / VERSION).exists()
        assert sum(f"Installed Brisk {VERSION}" in r.stdout for r in results) == 1, results
        output = next(r.stdout for r in results if "Installed Brisk" in r.stdout)
        print(output, flush=True)
        expected = commands(output)
        for result in results:
            assert not result.stderr and commands(result.stdout) == expected, result
        if WINDOWS:
            probe = ("$before = (Get-Variable).Name; "
                     "$prefs = @($ProgressPreference, $ErrorActionPreference); " + line +
                     "; if ($prefs[0] -ne $ProgressPreference -or $prefs[1] -ne $ErrorActionPreference "
                     "-or (Get-Variable | Where-Object { $_.Name -notin $before + @('before','prefs','LASTEXITCODE') }) "
                     "-or (Test-Path Function:Test-Bundle)) { throw 'installer leaked state' }")
            again = run([*shell, probe], work, env).stdout
        else:
            assert "[y/N]" not in output
            again = terminal_install(line, work, env)
        assert "already installed" in again and commands(again) == expected, again
        missing = exe.parent / "blood" / ("bcsv.exe" if WINDOWS else "bcsv")
        saved = home / missing.name
        missing.rename(saved)
        fail(str(exe.parent))
        assert exe.is_file() and not missing.exists()
        saved.rename(missing)
        # Use a failing stand-in to reach the retry command, then paste it with Brisk restored.
        original = home / exe.name
        exe.rename(original)
        shutil.copy(missing, exe)
        failure = run([*shell, line], work, env).stdout
        assert "Brisk is installed" in failure, failure
        original.replace(exe)
        retry = failure.splitlines()[-1]
        assert commands(run([*shell, retry], work, env).stdout) == expected
        print("OK  404, checksum, concurrent install, rerun, incomplete folder and setup retry")
    return exe, expected


def check_mcp(entry, project, env, browser):
    requests = [
        ("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": {"name": "smoke", "version": "1"}}),
        ("notifications/initialized", {}),
        ("tools/list", {}),
        ("tools/call", {"name": "brisk_csv", "arguments": {"path": "data.csv", "action": "rows"}}),
    ]
    frames = []
    for index, (method, params) in enumerate(requests):
        frame = {"jsonrpc": "2.0", "method": method, "params": params}
        if not method.startswith("notifications/"):
            frame["id"] = index
        frames.append(json.dumps(frame) + "\n")
    result = run([entry["command"], *entry["args"]], project, env, "".join(frames)).stdout
    hello, listing, call = map(json.loads, result.splitlines())
    assert hello["result"]["serverInfo"]["version"] == VERSION
    names = {tool["name"] for tool in listing["result"]["tools"]}
    assert {"brisk_csv", "brisk_toml", "brisk_sort", "brisk_array"} <= names
    assert ("brisk_browse" in names) == browser, names
    reply = json.loads(call["result"]["content"][0]["text"])
    assert reply["ok"] and reply["data"] == [{"project": "second"}], reply


def connect(client, exe, first, second, env, browser, shell, command):
    client_home = Path(env["HOME"]) / f"{client}-{browser}"
    client_home.mkdir()
    env = dict(env, CLAUDE_CONFIG_DIR=str(client_home), CODEX_HOME=str(client_home))
    run([*shell, command], first, env)
    if client == "claude":
        config = json.loads((client_home / ".claude.json").read_text(encoding="utf-8"))
        entry = config["mcpServers"]["brisk"]
    else:
        config = tomllib.loads((client_home / "config.toml").read_text(encoding="utf-8"))
        entry = config["mcp_servers"]["brisk"]
    assert Path(entry["command"]).samefile(exe)
    assert not entry.get("cwd") and "--root" not in entry["args"]
    check_mcp(entry, second, env, browser)
    print(f"OK  {client} saved command, second project via MCP, browser {'on' if browser else 'off'}")


def check_exit(exe, env, shell):
    if WINDOWS:
        command = ("Get-Process -Name brisk,bcsv,btoml,bsort,bjq,blood-browser "
                   "-ErrorAction SilentlyContinue | ForEach-Object { $_.Path }; exit 0")
        processes = run([*shell, UTF8 + command], exe.parent, env).stdout
    else:
        processes = run(["ps", "-axww", "-o", "command="], exe.parent, env).stdout
    assert not any(s.strip().startswith(str(exe.parent)) for s in processes.splitlines())
    print("OK  no packaged process remains")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--client", choices=["claude", "codex", "both"])
    args = parser.parse_args()
    if not __debug__:
        parser.error("Run without -O to enable checks")
    archive = args.archive.resolve(strict=True)
    clients = [c for c in ("claude", "codex") if shutil.which(c)]
    if args.client:
        requested = ["claude", "codex"] if args.client == "both" else [args.client]
        clients = [c for c in clients if c in requested]
    if not clients:
        print("SKIP  client registration (no requested Claude Code or Codex on PATH)")
    shells = [["sh", "-c"]]
    if WINDOWS:
        shells = [[ps, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Restricted", "-Command"]
                  for ps in ("powershell.exe", "pwsh.exe") if shutil.which(ps)]
        assert shells and shells[0][0] == "powershell.exe"
    for shell in shells:
        smoke(archive, clients, shell)


def smoke(archive, clients, shell):
    with tempfile.TemporaryDirectory(prefix="brisk-") as tmp:
        base = Path(tmp).resolve()
        home = base / "Ada's $home \u2019"
        first, second = base / "first", base / "second"
        for folder in (home, first, second):
            folder.mkdir()
        keep = {"PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "COMSPEC", "OS",
                "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432", "LANG", "LC_ALL"}
        env = {k: v for k, v in os.environ.items() if k.upper() in keep}
        for name in ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "XDG_CONFIG_HOME",
                     "XDG_DATA_HOME", "XDG_CACHE_HOME", "TMP", "TEMP", "TMPDIR"):
            env[name] = str(home)
        env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"] = "1"
        env.update(CLAUDE_CONFIG_DIR=str(home / "claude"), CODEX_HOME=str(home / "codex"))
        exe, printed = install(archive, shell, first, env)
        welcome = run([exe], first, env).stdout
        print(welcome)
        lines = welcome.splitlines()
        assert len(lines) <= 7
        for action in ("ls", "setup", "help"):
            command, = [s for s in lines if s.endswith(" " + action)]
            result = run([*shell, command], first, env)
            assert not result.stderr, result
            if action == "setup":
                assert commands(result.stdout) == printed
            if action == "help":
                assert "Usage:" in result.stdout
        (first / "data.csv").write_text("project\nfirst\n", encoding="utf-8")
        (second / "data.csv").write_text("project\nsecond\n", encoding="utf-8")
        assert json.loads(run([exe, "csv", "data.csv"], first, env).stdout) == {"columns": 1, "rows": 1}
        request = json.dumps({"tool": "browse", "args": {"html": "<h1>off</h1>"}}) + "\n"
        for mode in ("call", "rpc"):
            result = run([exe, mode], first, env, request, expected=2 if mode == "call" else 0)
            assert json.loads(result.stdout)["error"]["code"] == "denied"
        print("OK  welcome, bundled CSV and browser denied in call and rpc")
        for browser in (False, True):
            setup = [exe, "setup", *(["--allow-browser"] if browser else [])]
            output = run(setup, first, env).stdout
            for name in ("CLAUDE_CONFIG_DIR", "CODEX_HOME"):
                assert not Path(env[name]).exists()
            shown = commands(output)
            if not browser:
                assert shown == printed
            entries = json.loads(run([*setup, "--json"], first, env).stdout)["standalone"]
            check_mcp(entries["claude"]["mcpServers"]["brisk"], second, env, browser)
            with ThreadPoolExecutor(max_workers=2) as pool:
                jobs = [pool.submit(connect, client, exe, first, second, env, browser, shell, shown[client])
                        for client in clients]
                for job in jobs:
                    job.result()
        check_exit(exe, env, shell)


if __name__ == "__main__":
    main()
