param([string]$Source = 'https://github.com/wells1225/brisk/releases/download/v0.5.0')

$ErrorActionPreference = 'Stop'
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($env:OS -ne 'Windows_NT' -or $arch -ne 'AMD64') {
    throw 'This installer needs Windows x64.'
}

$archive = 'brisk-0.5.0-windows-x64.zip'
$base = Join-Path $env:LOCALAPPDATA 'Brisk'
$dest = Join-Path $base '0.5.0'
if (Test-Path -LiteralPath $dest) { throw "Already present at $dest. Keep or move that directory first." }
$stage = Join-Path $base ([Guid]::NewGuid().ToString())
$payload = Join-Path $stage 'payload'
[void][IO.Directory]::CreateDirectory($stage)
try {
    foreach ($name in @('SHA256SUMS', $archive)) {
        $file = Join-Path $stage $name
        if ($Source.StartsWith('https://')) {
            Invoke-WebRequest -UseBasicParsing -Uri "$Source/$name" -OutFile $file
        } else {
            Copy-Item -LiteralPath (Join-Path $Source $name) -Destination $file
        }
    }
    $pattern = '^([a-f0-9]{64})\s+\*?' + [regex]::Escape($archive) + '$'
    $lines = @(Get-Content -LiteralPath (Join-Path $stage 'SHA256SUMS') | Where-Object { $_ -match $pattern })
    $zip = Join-Path $stage $archive
    $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    if ($lines.Count -ne 1 -or $lines[0].Substring(0, 64) -ne $actual) {
        throw "Missing, repeated or incorrect SHA-256 for $archive."
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $payload
    foreach ($exe in @('brisk','blood\bcsv','blood\btoml','blood\bsort','blood\bjq','blood\blood-browser')) {
        if (-not (Test-Path -LiteralPath (Join-Path $payload "$exe.exe") -PathType Leaf)) {
            throw "Missing $exe.exe"
        }
    }
    [IO.Directory]::Move($payload, $dest)
} finally {
    if ((Split-Path -Parent ([IO.Path]::GetFullPath($stage))) -eq [IO.Path]::GetFullPath($base)) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
Write-Output 'From your project, run this in PowerShell.'
Write-Output '& "$env:LOCALAPPDATA\Brisk\0.5.0\brisk.exe" setup'
