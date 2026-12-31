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
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
WINDOWS = os.name == "nt"
UTF8 = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); "
LATEST = "https://github.com/wells1225/bloody-tools/releases/latest/download"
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
            source = b"https://github.com/wells1225/bloody-tools/releases/download/v$version"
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


def terminal_setup(line, work, env, answers):
    import errno
    import pty
    import select
    import signal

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
                        assert answers, output
                        os.write(master, answers.pop(0) + b"\n")
                assert proc.wait(timeout=max(0, deadline - time.monotonic())) == 0, output
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
    finally:
        os.close(master)
    assert not answers, output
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


def upgrade(line, shell, work, env, exe):
    home = Path(env["HOME"])
    old = home / ("Brisk" if WINDOWS else "brisk")
    new = home / ("Bloody Tools" if WINDOWS else "bloody-tools")
    legacy = home / ("Brisk" if WINDOWS else ".local/share/brisk") / "0.7.0"
    old.mkdir(exist_ok=True)
    memory = home / "brisk-memory/memory.jsonl"
    memory.parent.mkdir()
    memory.write_bytes(b'{"type":"entity","name":"Ada","entityType":"person","observations":[]}\n')
    catalog = old / "catalog-1.json"
    manifest = old / "manifest-1.json"
    calls = {
        "memory": ("read_graph", {}),
        "thinking": ("sequentialthinking", {"thought": "test", "nextThoughtNeeded": False,
                                            "thoughtNumber": 1, "totalThoughts": 1}),
        "time": ("get_current_time", {"timezone": "UTC"}),
    }
    servers = {}
    for name, (tool, _) in calls.items():
        program = "bloody-tools-" + name
        servers[name] = {"server_name": program, "command": str(exe.parent / "blood" / (program + exe.suffix)),
                         "allow": [tool], "args": ["--file", str(memory)] if name == "memory" else []}
    manifest.write_text(json.dumps({"version": 1, "servers": servers}), encoding="utf-8")
    run([exe, "index", manifest, catalog], work, env)
    for path in (manifest, catalog):
        data = json.loads(path.read_bytes())
        for name, server in data["servers"].items():
            server["server_name"] = "brisk-" + name
            server["command"] = str(legacy / "blood" / ("brisk-" + name + exe.suffix))
        path.write_text(json.dumps(data), encoding="utf-8")
    claude = home / "upgrade-claude/.claude.json"
    codex = home / "upgrade-codex/config.toml"
    claude.parent.mkdir()
    codex.parent.mkdir()
    settings = json.dumps({"mcpServers": {"brisk": {
        "command": str(legacy / ("brisk" + exe.suffix)), "args": ["--catalog", str(catalog), "mcp"]}}})
    config = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n"
    claude.write_bytes(settings.encode())
    codex.write_bytes(config.encode())
    env = dict(env, CLAUDE_CONFIG_DIR=str(claude.parent), CODEX_HOME=str(codex.parent))
    result = run([*shell, line], work, env)
    assert not result.stderr and "switch --undo" in result.stdout, result
    assert "brisk" not in result.stdout.lower(), result
    entry = json.loads(claude.read_bytes())["mcpServers"]["bloody-tools"]
    assert Path(entry["command"]) == exe and Path(entry["args"][1]) == new / catalog.name
    assert Path(tomllib.loads(codex.read_text())["mcp_servers"]["bloody-tools"]["command"]) == exe
    for path in (manifest, catalog):
        migrated = json.loads((new / path.name).read_bytes())["servers"]
        for name, original in servers.items():
            assert migrated[name]["server_name"] == original["server_name"]
            assert Path(migrated[name]["command"]) == Path(original["command"])
    notes = migrated["memory"]
    assert Path(notes["command"]) == exe.parent / "blood" / ("bloody-tools-memory" + exe.suffix)
    assert Path(notes["args"][1]) == home / "bloody-tools-memory/memory.jsonl"
    assert Path(notes["args"][1]).read_bytes() == memory.read_bytes()
    for name, (tool, args) in calls.items():
        output = run([exe, "--catalog", new / catalog.name, "--json", name + "__" + tool,
                      json.dumps(args)], work, env).stdout
        assert json.loads(output)["ok"] and (name != "memory" or "Ada" in output)
    run([exe, "switch", "--undo"], work, env)
    assert claude.read_bytes() == settings.encode() and codex.read_bytes() == config.encode()
    print("OK  previous client entries, live Memory, Thinking, Time and exact undo")


