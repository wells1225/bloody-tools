# Sign and verify native packages

Use this procedure for a new release. The [published 0.6.0 downloads](downloads.md#bloody-tools-060) remain unsigned on Windows and lack Apple Developer ID signatures and notarization on macOS. Keep their files and checksums intact.

Start all three hosts from the same reviewed revision. Follow the [build instructions](build.md#assemble-and-test-a-release) for the target-specific Bloody Tools binary, the verified archives in `inputs`, and the six programs in `target/own-tools`. Use Python 3.11 or newer. Match the version in both installers to `Cargo.toml`. Use fresh output and receipt paths for each build.

The packager signs copies of Bloody Tools and its eleven bundled programs. It updates `blood/SHA256SUMS`, the installed sizes and hashes in `blood/sources.json`, and the browser package note. Upstream archive checksums still describe the original downloads. The packager compares every archived file with its intended bytes and leaves the output path empty on failure.

Keep private keys in the host's certificate store. The 40 hexadecimal digits in the commands identify a public certificate by its SHA-1 fingerprint.

## Windows x64

Use a publicly trusted code-signing certificate with an accessible private key in `CurrentUser\My`. For `LocalMachine\My`, add `--win-machine-store`. Install the Windows SDK's x64 [SignTool](https://learn.microsoft.com/windows/win32/seccrypto/signtool) or pass its absolute path with `--signtool`. Set `$cert` to the expected certificate thumbprint and `$tsa` to your provider's HTTPS RFC 3161 timestamp URL. Use a URL without credentials, query parameters or a fragment.

```powershell
$version = py -3.11 -c "import tomllib; print(tomllib.load(open('Cargo.toml','rb'))['package']['version'])"
py -3.11 -B scripts/package.py inputs windows-x64 --own-tools target/own-tools --out dist/native/windows-x64 --sign-windows --win-cert-sha1 $cert --timestamp-url $tsa
if ($LASTEXITCODE) { throw 'Signing failed' }
py -3.11 -B scripts/smoke.py "dist/native/windows-x64/bloody-tools-$version-windows-x64.zip" --expect-signed $cert --receipt dist/native/windows-x64.json
```

SignTool uses SHA-256 for the file and timestamp digests. The checks cover all twelve executables and the original `install.ps1`. Each must have a valid embedded Authenticode signature, the expected signer and a timestamp. To check the script yourself, save it to disk unchanged and run `Get-AuthenticodeSignature -LiteralPath .\install.ps1`. Check the publisher before running it. Piping a download into `iex` does not perform this check.

### Windows builds without Authenticode

Bloody Tools 0.8.0 uses a GitHub release attestation for all uploaded files. Windows can still report an unknown publisher. For this release, package on Windows without `--sign-windows`. Choose the checksum policy explicitly during both the smoke test and assembly.

```powershell
py -3.11 -B scripts/package.py inputs windows-x64 --own-tools target/own-tools --out dist/native/windows-x64
if ($LASTEXITCODE) { throw 'Packaging failed' }
py -3.11 -B scripts/smoke.py dist/native/windows-x64/bloody-tools-0.8.0-windows-x64.zip --allow-unsigned-windows --receipt dist/native/windows-x64.json
```

The Windows test verifies the unmodified source installer and records `checksums`. It rejects a simultaneous `--expect-signed`. The Mac still requires the expected signer and notarization tickets.

## Apple Silicon

Use an authorized [Developer ID Application certificate](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/) and its private key in the Mac's Keychain. The Account Holder can create the certificate in Xcode under **Settings → Accounts → Manage Certificates**. Apple Development and Developer ID Installer certificates serve other purposes.

Set `identity` to the public certificate fingerprint and `profile` to the label of a working `notarytool` Keychain profile for that team. Xcode sign-in alone does not configure this profile. If needed, the authorized account user can run `xcrun notarytool store-credentials "$profile"` interactively on the Mac. Keep account credentials out of commands, logs and project files.

The next command submits a ZIP of the twelve signed executables to Apple. Run it only for approved binaries. Keep one private state directory per submission, separate from the release output. The packager creates it with mode `0700`.

```sh
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')
state=".audit/notary-$version"
python3 -B scripts/package.py inputs macos-arm64 --own-tools target/own-tools \
  --out dist/native/macos-arm64 --sign-macos --apple-identity "$identity" \
  --apple-keychain-profile "$profile" --sign-state-dir "$state" &&
python3 -B scripts/smoke.py "dist/native/macos-arm64/bloody-tools-$version-macos-arm64.tar.gz" \
  --expect-signed "$identity" --receipt dist/native/macos-arm64.json
```

Each binary needs the expected Developer ID signature, Hardened Runtime and a secure timestamp. The packager checks Apple's acceptance, submission ID and ZIP digest. The portable tarball contains the same executable bytes. The Mac smoke test checks Apple's ticket for each program. Allow network access for that check. A standalone command-line binary or tarball cannot carry a stapled ticket.

### Recover an interrupted submission

Keep `signed.zip` and `submission.json` together in the private directory. Reuse the recorded submission ID. If the response was lost before an ID could be saved, use `xcrun notarytool history --keychain-profile "$profile"` and compare the candidate's log digest with the saved ZIP's SHA-256. If you cannot identify the job, stop and reconcile it with Apple. A new state directory could send the same files twice.

Rerun the same packaging command with `--resume-submission-id "$id"` and unchanged inputs. Recovery verifies the preserved ZIP and asks Apple about that job without signing or uploading again. If Apple rejected the submission, inspect its log privately and correct the cause before requesting a new submission.

## Linux x86-64

Linux uses checksums and a native smoke test. It makes no publisher signature claim.

```sh
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')
python3 -B scripts/package.py inputs linux-x86_64 --own-tools target/own-tools --out dist/native/linux-x86_64 &&
python3 -B scripts/smoke.py "dist/native/linux-x86_64/bloody-tools-$version-linux-x86_64.tar.gz" \
  --receipt dist/native/linux-x86_64.json
```

## Assemble the downloads

Check each command's exit status. The smoke test verifies the original files before running the installer against a temporary local download URL. It writes a receipt only when the install checks succeed and the manifest still matches. Client registration checks require the corresponding client on the host.

Transfer each platform directory and its sibling JSON receipt to one trusted `dist/native` directory over an authenticated channel. Each directory must contain its archive, both installers and its own `SHA256SUMS`. Receipts record local test results and bind those results to the manifest. Anyone with write access can replace them, so accept them only from the trusted test hosts.

```sh
python3 -B scripts/assemble_release.py dist/native --out dist/verified
```

The default command requires Authenticode. For the 0.8.0 Windows checksum policy, append `--allow-unsigned-windows`. The new directory contains the three original archives, the Windows installer, the Linux host's shell installer, and a fresh `SHA256SUMS` for those five files. Check the list with `sha256sum -c SHA256SUMS` from that directory on Linux. Keep receipts, submission state, and credentials private. Assembly does not publish anything.

Stage the separate Windows [Firecrawl package](scrape.md#get-firecrawl-blood) alongside those files for 0.8.0. Add its SHA-256 to the manifest. Recheck the full manifest, upload the files to a draft, and compare the downloaded copies with the local originals before publication. Immutable releases lock the tag and assets at publication. [Verify the signed release and each asset](downloads.md#verify-a-download) after publication.

For offline regression checks, run `scripts/test_package.py`, `scripts/test_signing.py` and `scripts/test_assemble_release.py` with Python. The tests simulate signing responses. Only the native commands above establish real signing and notarization results.
