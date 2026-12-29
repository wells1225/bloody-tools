"""Test a local Brisk release with a real client CLI and disposable settings."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = os.name == "nt"
SHELL = ["powershell.exe", "-NoProfile", "-NonInteractive"] if WINDOWS else ["sh"]


def run(args, cwd, env, stdin="", expected=0):
    result = subprocess.run(
        args, cwd=cwd, env=env, input=stdin, capture_output=True, timeout=60,
        encoding="utf-8", errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW if WINDOWS else 0,
    )
    if result.returncode != expected:
        raise RuntimeError(f"{args[0]} exited {result.returncode}: {result.stderr[:500]}")
    return result


def install(archive, work, env):
    if WINDOWS:
        installer = [*SHELL, "-File", ROOT / "install.ps1", "-Source"]
        exe = Path(env["LOCALAPPDATA"]) / "Brisk/0.5.0/brisk.exe"
    else:
        installer = [*SHELL, ROOT / "install.sh"]
        exe = Path(env["HOME"]) / ".local/share/brisk/0.5.0/brisk"
    bad = Path(env["HOME"]) / "bad"
    bad.mkdir()
    shutil.copyfile(archive.with_name("SHA256SUMS"), bad / "SHA256SUMS")
    (bad / archive.name).write_bytes(b"wrong archive")
    error = run([*installer, bad], work, env, expected=1).stderr
    assert "SHA-256" in error and not exe.parent.exists(), error
    output = run([*installer, archive.parent], work, env).stdout
    assert "setup" in output and exe.is_file(), output
    print("OK  checksum refusal and install")
    return exe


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
    assert hello["result"]["serverInfo"]["version"] == "0.5.0"
    names = {tool["name"] for tool in listing["result"]["tools"]}
    assert {"brisk_csv", "brisk_toml", "brisk_sort", "brisk_array"} <= names
    assert ("brisk_browse" in names) == browser, names
    reply = json.loads(call["result"]["content"][0]["text"])
    assert reply["ok"] and reply["data"] == [{"project": "second"}], reply


def connect(client, exe, first, second, env, browser):
    client_home = Path(env["HOME"]) / f"{client}-{browser}"
    client_home.mkdir()
    env = dict(env, CLAUDE_CONFIG_DIR=str(client_home), CODEX_HOME=str(client_home))
    output = run([exe, "setup", *(["--allow-browser"] if browser else [])], first, env).stdout
    assert "No servers found." in output and not list(client_home.iterdir()), output
    command, = [s for s in output.splitlines() if s.startswith(f"{client} mcp add ")]
    shell_flag = "-Command" if WINDOWS else "-c"
    run([*SHELL, shell_flag, command], first, env)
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


def check_exit(exe, env):
    if WINDOWS:
        command = ("Get-Process -Name brisk,bcsv,btoml,bsort,bjq,blood-browser "
                   "-ErrorAction SilentlyContinue | ForEach-Object { $_.Path }; exit 0")
        processes = run([*SHELL, "-Command", command], exe.parent, env).stdout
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
        clients = ["claude", "codex"] if args.client == "both" else [args.client]
    if not clients:
        parser.error("Install Claude Code or Codex to test the printed command")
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
        exe = install(archive, first, env)
        welcome = run([exe], first, env).stdout
        assert "brisk setup" in welcome and len(welcome.splitlines()) <= 7
        (first / "data.csv").write_text("project\nfirst\n", encoding="utf-8")
        (second / "data.csv").write_text("project\nsecond\n", encoding="utf-8")
        assert json.loads(run([exe, "csv", "data.csv"], first, env).stdout) == {"columns": 1, "rows": 1}
        request = json.dumps({"tool": "browse", "args": {"html": "<h1>off</h1>"}}) + "\n"
        for mode in ("call", "rpc"):
            result = run([exe, mode], first, env, request, expected=2 if mode == "call" else 0)
            assert json.loads(result.stdout)["error"]["code"] == "denied"
        print("OK  welcome, bundled CSV and browser denied in call and rpc")
        for client in clients:
            for browser in (False, True):
                connect(client, exe, first, second, env, browser)
        check_exit(exe, env)


if __name__ == "__main__":
    main()
