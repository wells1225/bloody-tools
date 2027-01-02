from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import package as pkg
from test_package import make_archive, make_public_dir

CERT = "12AB" * 10
JOB = "11111111-2222-3333-4444-555555555555"
OTHER = "11111111-2222-3333-4444-666666666666"
WINDOWS = "windows-x64"
MAC = "macos-arm64"
PROGRAMS = {"bloody-tools", "bcsv", "btoml", "bsort", "bjq", "blood-browser", "bloody-tools-memory",
            "bloody-tools-thinking", "bloody-tools-time", "bfzf", "bloody-tools-yaml", "bloody-tools-markdown"}


class SigningTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        root = self.base / "source"
        self.public = self.base / "public"
        self.own = self.base / "own"
        self.out = self.base / "out"
        self.state = self.base / "state"
        sdk = self.base / "signtool.exe"
        sdk.touch()
        self.win = ["--sign-windows", "--win-cert-sha1", CERT, "--timestamp-url",
                    "https://tsa.example.test", "--signtool", str(sdk)]
        self.mac = ["--sign-macos", "--apple-identity", CERT, "--apple-keychain-profile",
                    "offline", "--sign-state-dir", str(self.state)]
        make_public_dir(self.public, (WINDOWS, MAC))
        root.mkdir()
        (root / "README.md").write_bytes(b"# Bloody Tools\n\nEarlier downloads were unsigned.\n")
        (root / "CHANGELOG.md").write_bytes(b"## 0.8.0\r\n\r\nUpgrade notes.\r\n")
        (root / "docs").mkdir()
        for name in ("apple-silicon.md", "browser.md"):
            (root / "docs" / name).write_bytes(b"Original release notes.\n")
        for name in ("install.ps1", "install.sh", "LICENSE", "THIRD-PARTY.txt"):
            shutil.copyfile(pkg.ROOT / name, root / name)
        sums = []
        for system, ext in ((WINDOWS, ".exe"), (MAC, "")):
            release = root / "target" / pkg.TARGETS[system] / "release"
            release.mkdir(parents=True)
            (release / ("bloody-tools" + ext)).write_bytes(b"bloody-tools")
            (self.own / system).mkdir(parents=True)
            for tool, short in pkg.OWN_TOOLS:
                path = self.own / system / (tool + ext)
                path.write_bytes(tool.encode())
                sums.append(f"{pkg.digest(path)}  {system}/{path.name}\n")
                source = Path("tools") / short
                (root / source).mkdir(parents=True, exist_ok=True)
                for name in ("NOTICES.txt", "LICENSE"):
                    if (pkg.ROOT / source / name).exists():
                        shutil.copyfile(pkg.ROOT / source / name, root / source / name)
        (self.own / "SHA256SUMS").write_text("".join(sums), encoding="ascii")
        self.enterContext(patch.object(pkg, "ROOT", root))
        self.calls = []
        self.enterContext(patch("subprocess.run", side_effect=self.vendor))
        self.enterContext(patch.dict("os.environ", {"SystemRoot": str(self.base)}))
        self.status = "Accepted"
        self.job = JOB
        self.signer = "Valid"
        self.responses = {}
        self.submit_exit = 0
        self.change_zip = False
        self.fail_op = None
        self.details = "CodeDirectory v=20500 flags=0x10000(runtime) hashes=1\nTimestamp=Dec 30, 2026\n"

    def cli(self, system, *flags, output=True, host=None):
        host = host or (("Windows", "AMD64") if system == WINDOWS else ("Darwin", "arm64"))
        argv = ["package.py", str(self.public), system, "--own-tools", str(self.own), *flags]
        if output:
            argv.extend(("--out", str(self.out)))
        self.console = io.StringIO()
        with patch.object(sys, "argv", argv), patch("platform.system", return_value=host[0]), \
                patch("platform.machine", return_value=host[1]), \
                redirect_stdout(self.console), redirect_stderr(self.console):
            pkg.main()

    def vendor(self, cmd, **kwargs):
        cmd = list(map(str, cmd))
        self.calls.append(cmd)
        tool = Path(cmd[0]).name
        op = cmd[2] if tool == "xcrun" else cmd[1]
        result = ""
        if op == self.fail_op:
            return subprocess.CompletedProcess(cmd, 2, "private diagnostics", "private diagnostics")
        if tool == "xcrun":
            if op == "submit":
                self.zip = Path(cmd[3]).read_bytes()
                intent = next(self.state.glob("*.json")).read_text(encoding="utf-8")
                self.assertIn(pkg.digest_bytes(self.zip), intent)
                self.assertNotIn("offline", intent)
                if self.change_zip:
                    Path(cmd[3]).write_bytes(b"changed")
                result = {"id": JOB}
            else:
                self.assertEqual(cmd[3], self.job)
                result = {"id": self.job, "status": self.status}
                if op == "log":
                    result = {"jobId": self.job, "status": self.status,
                              "sha256": pkg.digest_bytes(self.zip)}
            result = json.dumps(self.responses.get(op, result))
        elif tool == "powershell.exe":
            self.assertEqual(kwargs["env"]["BLOODY_TOOLS_CERT"], CERT)
            self.assertIn("TimeStamperCertificate", cmd[-1])
            self.assertIn("SignerCertificate.Thumbprint", cmd[-1])
            result = self.signer
        elif op in ("sign", "--force"):
            path = Path(cmd[-1])
            path.write_bytes(path.read_bytes() + b"-signed")
        else:
            self.assertIn(op, ("verify", "--verify", "--display"))
        return subprocess.CompletedProcess(cmd, self.submit_exit if op == "submit" else 0, result,
                                           self.details if op == "--display" else "")

    def test_windows_signs_only_programs_and_installer_before_hashing(self):
        self.cli(WINDOWS, *self.win)
        signed = [Path(c[-1]).name for c in self.calls if c[1] == "sign"]
        self.assertCountEqual(signed, [name + ".exe" for name in PROGRAMS] + ["install.ps1"])
        self.assertCountEqual([Path(c[-1]).name for c in self.calls if c[1] == "verify"], signed)
        self.assertEqual(sum(Path(c[0]).name == "powershell.exe" for c in self.calls), len(signed))
        for cmd in self.calls:
            if cmd[1] == "sign":
                self.assertEqual(cmd[2:-1], ["/fd", "SHA256", "/sha1", CERT, "/s", "My",
                                             "/tr", self.win[4], "/td", "SHA256"])
            elif cmd[1] == "verify":
                self.assertEqual(cmd[2:-1], ["/pa", "/tw"])
        self.assertTrue((self.out / "install.ps1").read_bytes().endswith(b"-signed"))
        self.assertEqual((self.own / WINDOWS / "bfzf.exe").read_bytes(), b"bfzf")
        self.assertEqual((pkg.ROOT / "target" / pkg.TARGETS[WINDOWS] / "release/bloody-tools.exe").read_bytes(),
                         b"bloody-tools")
        self.assertFalse((pkg.ROOT / "install.ps1").read_bytes().endswith(b"-signed"))
        self.check_output(WINDOWS)

    def test_signed_metadata_describes_the_distributed_files(self):
        for system, flags, ext in ((WINDOWS, self.win, ".exe"), (MAC, self.mac, "")):
            with self.subTest(system=system):
                self.out = self.base / system
                self.cli(system, *flags)
                files = self.check_output(system)
                sources = json.loads(files["blood/sources.json"])
                for name in ("bcsv", "btoml", "bsort", "bjq"):
                    installed = files["blood/" + name + ext]
                    self.assertEqual(sources[name]["installed_sha256"], pkg.digest_bytes(installed))
                    self.assertEqual(sources[name]["bytes"], len(installed))
                    self.assertEqual(sources[name]["archive_sha256"], "a" * 64)
                note = files["blood/upstream/blood-browser-0.1.12-package.md"].decode()
                self.assertIn(pkg.digest_bytes(files["blood/blood-browser" + ext]), note)
                self.assertNotIn(pkg.digest_bytes(b"bin-browser"), note)
                for page in ("README.md", "docs/apple-silicon.md", "docs/browser.md",
                             "blood/upstream/blood-data-0.3.0-package.md",
                             "blood/upstream/blood-browser-0.1.12-package.md"):
                    notice = files[page].split(b"\n\n", 1)[0]
                    self.assertIn(b"Authenticode" if ext else b"Developer ID", notice)
                    self.assertIn(b"original downloads", notice)
                    self.assertIn(b"checksum file is unsigned", notice)
                for name in ("bcsv", "btoml", "bsort", "bjq"):
                    page = files[f"blood/upstream/{name}/README.md"]
                    self.assertTrue(page.endswith(b"Upstream instructions\n"))
                    if ext:
                        self.assertEqual(page, b"Upstream instructions\n")
                    else:
                        self.assertIn(b"Keep Gatekeeper and quarantine enabled", page)

    def test_windows_checks_use_native_module_path(self):
        with patch.dict(os.environ, {"PSModulePath": "Core-only"}), patch("subprocess.run") as check:
            check.return_value = subprocess.CompletedProcess([], 0, "Valid", "")
            pkg.signing.verify_windows(self.base / "bloody-tools.exe", CERT)
        child_env = check.call_args.kwargs["env"]
        self.assertNotIn("psmodulepath", {name.lower() for name in child_env})

    def test_rejects_stale_source_records_before_signing_or_upload(self):
        for system, flags in ((MAC, self.mac), (WINDOWS, self.win)):
            archive = next(self.public.glob(f"blood-browser-*-{system}.*"))
            before = pkg.digest(archive)
            after = make_archive(archive, {**pkg.read_archive(archive), "README.md": b"stale checksum"})
            sums = self.public / "SHA256SUMS"
            sums.write_text(sums.read_text().replace(before, after))
            self.refused(system, *flags)
        self.assertFalse(self.calls)

    def refused(self, system, *flags, **kwargs):
        with self.assertRaises(SystemExit) as error:
            self.cli(system, *flags, **kwargs)
        self.assertEqual(error.exception.code, 2)
        self.assertNotIn("private diagnostics", self.console.getvalue())
        self.assertFalse(self.out.exists())

    def test_macos_packages_the_accepted_zip_bytes(self):
        self.cli(MAC, *self.mac)
        files = self.check_output(MAC)
        with zipfile.ZipFile(io.BytesIO(self.zip)) as z:
            self.assertCountEqual(z.namelist(), ["bloody-tools", *("blood/" + p for p in PROGRAMS - {"bloody-tools"})])
            for name in z.namelist():
                self.assertEqual(z.read(name), files[name])
        self.assertEqual([c[2] for c in self.calls if c[0] == "/usr/bin/xcrun"],
                         ["submit", "wait", "info", "log"])
        for op in ("--force", "--verify", "--display"):
            self.assertCountEqual([Path(c[-1]).name for c in self.calls if c[1] == op], PROGRAMS)
        for cmd in self.calls:
            if cmd[0] == "/usr/bin/xcrun":
                self.assertIn("--keychain-profile", cmd)
                if cmd[2] == "submit":
                    self.assertIn("--no-wait", cmd)
            elif cmd[1] == "--force":
                self.assertIn("--timestamp", cmd)
                self.assertIn("runtime", cmd)
                self.assertIn(CERT, cmd)
            elif cmd[1] == "--verify":
                self.assertNotIn("notarized", cmd[-2])
                self.assertIn("anchor apple generic", cmd[-2])
                self.assertIn("1.2.840.113635.100.6.1.13", cmd[-2])
                self.assertIn(CERT, cmd[-2])

    def test_wait_interruption_preserves_bytes_and_job(self):
        self.fail_op = "wait"
        self.refused(MAC, *self.mac)
        self.fail_op = None
        resume = [*self.mac, "--resume-submission-id"]
        self.refused(MAC, *resume, OTHER)
        self.cli(MAC, *resume, JOB)
        self.check_output(MAC)
        self.assertEqual(sum(c[1] == "--force" for c in self.calls), 12)
        self.assertEqual(sum(c[2] == "submit" for c in self.calls), 1)

    def test_submission_id_survives_failed_upload(self):
        self.submit_exit = 1
        self.refused(MAC, *self.mac)
        self.refused(MAC, *self.mac)
        self.assertIn(JOB, self.console.getvalue())
        self.refused(MAC, *self.mac, "--resume-submission-id", OTHER)
        self.assertEqual([c[2] for c in self.calls if c[0] == "/usr/bin/xcrun"], ["submit"])

    def test_changed_zip_during_wait_prevents_publication(self):
        self.change_zip = True
        self.refused(MAC, *self.mac)
        self.assertIn("changed during notarization", self.console.getvalue())

    def test_uncertain_submission_requires_explicit_recovery(self):
        self.fail_op = "submit"
        self.refused(MAC, *self.mac)
        self.fail_op = None
        self.refused(MAC, *self.mac)
        self.assertIn("--resume-submission-id", self.console.getvalue())
        self.zip = next(self.state.glob("*.zip")).read_bytes()
        self.cli(MAC, *self.mac, "--resume-submission-id", JOB)
        self.assertEqual(sum(c[2] == "submit" for c in self.calls), 1)
        self.check_output(MAC)

    def test_rejects_input_and_zip_drift_on_resume(self):
        self.fail_op = "wait"
        self.refused(MAC, *self.mac)
        self.fail_op = None
        self.calls.clear()
        resume = [*self.mac, "--resume-submission-id", JOB]
        binary = pkg.ROOT / "target" / pkg.TARGETS[MAC] / "release/bloody-tools"
        binary.write_bytes(b"other")
        self.refused(MAC, *resume)
        binary.write_bytes(b"bloody-tools")
        next(self.state.glob("*.zip")).write_bytes(b"changed")
        self.refused(MAC, *resume)
        self.assertFalse(self.calls)

    def test_rejected_and_incomplete_notarization(self):
        self.status = "Invalid"
        self.refused(MAC, *self.mac)
        self.status = "Accepted"
        self.fail_op = "log"
        self.refused(MAC, *self.mac, "--resume-submission-id", JOB)
        self.fail_op = None
        self.zip = b"different submission"
        self.refused(MAC, *self.mac, "--resume-submission-id", JOB)

    def test_windows_warnings_fail_closed(self):
        for self.fail_op in ("sign", "verify", "-NoProfile"):
            self.refused(WINDOWS, *self.win)
        self.fail_op = None
        self.signer = ""
        self.refused(WINDOWS, *self.win, "--win-machine-store")
        self.assertTrue(any("/sm" in c for c in self.calls))
        self.assertIn("signer or timestamp", self.console.getvalue())

    def test_sdk_discovery_uses_latest_registered_x64_kit(self):
        for version in ("10.0.9999.0", "10.0.10000.0"):
            tool = self.base / "bin" / version / "x64/signtool.exe"
            tool.parent.mkdir(parents=True)
            tool.touch()
        registry = MagicMock()
        registry.QueryValueEx.return_value = (str(self.base), 1)
        with patch.dict(sys.modules, winreg=registry):
            self.cli(WINDOWS, *self.win[:-2])
        self.assertEqual({c[0] for c in self.calls if c[1] in ("sign", "verify")}, {str(tool)})

    def test_missing_apple_verification_never_submits(self):
        self.fail_op = "--verify"
        self.refused(MAC, *self.mac)
        self.fail_op = None
        for self.details in ("Timestamp=Dec 30, 2026", "CodeDirectory v=20500 flags=0x10000(runtime)",
                             "CodeDirectory v=20500 flags=0x10000(runtime)\nTimestamp=none"):
            self.refused(MAC, *self.mac)
        self.assertFalse(any(c[0] == "/usr/bin/xcrun" for c in self.calls))

    def test_missing_or_unrelated_apple_responses(self):
        self.responses["submit"] = {}
        self.refused(MAC, *self.mac)
        for op, reply in (("wait", {"id": JOB}), ("info", {"status": "Accepted", "id": OTHER}),
                          ("log", {"jobId": OTHER, "status": "Accepted",
                                   "sha256": pkg.digest_bytes(self.zip)})):
            self.responses = {op: reply}
            self.refused(MAC, *self.mac, "--resume-submission-id", JOB)
        self.assertEqual(sum(c[2] == "submit" for c in self.calls), 1)

    def test_invalid_signing_flags_fail_before_signing(self):
        for flags in (self.win[1:], self.win[:1], self.mac, [*self.win, "--verify-only"],
                      [*self.win, *self.mac], [*self.win, "--apple-identity", CERT],
                      [*self.win, "--signtool", "signtool.exe"],
                      [*self.win, "--timestamp-url", "http://tsa.example.test"],
                      [*self.win, "--timestamp-url", "https://tsa.example.test:bad"],
                      [*self.win, "--timestamp-url", "https://user@tsa.example.test"],
                      [*self.win, "--win-cert-sha1", "alias"], [MAC, *self.win]):
            with self.subTest(flags=flags):
                self.refused(WINDOWS, *flags)
        self.refused(WINDOWS, *self.win, output=False)
        self.refused(WINDOWS, *self.win, host=("Linux", "x86_64"))
        self.refused(MAC, *self.mac, host=("Darwin", "x86_64"))
        self.refused(MAC, *self.mac[:-2])
        self.refused(MAC, *self.mac, "--resume-submission-id", "missing")
        self.refused(MAC, *self.mac, "--resume-submission-id", JOB)
        self.refused(MAC, *self.mac, "--sign-state-dir", str(self.out / "private"))
        self.refused(MAC, *self.mac, "--password", "private diagnostics")
        self.assertFalse(self.calls)

    def test_existing_output_is_untouched(self):
        self.out.mkdir()
        with self.assertRaises(SystemExit):
            self.cli(WINDOWS, *self.win)
        self.assertEqual(list(self.out.iterdir()), [])
        self.assertFalse(self.calls)

    def test_linked_output_is_rejected(self):
        try:
            self.out.symlink_to(self.base / "missing", target_is_directory=True)
        except OSError as exc:
            self.skipTest(str(exc))
        self.refused(WINDOWS, *self.win)
        self.assertTrue(self.out.is_symlink())
        self.assertFalse(self.calls)

    def test_late_failure_does_not_publish_partial_results(self):
        original = pkg.digest

        def fail_on_script(path):
            if path.name == "install.sh":
                raise OSError("offline write failure")
            return original(path)

        with patch.object(pkg, "digest", fail_on_script):
            self.refused(WINDOWS, *self.win)
        self.assertTrue(self.calls)

    def test_extra_executable_cannot_ship_unsigned(self):
        archive = next(self.public.glob("blood-data-*.zip"))
        before = pkg.digest(archive)
        after = make_archive(archive, {**pkg.read_archive(archive), "extra.EXE": b"unlisted"})
        sums = self.public / "SHA256SUMS"
        sums.write_text(sums.read_text().replace(before, after))
        self.refused(WINDOWS, *self.win)
        self.assertFalse(self.calls)

    def test_bad_inputs_never_reach_signing_tools(self):
        (self.own / WINDOWS / "bfzf.exe").write_bytes(b"tampered")
        self.refused(WINDOWS, *self.win)
        (pkg.ROOT / "install.sh").write_text("stale", encoding="utf-8")
        self.refused(MAC, *self.mac)
        self.assertFalse(self.calls)

    def test_unsigned_default_does_not_use_signing(self):
        self.cli(WINDOWS, output=False)
        dest = pkg.ROOT / "dist" / pkg.VERSION
        archive = pkg.read_archive(next(dest.glob("*.zip")))
        self.assertEqual(archive["bloody-tools.exe"], b"bloody-tools")
        self.assertEqual(archive["README.md"], (pkg.ROOT / "README.md").read_bytes())
        self.assertEqual(archive["CHANGELOG.md"], (pkg.ROOT / "CHANGELOG.md").read_bytes())
        self.assertEqual(archive["blood/bfzf.exe"], b"bfzf")
        self.assertEqual((dest / "install.ps1").read_text(encoding="utf-8"),
                         (pkg.ROOT / "install.ps1").read_text(encoding="utf-8"))
        self.assertFalse(self.calls)

    def check_output(self, system):
        win = system == WINDOWS
        archive = f"bloody-tools-{pkg.VERSION}-{system}" + (".zip" if win else ".tar.gz")
        sums = pkg.parse_checksums(self.out / "SHA256SUMS")
        self.assertEqual(set(sums), {archive, "install.ps1", "install.sh"})
        self.assertEqual({p.name for p in self.out.iterdir()}, {*sums, "SHA256SUMS"})
        for name, digest in sums.items():
            self.assertEqual(pkg.digest(self.out / name), digest)
        files = pkg.read_archive(self.out / archive)
        self.assertEqual(files["CHANGELOG.md"], (pkg.ROOT / "CHANGELOG.md").read_bytes())
        self.assertEqual(files["bloody-tools.exe" if win else "bloody-tools"], b"bloody-tools-signed")
        expected = set()
        for tool in PROGRAMS - {"bloody-tools"}:
            name = tool + (".exe" if win else "")
            data = files["blood/" + name]
            self.assertTrue(data.endswith(b"-signed"))
            expected.add(f"{pkg.digest_bytes(data)}  {name}")
        self.assertEqual(set(files["blood/SHA256SUMS"].decode().splitlines()), expected)
        return files


if __name__ == "__main__":
    unittest.main()
