import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import stat
import subprocess
import tempfile
from urllib.parse import urlsplit
from uuid import UUID
import zipfile

WINDOWS_EXECUTABLES = (".exe", ".dll", ".ps1", ".com", ".bat", ".cmd")
NOTARYTOOL = ("/usr/bin/xcrun", "notarytool")


def add_arguments(parser):
    win = parser.add_argument_group("Windows Authenticode")
    win.add_argument("--sign-windows", action="store_true", help="sign windows-x64 into a fresh --out")
    win.add_argument("--win-cert-sha1", metavar="THUMBPRINT")
    win.add_argument("--timestamp-url", metavar="HTTPS")
    win.add_argument("--win-machine-store", action="store_true", help="use LocalMachine/My instead of CurrentUser/My")
    win.add_argument("--signtool", type=Path, metavar="ABSOLUTE_PATH")
    mac = parser.add_argument_group("macOS Developer ID and notarization")
    mac.add_argument("--sign-macos", action="store_true", help="sign and notarize macos-arm64 into a fresh --out")
    mac.add_argument("--apple-identity", metavar="CERT_SHA1")
    mac.add_argument("--apple-keychain-profile", metavar="LABEL")
    mac.add_argument("--sign-state-dir", type=Path, metavar="DIR", help="private directory outside --out")
    mac.add_argument("--resume-submission-id", metavar="UUID", help="reuse the original signed ZIP without submitting")


def reject_links(path):
    for part in (path, *path.parents):
        try:
            info = part.lstat()
        except FileNotFoundError:
            continue
        attrs = getattr(info, "st_file_attributes", 0)
        if stat.S_ISLNK(info.st_mode) or attrs & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"Signing paths cannot contain links: {part}")


def require_fresh(out):
    reject_links(out)
    if os.path.lexists(out):
        raise ValueError("Signed packages require a fresh --out directory")


def validate(args):
    win = (args.win_cert_sha1, args.timestamp_url, args.signtool)
    mac = (args.apple_identity, args.apple_keychain_profile, args.sign_state_dir, args.resume_submission_id)
    if not args.sign_windows and (args.win_machine_store or any(x is not None for x in win)):
        raise ValueError("Windows signing options require --sign-windows")
    if not args.sign_macos and any(x is not None for x in mac):
        raise ValueError("Apple signing options require --sign-macos")
    if not (args.sign_windows or args.sign_macos):
        return False
    if (args.sign_windows and args.sign_macos) or args.verify_only or args.out is None:
        raise ValueError("Select one signing mode with explicit --out and without --verify-only")
    require_fresh(args.out)
    target = "windows-x64" if args.sign_windows else "macos-arm64"
    native = ("Windows", "amd64") if args.sign_windows else ("Darwin", "arm64")
    if args.systems != [target] or (platform.system(), platform.machine().lower()) != native:
        raise ValueError(f"Signing requires a single native {target} target")
    cert = args.win_cert_sha1 if args.sign_windows else args.apple_identity
    if not re.fullmatch("[0-9A-Fa-f]{40}", cert or ""):
        raise ValueError("A 40-digit signing certificate SHA-1 thumbprint is required")
    if args.sign_windows:
        try:
            url = urlsplit(args.timestamp_url or "")
            port = url.port
        except ValueError:
            raise ValueError("Invalid --timestamp-url") from None
        if (url.scheme != "https" or not url.hostname or url.username is not None
                or port == 0 or url.query or url.fragment or re.search(r"[\s\\]", args.timestamp_url)):
            raise ValueError("--timestamp-url must be an HTTPS URL without credentials")
        if args.signtool is None:
            try:
                args.signtool = find_signtool()
            except OSError:
                raise ValueError("Cannot locate Windows SDK. Specify --signtool ABSOLUTE_PATH") from None
        if not args.signtool.is_absolute() or args.signtool.name.lower() != "signtool.exe":
            raise ValueError("--signtool must be the absolute path to the SDK signtool.exe")
        reject_links(args.signtool)
        if not args.signtool.is_file():
            raise ValueError("Windows SDK signtool.exe not found")
    else:
        state = args.sign_state_dir
        label = args.apple_keychain_profile or ""
        if state is None or not label.strip() or label.startswith("-"):
            raise ValueError("--apple-keychain-profile and --sign-state-dir are required")
        reject_links(state)
        private, public = state.resolve(), args.out.resolve()
        if private.is_relative_to(public) or public.is_relative_to(private):
            raise ValueError("--sign-state-dir must be separate from --out")
        args.sign_state_dir = private
        if args.resume_submission_id is not None:
            args.resume_submission_id = str(UUID(args.resume_submission_id))
    return True


