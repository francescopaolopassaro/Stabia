# Installs the latest Stabia release for Windows x64, checking its SHA-256.
# Usage: powershell -ExecutionPolicy Bypass -File install.ps1 [-Folder C:\tools\stabia]
param([string]$Folder = (Join-Path $env:LOCALAPPDATA 'Programs\Stabia'))
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$asset = 'stabia-windows-x86_64.exe'
$base = 'https://github.com/francescopaolopassaro/Stabia/releases/latest/download'
$work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    Invoke-WebRequest "$base/$asset" -OutFile (Join-Path $work $asset) -UseBasicParsing
    Invoke-WebRequest "$base/SHA256SUMS" -OutFile (Join-Path $work 'SHA256SUMS') -UseBasicParsing
    $line = Get-Content (Join-Path $work 'SHA256SUMS') | Where-Object { $_ -match ('\s\*?' + [regex]::Escape($asset) + '$') } | Select-Object -First 1
    if (-not $line) { throw "No checksum for $asset." }
    $wanted = ($line -split '\s+')[0]
    $got = (Get-FileHash (Join-Path $work $asset) -Algorithm SHA256).Hash
    if ($got -ne $wanted) { throw 'The checksum does not match: nothing installed.' }
    New-Item -ItemType Directory -Force -Path $Folder | Out-Null
    Move-Item -Force (Join-Path $work $asset) (Join-Path $Folder 'stabia.exe')
}
finally { Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue }
Write-Host "Installed $Folder\stabia.exe"
$path = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($path -split ';') -notcontains $Folder) { Write-Host "Add $Folder to your PATH." }
