from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

import assemble_release as release
import package as pkg
import smoke


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.out = self.root / "release"
        self.packages = {}
        for system in pkg.TARGETS:
            folder = self.root / system
            folder.mkdir()
            win = system == "windows-x64"
            ext = ".exe" if win else ""
            suffix = ".zip" if win else ".tar.gz"
            name = f"bloody-tools-{pkg.VERSION}-{system}{suffix}"
            files = {"bloody-tools" + ext: b"bloody-tools", "README.md": b"test"}
            for tool in pkg.ALL_TOOLS:
                files[f"blood/{tool}{ext}"] = tool.encode()
            sources = {tool: {"filename": tool + ext, "bytes": len(tool),
                              "installed_sha256": pkg.digest_bytes(tool.encode())}
                       for tool in ("bcsv", "btoml", "bsort", "bjq")}
            files["blood/sources.json"] = json.dumps(sources).encode()
            files["blood/upstream/blood-browser-0.1.12-package.md"] = pkg.digest_bytes(b"blood-browser").encode()
            archive = folder / name
            pkg.write_archive(archive, files, ext)
            self.packages[system] = archive
            for installer in ("install.ps1", "install.sh"):
                data = (pkg.ROOT / installer).read_text(encoding="utf-8").encode()
                if win and installer == "install.ps1":
                    data += b"\r\n# SIG # Begin signature block\r\n# Zml4dHVyZQ==\r\n# SIG # End signature block\r\n"
                (folder / installer).write_bytes(data)
            self._refresh(system)

    def _refresh(self, system):
        path = self.packages[system]
        folder = path.parent
        manifest = folder / "SHA256SUMS"
        names = [path.name, "install.ps1", "install.sh"]
        manifest.write_bytes("".join(f"{pkg.digest(folder / n)}  {n}\n" for n in names).encode())
        self.receipt(system).write_text(json.dumps({
            "version": pkg.VERSION, "platform": system,
            "manifest_sha256": pkg.digest(manifest),
            "verification": {"windows-x64": "authenticode", "macos-arm64": "notarized",
                             "linux-x86_64": "checksums"}[system],
        }), encoding="utf-8")

    def receipt(self, system):
        return self.root / (system + ".json")

    def run_assembler(self, success=False, *options):
        proc = subprocess.run([sys.executable, "-B", str(pkg.ROOT / "scripts/assemble_release.py"),
                               str(self.root), "--out", str(self.out), *options], capture_output=True, text=True)
        self.assertEqual(proc.returncode == 0, success, proc.stderr)
        if not success:
            self.assertFalse(self.out.exists())

    def test_exact_native_bytes_and_combined_manifest(self):
        self.run_assembler(True)
        expected = {p.name: p for p in self.packages.values()}
        expected["install.ps1"] = self.root / "windows-x64/install.ps1"
        expected["install.sh"] = self.root / "linux-x86_64/install.sh"
        self.assertEqual({f.name for f in self.out.iterdir()}, set(expected) | {"SHA256SUMS"})
        self.assertEqual(pkg.parse_checksums(self.out / "SHA256SUMS"),
                         {n: pkg.digest(p) for n, p in expected.items()})
        for name, path in expected.items():
            self.assertEqual((self.out / name).read_bytes(), path.read_bytes())

    def test_no_overwrite(self):
        self.out.mkdir()
        sentinel = self.out / "kept"
        sentinel.write_bytes(b"original")
        r = subprocess.run([sys.executable, "-B", str(pkg.ROOT / "scripts/assemble_release.py"),
                            str(self.root), "--out", str(self.out)], capture_output=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(list(self.out.iterdir()), [sentinel])
        self.assertEqual(sentinel.read_bytes(), b"original")

    def test_corruption_after_smoke(self):
        (self.root / "windows-x64/install.ps1").write_bytes(b"other")
        self.run_assembler()

    def test_manifest_replaced(self):
        p = self.root / "macos-arm64/SHA256SUMS"
        p.write_bytes(p.read_bytes() + b"\n")
        self.run_assembler()

    def test_unsigned_receipt(self):
        p = self.receipt("windows-x64")
        d = json.loads(p.read_bytes())
        d["verification"] = "checksums"
        p.write_bytes(json.dumps(d).encode())
        self.run_assembler()

    def unsigned_windows(self):
        archive = self.packages["windows-x64"]
        archive.with_name("install.ps1").write_bytes(pkg.installer_files()["install.ps1"])
        self._refresh("windows-x64")
        self.receipt("windows-x64").unlink()
        return archive

    def test_unsigned_windows_needs_consent_at_both_steps(self):
        archive = self.unsigned_windows()
        proof = self.receipt("windows-x64")
        args = ["smoke.py", str(archive), "--receipt", str(proof)]
        with (mock.patch.object(sys, "platform", "win32"), mock.patch.object(sys, "argv", args),
              mock.patch.object(smoke.shutil, "which", return_value=None),
              mock.patch.object(smoke, "WINDOWS", False), mock.patch.object(smoke, "smoke") as install,
              redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO())):
            with self.assertRaises(SystemExit):
                smoke.main()
            install.assert_not_called()
            self.assertFalse(proof.exists())
            args.append("--allow-unsigned-windows")
            smoke.main()
            install.assert_called_once()
        self.assertEqual(json.loads(proof.read_bytes())["verification"], "checksums")
        self.run_assembler()
        self.run_assembler(True, "--allow-unsigned-windows")
        self.assertEqual((self.out / "install.ps1").read_bytes(), pkg.installer_files()["install.ps1"])

    def test_unsigned_option_cannot_replace_a_native_signature_check(self):
        cases = [("darwin", "macos-arm64", None), ("linux", "linux-x86_64", None),
                 ("win32", "windows-x64", "C" * 40), ("win32", "windows-x64", "")]
        for host, system, fingerprint in cases:
            with self.subTest(host=host, fingerprint=fingerprint), mock.patch.object(sys, "platform", host):
                with self.assertRaises(ValueError):
                    release.check_native(self.packages[system], fingerprint, allow_unsigned_windows=True)
        self.run_assembler(False, "--allow-unsigned-windows")

    def test_unsigned_windows_keeps_exact_installer_and_mac_checks(self):
        archive = self.unsigned_windows()
        with mock.patch.object(sys, "platform", "win32"):
            receipt = release.check_native(archive, None, allow_unsigned_windows=True)
        self.receipt("windows-x64").write_text(json.dumps(receipt), encoding="utf-8")
        mac = self.receipt("macos-arm64")
        original = mac.read_bytes()
        mac.write_text(json.dumps({**json.loads(original), "verification": "checksums"}), encoding="utf-8")
        self.run_assembler(False, "--allow-unsigned-windows")
        mac.write_bytes(original)
        archive.with_name("install.ps1").write_bytes(b"other installer")
        self._refresh("windows-x64")
        receipt["manifest_sha256"] = pkg.digest(archive.with_name("SHA256SUMS"))
        self.receipt("windows-x64").write_text(json.dumps(receipt), encoding="utf-8")
        with mock.patch.object(sys, "platform", "win32"), self.assertRaisesRegex(ValueError, "install.ps1"):
            release.check_native(archive, None, allow_unsigned_windows=True)
        self.run_assembler(False, "--allow-unsigned-windows")

    def test_missing_receipt(self):
        self.receipt("macos-arm64").unlink()
        self.run_assembler()

    def test_wrong_host_receipt(self):
        self.receipt("windows-x64").write_bytes(self.receipt("macos-arm64").read_bytes())
        self.run_assembler()

    def test_broken_nested_manifest(self):
        path = self.packages["windows-x64"]
        files = pkg.read_archive(path)
        files["blood/bcsv.exe"] = b"changed after signing"
        with zipfile.ZipFile(path, "w") as archive:
            for name, data in files.items():
                archive.writestr(name, data)
        self._refresh("windows-x64")
        self.run_assembler()

    def test_stale_install_metadata_with_valid_manifest(self):
        for name in ("blood/bcsv.exe", "blood/blood-browser.exe"):
            with self.subTest(name=name):
                path = self.packages["windows-x64"]
                data = pkg.read_archive(path)
                pkg.write_archive(path, {**data, name: b"new"}, ".exe")
                self._refresh("windows-x64")
                self.run_assembler()
                pkg.write_archive(path, data, ".exe")

    def test_unexpected_helper(self):
        path = self.packages["macos-arm64"]
        files = pkg.read_archive(path)
        files["blood/extra"] = b"extra"
        pkg.write_archive(path, files, "")
        self._refresh("macos-arm64")
        self.run_assembler()

    def test_disagreeing_installers(self):
        (self.root / "linux-x86_64/install.sh").write_bytes(b"unexpected script")
        self._refresh("linux-x86_64")
        self.run_assembler()

    def test_windows_installer_must_match_the_reviewed_script(self):
        script = self.root / "windows-x64/install.ps1"
        script.write_bytes(b"Write-Output 'changed'\n" + script.read_bytes())
        self._refresh("windows-x64")
        self.run_assembler()

    def test_unsigned_windows_script_cannot_replace_the_checked_installer(self):
        script = self.root / "windows-x64/install.ps1"
        script.write_bytes((self.root / "linux-x86_64/install.ps1").read_bytes())
        self._refresh("windows-x64")
        self.run_assembler()

    def test_extra_windows_script(self):
        with zipfile.ZipFile(self.packages["windows-x64"], "a") as z:
            z.writestr("docs/old-install.PS1", b"other")
        self._refresh("windows-x64")
        self.run_assembler()

    def test_link_in_windows_archive(self):
        with zipfile.ZipFile(self.packages["windows-x64"], "a") as z:
            link = zipfile.ZipInfo("docs/linked")
            link.create_system = 3
            link.external_attr = (stat.S_IFLNK | 0o777) << 16
            z.writestr(link, b"../README.md")
        self._refresh("windows-x64")
        self.run_assembler()

    def test_aliased_archive_path(self):
        with zipfile.ZipFile(self.packages["windows-x64"], "a") as z:
            z.writestr("docs./README.md", b"other")
        self._refresh("windows-x64")
        self.run_assembler()

    def test_duplicate_program(self):
        path = self.packages["windows-x64"]
        with zipfile.ZipFile(path, "a") as z:
            z.writestr("BLOODY-TOOLS.exe", b"other")
        self._refresh("windows-x64")
        self.run_assembler()

    def test_incorrect_host_or_missing_signer(self):
        with mock.patch.object(sys, "platform", "darwin"):
            with self.assertRaisesRegex(ValueError, "host"):
                release.check_native(self.packages["windows-x64"], "1" * 40)
            for invalid in ("", None, "bad", "1" * 39, "1" * 40 + " "):
                with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "fingerprint"):
                    release.check_native(self.packages["macos-arm64"], invalid)

    def test_native_gate_receives_the_published_programs(self):
        for host, system in (("darwin", "macos-arm64"), ("win32", "windows-x64")):
            with self.subTest(host=host), mock.patch.object(sys, "platform", host):
                archive = self.packages[system]
                with mock.patch.object(release, "check_signatures") as check:
                    actual = release.check_native(archive, "C" * 40)
                self.assertEqual(actual, json.loads(self.receipt(system).read_bytes()))
                self.assertEqual(check.call_count, 1)
                members, installer, signer = check.call_args.args
                self.assertEqual(len(members), 12)
                self.assertEqual(signer, "C" * 40)
                self.assertEqual(installer, archive.with_name("install.ps1"))
                data = pkg.read_archive(archive)
                self.assertEqual(members, {k: data[k] for k in members})

    def test_smoke_requires_approval_before_installer_runs(self):
        out = self.root / "out.json"
        args = ["smoke.py", str(self.packages["macos-arm64"]), "--receipt", str(out),
                "--expect-signed", "D" * 40]
        with (mock.patch.object(sys, "platform", "darwin"), mock.patch.object(sys, "argv", args),
              mock.patch.object(release, "check_signatures", side_effect=RuntimeError("no ticket")),
              mock.patch.object(smoke, "smoke") as install, redirect_stderr(io.StringIO()) as err):
            with self.assertRaises(SystemExit):
                smoke.main()
            self.assertIn("no ticket", err.getvalue())
            install.assert_not_called()
        self.assertFalse(out.exists())

    def test_isolated_smoke_peer_can_start_without_sibling_imports(self):
        request = {"id": 1, "method": "initialize", "params": smoke.HELLO}
        proc = subprocess.run([sys.executable, "-I", "-S", smoke.__file__, "--peer"],
                              input=json.dumps(request) + "\n", text=True, capture_output=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(json.loads(proc.stdout)["result"]["serverInfo"]["name"], "offline")

    def test_native_verifiers_see_the_installer_and_require_apple_tickets(self):
        with mock.patch.object(sys, "platform", "win32"), mock.patch.object(release.signing, "verify_windows") as win:
            archive = self.packages["windows-x64"]
            release.check_native(archive, "B" * 40)
            self.assertEqual(win.call_count, 13)
            win.assert_called_with(archive.with_name("install.ps1"), "B" * 40)
        with mock.patch.object(sys, "platform", "darwin"), mock.patch.object(release.signing, "run_captured") as mac:
            mac.return_value.stderr = "CodeDirectory v=20500 flags=0x10000(runtime)\nTimestamp=Dec 30, 2026"
            release.check_native(self.packages["macos-arm64"], "A" * 40)
            checks = [c.args[0] for c in mac.call_args_list if "--verify" in c.args[0]]
            self.assertEqual(len(checks), 12)
            for check in checks:
                self.assertIn("--check-notarization", check)
                self.assertIn(" and notarized", check[-2])
                self.assertIn("A" * 40, check[-2])
            self.assertFalse(any("--sign" in c.args[0] for c in mac.call_args_list))

    def test_receipt_written_only_for_unchanged_packages(self):
        path = self.packages["linux-x86_64"]
        out = self.root / "check.json"
        args = ["smoke.py", str(path), "--receipt", str(out)]
        with (mock.patch.object(sys, "platform", "linux"), mock.patch.object(sys, "argv", args),
              mock.patch.object(smoke, "WINDOWS", False), mock.patch.object(smoke, "smoke") as check,
              redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO())):
            smoke.main()
            self.assertEqual(json.loads(out.read_bytes()), json.loads(self.receipt("linux-x86_64").read_bytes()))
            with self.assertRaises(SystemExit):
                smoke.main()
            out.unlink()
            check.side_effect = lambda *_: path.write_bytes(b"changed")
            with self.assertRaises(SystemExit):
                smoke.main()
            self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