def find_signtool():
    import winreg

    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows Kits\Installed Roots",
                        access=winreg.KEY_READ | winreg.KEY_WOW64_32KEY) as key:
        root, _ = winreg.QueryValueEx(key, "KitsRoot10")
    tools = [p for p in (Path(root) / "bin").glob("*/x64/signtool.exe")
             if re.fullmatch(r"\d+(\.\d+){3}", p.parents[1].name)]
    if not tools:
        raise ValueError("No Windows SDK found. Specify --signtool ABSOLUTE_PATH")
    return max(tools, key=lambda p: tuple(map(int, p.parents[1].name.split("."))))


def run_captured(cmd, *, check=True, **kwargs):
    try:
        result = subprocess.run(cmd, capture_output=True, text=True, errors="replace",
                                stdin=subprocess.DEVNULL, **kwargs)
    except OSError:
        raise ValueError(f"Cannot launch {Path(cmd[0]).name}") from None
    if check and result.returncode:
        operation = cmd[2] if cmd[0] == "/usr/bin/xcrun" else cmd[1]
        raise ValueError(f"{Path(cmd[0]).name} {operation} failed (exit {result.returncode})")
    return result


def sign_windows(args, path):
    store = ["/sm"] if args.win_machine_store else []
    run_captured([args.signtool, "sign", "/fd", "SHA256", "/sha1", args.win_cert_sha1,
                  "/s", "My", *store, "/tr", args.timestamp_url, "/td", "SHA256", path])
    run_captured([args.signtool, "verify", "/pa", "/tw", path])
    verify_windows(path, args.win_cert_sha1)


def verify_windows(path, identity):
    powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    check = """
        $ErrorActionPreference = 'Stop'
        $s = Get-AuthenticodeSignature -LiteralPath $env:BLOODY_TOOLS_SIGNED_FILE
        if ($s.Status -eq 'Valid' -and $s.SignatureType -eq 'Authenticode' -and
            $s.SignerCertificate.Thumbprint -eq $env:BLOODY_TOOLS_CERT -and
            $null -ne $s.TimeStamperCertificate) { 'Valid' }
    """
    env = {k: v for k, v in os.environ.items() if k.lower() != "psmodulepath"}
    env.update(BLOODY_TOOLS_SIGNED_FILE=str(path), BLOODY_TOOLS_CERT=identity)
    result = run_captured([powershell, "-NoProfile", "-NonInteractive", "-Command", check], env=env)
    if result.stdout.strip() != "Valid":
        raise ValueError(f"Missing or invalid Authenticode signer or timestamp on {path.name}")


def sign(args, files, members, scripts, archive_name):
    if not all(files.get(name) for name in members):
        raise ValueError("Missing or empty release executable")
    if args.sign_windows:
        for name in files.keys() - set(members):
            if name.lower().rstrip(" .").endswith(WINDOWS_EXECUTABLES):
                raise ValueError(f"Unexpected executable in signed package: {name}")
        with tempfile.TemporaryDirectory() as tmp:
            for name in [*members, "install.ps1"]:
                source = scripts if name == "install.ps1" else files
                path = Path(tmp) / Path(name).name
                path.write_bytes(source[name])
                sign_windows(args, path)
                source[name] = path.read_bytes()
    else:
        sign_macos(args, files, members, scripts, archive_name)


def codesign(path, identity, *, fresh, notarized=False):
    tool = "/usr/bin/codesign"
    if fresh:
        run_captured([tool, "--force", "--options", "runtime", "--timestamp", "--sign", identity, path])
    requirement = (
        "=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists "
        "and certificate leaf[field.1.2.840.113635.100.6.1.13] exists "
        f'and certificate leaf = H"{identity}"'
    )
    options = []
    if notarized:
        requirement += " and notarized"
        options.append("--check-notarization")
    run_captured([tool, "--verify", "--strict", *options, "-R", requirement, path])
    details = run_captured([tool, "--display", "--verbose=4", path]).stderr
    flags = re.search(r"^CodeDirectory .*flags=0x([0-9a-fA-F]+)", details, re.M)
    if not flags or not int(flags[1], 16) & 0x10000:
        raise ValueError(f"Missing Hardened Runtime on {path.name}")
    if not re.search(r"^Timestamp=.*\d", details, re.M):
        raise ValueError(f"Missing secure timestamp on {path.name}")