def install(archive, shell, work, env):
    home = Path(env["HOME"])
    exe = home / (f"Bloody Tools/{VERSION}/bloody-tools.exe" if WINDOWS else f".local/share/bloody-tools/{VERSION}/bloody-tools")
    previous = exe.parent.parent / "0.5.0"
    previous.mkdir(parents=True)
    (previous / exe.name).write_bytes(b"previous release")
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
            run(["sh"], work, env, script.rsplit("\ninstall_bloody_tools ", 1)[0])
            assert not exe.parent.exists()
        fail("download")
        (web / archive.name).write_bytes(b"wrong archive")
        fail("SHA-256")
        assert not exe.parent.exists()
        shutil.copyfile(archive, web / archive.name)
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(lambda _: run([*shell, line], work, env), range(2)))
        assert exe.is_file() and not (exe.parent / VERSION).exists()
        assert sum(f"Installed Bloody Tools {VERSION}" in r.stdout for r in results) == 1, results
        output = next(r.stdout for r in results if "Installed Bloody Tools" in r.stdout)
        print(output, flush=True)
        assert "brisk" not in (output + str(exe)).lower()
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
            again = terminal_setup(line, work, env, [b"", b""])
            assert "Which servers should Bloody Tools handle?" in again, again
        assert "already installed" in again and commands(again) == expected, again
        for name in ("bcsv", "bfzf", "bloody-tools-yaml", "bloody-tools-markdown"):
            missing = exe.parent / "blood" / (name + exe.suffix)
            saved = home / missing.name
            missing.rename(saved)
            fail(str(exe.parent))
            assert exe.is_file() and not missing.exists()
            saved.rename(missing)
        # Use a failing stand-in to reach the retry command, then paste it with Bloody Tools restored.
        original = home / exe.name
        exe.rename(original)
        shutil.copy(exe.parent / "blood" / ("bcsv" + exe.suffix), exe)
        failure = run([*shell, line], work, env, expected=0 if WINDOWS else 1).stdout
        assert "Bloody Tools is installed" in failure and "rerun the installer" in failure, failure
        original.replace(exe)
        assert commands(run([*shell, line], work, env).stdout) == expected
        upgrade(line, shell, work, env, exe)
        assert list(previous.iterdir()) == [previous / exe.name]
        assert (previous / exe.name).read_bytes() == b"previous release"
        print("OK  404, checksum, concurrent install, rerun, incomplete folder, installer retry and previous release")
    return exe, expected


HELLO = {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "1"}}


def check_mcp(entry, project, env, browser):
    calls = [
        ("bloody_tools_csv", {"path": "data.csv", "action": "rows"}),
        ("bloody_tools_csv", {"path": "data.csv", "action": "filter", "column": "project", "op": "==", "value": "second"}),
        ("bloody_tools_csv", {"path": "data.csv", "action": "slice", "start": 0, "len": 1}),
        ("bloody_tools_fuzzy", {"query": "srvcyml", "glob": "*.yaml"}),
        ("bloody_tools_yaml", {"path": "service.yaml", "pointer": "/server/port"}),
        ("bloody_tools_markdown", {"path": "guide.md"}),
        ("bloody_tools_markdown", {"path": "guide.md", "action": "section", "heading": "Setup"}),
    ]
    requests = [
        ("initialize", HELLO),
        ("notifications/initialized", {}),
        ("tools/list", {}),
        *(("tools/call", {"name": name, "arguments": args}) for name, args in calls),
    ]
    frames = []
    for index, (method, params) in enumerate(requests):
        frame = {"jsonrpc": "2.0", "method": method, "params": params}
        if not method.startswith("notifications/"):
            frame["id"] = index
        frames.append(json.dumps(frame) + "\n")
    result = run([entry["command"], *entry["args"]], project, env, "".join(frames)).stdout
    hello, listing, *replies = map(json.loads, result.splitlines())
    assert hello["result"]["serverInfo"]["version"] == VERSION
    names = {tool["name"] for tool in listing["result"]["tools"]}
    assert {"bloody_tools_toml", "bloody_tools_sort", "bloody_tools_array", *(name for name, _ in calls)} <= names
    assert ("bloody_tools_browse" in names) == browser, names
    results = [json.loads(r["result"]["content"][0]["text"]) for r in replies]
    assert all(r["ok"] for r in results), results
    rows, filtered, sliced, paths, port, outline, section = [r["data"] for r in results]
    assert rows == [{"project": "second"}]
    assert filtered == sliced == "project\nsecond\n"
    assert paths == ["service.yaml"]
    assert port == 8080
    assert [row["title"] for row in outline] == ["Guide", "Setup", "Run"]
    assert section["text"] == "## Setup\nRead the config.\n"


