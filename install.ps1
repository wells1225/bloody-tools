& {
    param([string]$Source)

    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $version = '0.8.0'
    if (!$Source) { $Source = "https://github.com/wells1225/bloody-tools/releases/download/v$version" }
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($env:OS -ne 'Windows_NT' -or $arch -ne 'AMD64') {
        [Console]::Error.WriteLine('Bloody Tools needs Windows x64.')
        return
    }

    function Test-Bundle($Folder) {
        foreach ($exe in 'bloody-tools','blood\bcsv','blood\btoml','blood\bsort','blood\bjq','blood\bfzf',
                         'blood\bloody-tools-yaml','blood\bloody-tools-markdown','blood\blood-browser',
                         'blood\bloody-tools-memory','blood\bloody-tools-thinking','blood\bloody-tools-time') {
            $file = [IO.FileInfo]::new("$Folder\$exe.exe")
            if (!$file.Exists -or !$file.Length) { return $false }
        }
        return $true
    }

    $base = Join-Path $env:LOCALAPPDATA 'Bloody Tools'
    $dest = Join-Path $base $version
    $archive = "bloody-tools-$version-windows-x64.zip"
    $stage = $null
    $installed = $false
    $failure = "Bloody Tools could not create a temporary folder in $base."
    try {
        if (!(Test-Path -LiteralPath $dest)) {
            $stage = Join-Path $base ([Guid]::NewGuid().ToString())
            $payload = Join-Path $stage 'payload'
            [void][IO.Directory]::CreateDirectory($stage)
            foreach ($name in 'SHA256SUMS', $archive) {
                $failure = "Bloody Tools could not download $name."
                $file = Join-Path $stage $name
                if ($Source -match '^https://|^http://127\.0\.0\.1:') {
                    Invoke-WebRequest -UseBasicParsing -Uri "$Source/$name" -OutFile $file
                } else {
                    Copy-Item -LiteralPath (Join-Path $Source $name) -Destination $file
                }
            }
            $failure = "Bloody Tools could not verify the SHA-256 checksum for $archive."
            $pattern = '^([a-f0-9]{64})\s+\*?' + [regex]::Escape($archive) + '$'
            $lines = @(Get-Content -LiteralPath (Join-Path $stage 'SHA256SUMS') | Where-Object { $_ -match $pattern })
            $zip = Join-Path $stage $archive
            $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
            if ($lines.Count -ne 1 -or $lines[0].Substring(0, 64) -ne $actual) { throw $failure }

            $failure = "Bloody Tools could not unpack $archive."
            Expand-Archive -LiteralPath $zip -DestinationPath $payload
            if (!(Test-Bundle $payload)) { throw $failure }
            $failure = "Bloody Tools could not install to $dest."
            try {
                [IO.Directory]::Move($payload, $dest)
                $installed = $true
            } catch [IO.IOException] {
                if (!(Test-Path -LiteralPath $dest)) { throw }
            }
        }
        if (!(Test-Bundle $dest)) {
            [Console]::Error.WriteLine("The installation is incomplete, so remove $dest and try again.")
            return
        }
    } catch {
        [Console]::Error.WriteLine($failure)
        return
    } finally {
        if ($stage) { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
    }

    if ($installed) { Write-Output "Installed Bloody Tools $version." }
    else { Write-Output "Bloody Tools $version is already installed." }
    Write-Output ('Bloody Tools does not add itself to PATH. To run it in PowerShell, use: & "' + $dest + '\bloody-tools.exe"')
    try {
        $upgrade = & "$dest\bloody-tools.exe" switch --upgrade
        if ($LASTEXITCODE -ne 0) {
            Write-Output 'Bloody Tools is installed. Resolve the upgrade issue and rerun the installer.'
            return
        }
        if ($upgrade) {
            Write-Output $upgrade
            return
        }
        & "$dest\bloody-tools.exe" setup
        if ($LASTEXITCODE -eq 0) { return }
    } catch {
        # A blocked executable needs the same retry command as a failed setup.
    }
    Write-Output 'Bloody Tools is installed. Run this command to try setup again.'
    Write-Output ('& "$env:LOCALAPPDATA\Bloody Tools\' + $version + '\bloody-tools.exe" setup')
} @args
