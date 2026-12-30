# Brisk downloads

## Brisk 0.6.0

Choose the installer for a guided setup or the archive for a portable copy. Both include the data tools, Blood Browser, and the Memory, Thinking, and Time servers. Apple Silicon requires [macOS 15 or later](apple-silicon.md).

| Platform | Brisk with Blood tools | Installer |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.ps1) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.sh) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/brisk/releases/download/v0.6.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/brisk/archive/refs/tags/v0.6.0.zip) · [Source tar.gz](https://github.com/wells1225/brisk/archive/refs/tags/v0.6.0.tar.gz) · [Release notes](https://github.com/wells1225/brisk/releases/tag/v0.6.0)

## Source builds

Download the latest code on `main` as a [ZIP](https://github.com/wells1225/brisk/archive/refs/heads/main.zip) or [tar.gz](https://github.com/wells1225/brisk/archive/refs/heads/main.tar.gz). For a specific release, choose the source link under its version.

Follow the [build instructions](build.md) for Brisk and the Blood programs. To install a local build, [pass the package directory](build.md#assemble-and-test-a-release) to the installer.

## Verify a download

Download the file and `SHA256SUMS` from the same release. Run the command for your system in the download folder. Replace the example filename if you chose a different file.

| System | Command |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath .\brisk-0.6.0-windows-x64.zip` |
| macOS | `shasum -a 256 brisk-0.6.0-macos-arm64.tar.gz` |
| Linux | `sha256sum brisk-0.6.0-linux-x86_64.tar.gz` |

Compare the full result with the entry for that filename. Ignore letter case. If the values differ, stop before opening the file. GitHub's automatic source archives have no entry in the release checksum file.

## Older releases

### Brisk 0.5.0

This version includes four Blood data utilities and Blood Browser.

| Platform | Brisk with Blood tools | Installer |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.5.0/brisk-0.5.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/brisk/releases/download/v0.5.0/install.ps1) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.5.0/brisk-0.5.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.5.0/install.sh) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.5.0/brisk-0.5.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.5.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/brisk/releases/download/v0.5.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/brisk/archive/refs/tags/v0.5.0.zip) · [Source tar.gz](https://github.com/wells1225/brisk/archive/refs/tags/v0.5.0.tar.gz) · [Release notes](https://github.com/wells1225/brisk/releases/tag/v0.5.0)

### Brisk 0.4.0

Brisk 0.4.0 and 0.3.0 package the data tools and browser separately. Use files for the same platform and release. On Apple Silicon, both add-ons require macOS 15 or later.

| Platform | Brisk | Blood data 0.3.0 | Blood Browser 0.1.12 |
| --- | --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.4.0/brisk-0.4.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-data-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-browser-0.1.12-windows-x64.zip) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/brisk-0.4.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-data-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-browser-0.1.12-macos-arm64.tar.gz) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/brisk-0.4.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-data-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.4.0/blood-browser-0.1.12-linux-x86_64.tar.gz) |

[SHA256SUMS](https://github.com/wells1225/brisk/releases/download/v0.4.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/brisk/releases/download/v0.4.0/brisk-0.4.0-source.zip) · [Release notes](https://github.com/wells1225/brisk/releases/tag/v0.4.0)

### Brisk 0.3.0

| Platform | Brisk | Blood data 0.3.0 | Blood Browser 0.1.12 |
| --- | --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.3.0/brisk-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-data-0.3.0-windows-x64.zip) | [ZIP](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-browser-0.1.12-windows-x64.zip) |
| Apple Silicon | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/brisk-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-data-0.3.0-macos-arm64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-browser-0.1.12-macos-arm64.tar.gz) |
| Linux x86-64 | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/brisk-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-data-0.3.0-linux-x86_64.tar.gz) | [tar.gz](https://github.com/wells1225/brisk/releases/download/v0.3.0/blood-browser-0.1.12-linux-x86_64.tar.gz) |

[SHA256SUMS](https://github.com/wells1225/brisk/releases/download/v0.3.0/SHA256SUMS) · [Source ZIP](https://github.com/wells1225/brisk/releases/download/v0.3.0/brisk-0.3.0-source.zip) · [Release notes](https://github.com/wells1225/brisk/releases/tag/v0.3.0)
