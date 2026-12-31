# Bloody Tools downloads

This project is changing its name from Brisk to Bloody Tools. The published 0.7.0 archives and installers still use the Brisk name, including the `brisk` command. The 0.8 or 1.0 release will switch the published downloads over to Bloody Tools.

## Bloody Tools 0.7.0

Choose the installer for a guided setup or the archive for a portable copy. Both include the data tools, Blood Browser, and the Memory, Thinking, and Time servers. Apple Silicon requires [macOS 15 or later](apple-silicon.md).

| Platform | Bloody Tools with Blood tools | Installer |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/bloody-tools-0.7.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/install.ps1) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/bloody-tools-0.7.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/install.sh) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/bloody-tools-0.7.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.7.0.zip) · [Source tar.gz](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.7.0.tar.gz) · [Release notes](https://github.com/wells1225/bloody-tools/releases/tag/v0.7.0)

The Mac programs have Apple Developer ID signatures and notarization. The Windows ZIP and installer have no Authenticode signature. Windows can show an unknown publisher.

For `bloody-tools scrape`, get the separate [Firecrawl Blood ZIP for Windows](https://github.com/wells1225/bloody-tools/releases/download/v0.7.0/firecrawl-blood-0.5.0-windows-x64.zip) or the [Mac and Linux downloads](scrape.md#get-firecrawl-blood). Bloody Tools does not start Firecrawl unless you enable it.

## Source builds

Download the latest code on `main` as a [ZIP](https://github.com/wells1225/bloody-tools/archive/refs/heads/main.zip) or [tar.gz](https://github.com/wells1225/bloody-tools/archive/refs/heads/main.tar.gz). For a specific release, choose the source link under its version.

Follow the [build instructions](build.md) for Bloody Tools and the Blood programs. To install a local build, [pass the package directory](build.md#assemble-and-test-a-release) to the installer.

## Verify a download

For 0.7.0, use a recent [GitHub CLI](https://cli.github.com/) to verify the signed release record and the file you downloaded. Replace the filename with the exact name of your archive, installer, or checksum file. Stop if either command fails.

```sh
gh release verify v0.7.0 --repo wells1225/bloody-tools
gh release verify-asset v0.7.0 bloody-tools-0.7.0-windows-x64.zip --repo wells1225/bloody-tools
```

GitHub's attestation binds the release assets to the tag and commit. It does not give Windows a verified publisher. The source archives that GitHub generates and software hosted in other repositories are outside this attestation.

### Compare the checksum

Download the file and `SHA256SUMS` from the same release. Run the command for your system in the download folder. Replace the example filename if you chose a different file.

| System | Command |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath .\bloody-tools-0.7.0-windows-x64.zip` |
| macOS | `shasum -a 256 bloody-tools-0.7.0-macos-arm64.tar.gz` |
| Linux | `sha256sum bloody-tools-0.7.0-linux-x86_64.tar.gz` |

Compare the full result with the entry for that filename. Ignore letter case. If the values differ, stop before opening the file. GitHub's automatic source archives have no entry in the release checksum file.

## Older releases

### Bloody Tools 0.6.0

This release introduced `bloody-tools switch`. Mac programs in 0.6.0 lack Developer ID signing and notarization. The Windows programs lack Authenticode signatures.

| Platform | Bloody Tools with Blood tools | Installer |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/bloody-tools-0.6.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/install.ps1) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/bloody-tools-0.6.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/install.sh) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/bloody-tools-0.6.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.6.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.6.0.zip) · [Source tar.gz](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.6.0.tar.gz) · [Release notes](https://github.com/wells1225/bloody-tools/releases/tag/v0.6.0)

### Bloody Tools 0.5.0

This version includes four Blood data utilities and Blood Browser.

| Platform | Bloody Tools with Blood tools | Installer |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/bloody-tools-0.5.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/install.ps1) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/bloody-tools-0.5.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/install.sh) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/bloody-tools-0.5.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.5.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.5.0.zip) · [Source tar.gz](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.5.0.tar.gz) · [Release notes](https://github.com/wells1225/bloody-tools/releases/tag/v0.5.0)

### Bloody Tools 0.4.0

Bloody Tools 0.4.0 and 0.3.0 package the data tools and browser separately. Use files for the same platform and release. On Apple Silicon, both add-ons require macOS 15 or later.

| Platform | Bloody Tools | Blood data 0.3.0 | Blood Browser 0.1.12 |
| --- | --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/bloody-tools-0.4.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-data-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-browser-0.1.12-windows-x64.zip) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/bloody-tools-0.4.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-data-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-browser-0.1.12-macos-arm64.tar.gz) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/bloody-tools-0.4.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-data-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/blood-browser-0.1.12-linux-x86_64.tar.gz) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.4.0/bloody-tools-0.4.0-source.zip) · [Release notes](https://github.com/wells1225/bloody-tools/releases/tag/v0.4.0)

### Bloody Tools 0.3.0

| Platform | Bloody Tools | Blood data 0.3.0 | Blood Browser 0.1.12 |
| --- | --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/bloody-tools-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-data-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-browser-0.1.12-windows-x64.zip) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/bloody-tools-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-data-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-browser-0.1.12-macos-arm64.tar.gz) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/bloody-tools-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-data-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/blood-browser-0.1.12-linux-x86_64.tar.gz) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.3.0/bloody-tools-0.3.0-source.zip) · [Release notes](https://github.com/wells1225/bloody-tools/releases/tag/v0.3.0)
