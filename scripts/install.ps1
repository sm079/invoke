<#
.SYNOPSIS
Installs (or updates) Invoke for the current user.

.DESCRIPTION
Builds the release binaries, copies them to %LOCALAPPDATA%\Programs\Invoke,
points INVOKE_HOME at the home folder, puts the programs and the terminal
shims on the user PATH, downloads the pinned tools, makes Invoke start with
Windows and starts it. Safe to run again after pulling changes.

.PARAMETER HomeFolder
The home folder. Defaults to the repository's home folder; created with the
starter commands if it doesn't exist.

.EXAMPLE
pwsh -File scripts\install.ps1
#>
param(
    [string]$HomeFolder = (Join-Path $PSScriptRoot '..\home'),
    [switch]$NoBuild,
    [switch]$NoAutostart,
    [switch]$NoToolSync
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..')
$dest = Join-Path $env:LOCALAPPDATA 'Programs\Invoke'
$exes = 'invoke.exe', 'invokew.exe', 'invoke-shim.exe'

function Step($text) { Write-Host "-> $text" }

if (-not $NoBuild) {
    Step 'Building release binaries'
    Push-Location $repo
    try {
        cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
}

$running = Get-Process invokew -ErrorAction SilentlyContinue
if ($running) {
    Step 'Stopping the running app'
    $cli = Join-Path $dest 'invoke.exe'
    if (Test-Path $cli) { & $cli run invoke.quit *> $null }
    $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    Get-Process invokew -ErrorAction SilentlyContinue | Stop-Process -Force
}

Step "Copying programs to $dest"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
foreach ($exe in $exes) {
    # Windows can keep an exe locked for a moment after its process exits.
    for ($try = 1; ; $try++) {
        try {
            Copy-Item (Join-Path $repo "target\release\$exe") $dest -Force -ErrorAction Stop
            break
        } catch {
            if ($try -ge 20) { throw }
            Start-Sleep -Milliseconds 250
        }
    }
}

$HomeFolder = [IO.Path]::GetFullPath($HomeFolder)
Step "INVOKE_HOME = $HomeFolder"
[Environment]::SetEnvironmentVariable('INVOKE_HOME', $HomeFolder, 'User')
$env:INVOKE_HOME = $HomeFolder

# Read PATH unexpanded so %VARIABLES% in it survive the rewrite.
$key = Get-Item 'HKCU:\Environment'
$userPath = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$parts = $userPath -split ';' | Where-Object { $_ }
if (-not ($parts | Where-Object { $_.TrimEnd('\') -ieq $dest.TrimEnd('\') })) {
    Step "Adding $dest to your PATH"
    [Microsoft.Win32.Registry]::SetValue('HKEY_CURRENT_USER\Environment', 'Path', (($parts + $dest) -join ';'), 'ExpandString')
}
$env:PATH = "$dest;$env:PATH"
$invoke = Join-Path $dest 'invoke.exe'

if (-not (Test-Path $HomeFolder)) {
    Step 'Creating a starter home folder'
    & $invoke init
}

Step 'Checking the home folder'
& $invoke check
if ($LASTEXITCODE -ne 0) { Write-Warning 'The home folder has problems (listed above); Invoke will skip those files.' }

if (-not $NoToolSync) {
    Step 'Downloading pinned tools'
    & $invoke tools sync
    if ($LASTEXITCODE -ne 0) { Write-Warning 'Some tools could not be downloaded (listed above).' }
}

Step 'Creating terminal shims'
& $invoke shims --path

if (-not $NoAutostart) {
    Step 'Starting with Windows'
    Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Invoke' -Value ('"{0}"' -f (Join-Path $dest 'invokew.exe'))
}

Step 'Starting Invoke'
Start-Process (Join-Path $dest 'invokew.exe')
Write-Host "Done. Open a new terminal for the PATH changes; the palette is on its hotkey."