def save_record(path, record):
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as stream:
        json.dump(record, stream)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(stream.name, path)
    if os.name == "posix":
        fd = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def confirm_accepted(job, profile, digest):
    for op in ("wait", "info", "log"):
        options = [] if op == "log" else ["--output-format", "json"]
        response = run_captured([*NOTARYTOOL, op, job, *profile, *options])
        result = json.loads(response.stdout)
        field = "jobId" if op == "log" else "id"
        if not isinstance(result, dict) or str(result.get(field)).lower() != job or result.get("status") != "Accepted":
            raise ValueError(f"notarytool {op} did not confirm Accepted for {job}")
    if str(result.get("sha256")).lower() != digest:
        raise ValueError("Apple's log does not match the signed ZIP SHA-256")


def notarize(args, record_path, record, archive, fresh):
    profile = ["--keychain-profile", args.apple_keychain_profile]
    job = args.resume_submission_id
    if fresh:
        save_record(record_path, record)
        submit = run_captured([*NOTARYTOOL, "submit", archive, "--no-wait", *profile,
                               "--output-format", "json"], check=False)
        try:
            job = str(UUID(str(json.loads(submit.stdout)["id"])))
        except (ValueError, KeyError, TypeError):
            raise ValueError("Unknown submission outcome. Reconcile before using --resume-submission-id") from None
        record["id"] = job
        save_record(record_path, record)
        if submit.returncode:
            raise ValueError(f"Upload failed after assignment of submission ID {job}")
    confirm_accepted(job, profile, record["sha256"])
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != record["sha256"]:
            raise ValueError("Signed ZIP changed during notarization")
    if record["id"] is None:
        record["id"] = job
        save_record(record_path, record)


def write_signed_zip(archive, files, members):
    payload = io.BytesIO()
    with zipfile.ZipFile(payload, "w") as z:
        for name in members:
            entry = zipfile.ZipInfo(name)
            entry.external_attr = 0o100755 << 16
            z.writestr(entry, files[name], zipfile.ZIP_DEFLATED)
    with archive.open("xb") as stream:
        stream.write(payload.getbuffer())
        stream.flush()
        os.fsync(stream.fileno())
    return hashlib.sha256(payload.getbuffer()).hexdigest()


def sign_macos(args, files, members, scripts, archive_name):
    state = args.sign_state_dir
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = state.stat()
    if os.name == "posix" and (info.st_uid != os.getuid() or info.st_mode & 0o077):
        raise ValueError("--sign-state-dir must be owner-only (0700)")
    archive = state / "signed.zip"
    manifest = state / "submission.json"
    lock = state / ".lock"
    for path in (archive, manifest, lock):
        reject_links(path)
    with lock.open("a") as stream:
        if os.name == "posix":
            import fcntl
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        inputs = {k: hashlib.sha256(v).hexdigest() for k, v in (files | scripts).items()}
        context = [archive_name, args.apple_identity, args.apple_keychain_profile, inputs]
        fingerprint = hashlib.sha256(json.dumps(context, sort_keys=True).encode()).hexdigest()
        fresh = not manifest.exists()
        if fresh:
            if args.resume_submission_id or any(p != lock for p in state.iterdir()):
                raise ValueError("Missing submission record. Refusing to sign or submit again")
        else:
            record = json.loads(manifest.read_text(encoding="utf-8"))
            if not isinstance(record, dict) or record.get("inputs") != fingerprint or "id" not in record:
                raise ValueError("Stale signing state or changed release inputs")
            job = str(UUID(str(record["id"]))) if record["id"] is not None else None
            if not args.resume_submission_id:
                raise ValueError(f"Attempt already recorded. Use --resume-submission-id {job or 'UUID'}")
            if job is not None and job != args.resume_submission_id:
                raise ValueError("Submission ID does not match signing state")
            payload = archive.read_bytes()
            if hashlib.sha256(payload).hexdigest() != record.get("sha256"):
                raise ValueError("Signed ZIP changed since submission")
            with zipfile.ZipFile(io.BytesIO(payload)) as z:
                if sorted(z.namelist()) != sorted(members):
                    raise ValueError("Unexpected signed ZIP members")
                files.update({name: z.read(name) for name in members})

        with tempfile.TemporaryDirectory(dir=state) as tmp:
            for name in members:
                path = Path(tmp) / Path(name).name
                path.write_bytes(files[name])
                path.chmod(0o755)
                codesign(path, args.apple_identity, fresh=fresh)
                if fresh:
                    files[name] = path.read_bytes()
        if fresh:
            record = {"inputs": fingerprint, "sha256": write_signed_zip(archive, files, members), "id": None}
        notarize(args, manifest, record, archive, fresh)