def connect(client, exe, first, second, env, browser, shell, command):
    client_home = Path(env["HOME"]) / f"{client}-{browser}"
    client_home.mkdir()
    env = dict(env, CLAUDE_CONFIG_DIR=str(client_home), CODEX_HOME=str(client_home))
    run([*shell, command], first, env)
    entry = registrations(client, client_home)["bloody-tools"]
    assert Path(entry["command"]).samefile(exe)
    assert not entry.get("cwd") and "--root" not in entry["args"]
    check_mcp(entry, second, env, browser)
    print(f"OK  {client} saved command, second project via MCP, browser {'on' if browser else 'off'}")


def peer():
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        method = request["method"]
        if method == "initialize":
            result = {"protocolVersion": request["params"]["protocolVersion"], "capabilities": {"tools": {}},
                      "serverInfo": {"name": "offline", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [{"name": "project", "description": "Report the project and process ID",
                                 "inputSchema": {"type": "object"}}]}
        else:
            assert method == "tools/call" and request["params"]["name"] == "project"
            assert os.environ.get("DEMO_API_KEY") == "synthetic-value"
            result = {"content": [{"type": "text", "text": f"{Path.cwd().name} {os.getpid()}"}]}
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def wait_for_idle(pid):
    if WINDOWS:
        import _winapi
        handle = _winapi.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        try:
            assert _winapi.WaitForSingleObject(handle, 0) == _winapi.WAIT_TIMEOUT
            assert _winapi.WaitForSingleObject(handle, 12000) == _winapi.WAIT_OBJECT_0
        finally:
            _winapi.CloseHandle(handle)
    else:
        os.kill(pid, 0)
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            time.sleep(0.1)
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
        raise AssertionError("Server still running after idle timeout")


def check_idle(entry, second, env):
    with subprocess.Popen([entry["command"], *entry["args"]], cwd=second, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8",
                          creationflags=subprocess.CREATE_NO_WINDOW if WINDOWS else 0) as proc:
        timeout = threading.Timer(30, proc.kill)
        timeout.start()
        try:
            def request(method, params, number=None):
                frame = {"jsonrpc": "2.0", "method": method, "params": params}
                if number is not None:
                    frame["id"] = number
                print(json.dumps(frame), file=proc.stdin, flush=True)
                if number is not None:
                    reply = json.loads(proc.stdout.readline())
                    assert reply["id"] == number, reply
                    return reply["result"]

            request("initialize", HELLO, 1)
            request("notifications/initialized", {})
            call = request("tools/call", {"name": "offline__project", "arguments": {}}, 2)
            project, pid = call["content"][0]["text"].split()
            assert project == second.name, call
            wait_for_idle(int(pid))
            assert any(t["name"] == "offline__project" for t in request("tools/list", {}, 3)["tools"])
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0
        finally:
            timeout.cancel()
            if proc.poll() is None:
                proc.kill()


def move_server(client, exe, first, second, env, shell):
    home = Path(env["HOME"]) / f"move-{client}"
    home.mkdir()
    env = dict(env, CLAUDE_CONFIG_DIR=str(home), CODEX_HOME=str(home))
    fixture = {"command": sys.executable, "args": ["-X", "utf8", "-I", "-S", str(Path(__file__).resolve()), "--peer"]}
    if client != "codex":
        config = home / ".claude.json"
        fixture["env"] = {"DEMO_API_KEY": "synthetic-value"}
        config.write_text(json.dumps({"mcpServers": {"offline": fixture}}), encoding="utf-8")
    else:
        config = home / "config.toml"
        config.write_text("[mcp_servers.offline]\n" + "".join(
            f"{k} = {json.dumps(v, ensure_ascii=False)}\n" for k, v in fixture.items())
            + 'env = { DEMO_API_KEY = "synthetic-value" }\n', encoding="utf-8")

    setup = [exe, "setup", "--pick", "offline=project", "--out", home / "catalogs"]
    for replacing in (False, True):
        if not WINDOWS and not replacing:
            output = terminal_setup(shlex.join(map(str, [exe, "setup", "--out", home / "catalogs"])),
                                    first, env, [b"1", b"1", b"", b"y"])
            assert "Which servers" in output and "Which tools" in output, output
        else:
            output = run(setup, first, env).stdout
        assert "offline__project" in output and "launch itself" not in output, output
        if client is None:
            print("OK  terminal server and tool selection")
            return
        lines = output.splitlines()
        start = lines.index("Claude Code" if client == "claude" else "Codex") + 1
        if replacing:
            assert "replaces the current catalog (1 server)" in output
            assert " mcp remove " in lines[start] and lines[start].endswith(" bloody-tools")
            run([*shell, lines[start]], first, env)
            assert "bloody-tools" not in registrations(client, home)
            start += 1
        assert "synthetic-value" not in output
        assert " mcp add " in lines[start] and "DEMO_API_KEY=REPLACE_ME" in lines[start]
        run([*shell, lines[start].replace("REPLACE_ME", "synthetic-value")], first, env)
        servers = registrations(client, home)
        assert "offline" in servers
        entry = servers["bloody-tools"]
        assert Path(entry["command"]).samefile(exe)
        assert entry["env"]["DEMO_API_KEY"] == "synthetic-value"
        if not replacing:
            check_idle(entry, second, {**env, **entry["env"]})
            original = entry["args"]
        else:
            assert original != entry["args"]
            remove, = [line for line in lines if " mcp remove " in line and line.endswith(" offline")]
            run([*shell, remove], first, env)
            assert set(registrations(client, home)) == {"bloody-tools"}
    print(f"OK  {client} picked tool in second project, idle exit, live Bloody Tools, replacement and removal")


def registrations(client, home):
    if client == "claude":
        return json.loads((home / ".claude.json").read_text(encoding="utf-8"))["mcpServers"]
    return tomllib.loads((home / "config.toml").read_text(encoding="utf-8"))["mcp_servers"]


def check_exit(exe, env, shell):
    if WINDOWS:
        command = ("Get-Process -Name bloody-tools,bcsv,btoml,bsort,bjq,bfzf,bloody-tools-yaml,bloody-tools-markdown,blood-browser "
                   "-ErrorAction SilentlyContinue | ForEach-Object { $_.Path }; exit 0")
        processes = run([*shell, UTF8 + command], exe.parent, env).stdout
    else:
        processes = run(["ps", "-axww", "-o", "command="], exe.parent, env).stdout
    assert not any(s.strip().startswith(str(exe.parent)) for s in processes.splitlines())
    print("OK  no packaged process remains")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--client", choices=["claude", "codex", "both"])
    trust = parser.add_mutually_exclusive_group()
    trust.add_argument("--expect-signed", metavar="CERT_SHA1",
                       help="Verify the publisher, timestamp and native trust before installation")
    trust.add_argument("--allow-unsigned-windows", action="store_true",
                       help="Check Windows package hashes and source installers without Authenticode")
    parser.add_argument("--receipt", type=Path,
                        help="Write a new private assembly receipt after all native checks pass")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Run without -O to enable checks")
    archive = args.archive.resolve(strict=True)
    if args.expect_signed is not None or args.receipt or args.allow_unsigned_windows:
        if __package__:
            from . import assemble_release as release
        else:
            import assemble_release as release

        if args.receipt and (args.receipt.exists() or args.receipt.is_symlink()):
            parser.error("Choose a new receipt path")
        try:
            proof = release.check_native(archive, args.expect_signed,
                                         allow_unsigned_windows=args.allow_unsigned_windows)
        except (OSError, ValueError, RuntimeError, tarfile.TarError, zipfile.BadZipFile) as exc:
            parser.error(str(exc))
        print(f"OK  verified {proof['verification']} for {archive.name}")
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
    if args.receipt:
        try:
            if release.checked_manifest(archive.parent, proof["platform"]) != proof["manifest_sha256"]:
                parser.error("Release changed during the smoke test")
            with args.receipt.open("x", encoding="utf-8") as stream:
                json.dump(proof, stream, indent=2)
                stream.write("\n")
        except (OSError, ValueError) as exc:
            parser.error(str(exc))


def smoke(archive, clients, shell):
    with tempfile.TemporaryDirectory(prefix="bloody-tools-") as tmp:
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
        (second / "service.yaml").write_text("server:\n  port: 8080\n", encoding="utf-8")
        (second / "guide.md").write_bytes(b"# Guide\n## Setup\nRead the config.\n## Run\n")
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
            check_mcp(entries["claude"]["mcpServers"]["bloody-tools"], second, env, browser)
            with ThreadPoolExecutor(max_workers=2) as pool:
                jobs = [pool.submit(connect, client, exe, first, second, env, browser, shell, shown[client])
                        for client in clients]
                for job in jobs:
                    job.result()
        if not clients and not WINDOWS:
            move_server(None, exe, first, second, env, shell)
        with ThreadPoolExecutor(max_workers=2) as pool:
            jobs = [pool.submit(move_server, client, exe, first, second, env, shell) for client in clients]
            for job in jobs:
                job.result()
        check_exit(exe, env, shell)


if __name__ == "__main__":
    if sys.argv[1:] == ["--peer"]:
        peer()
    else:
        main()
