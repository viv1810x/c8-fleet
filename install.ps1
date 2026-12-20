# Fleet Agent for Windows: lets the Fleet app see and control this PC.
#
#   irm https://github.com/viv1810x/c8-fleet/releases/latest/download/install.ps1 | iex
#
# Run it in PowerShell as yourself (not as administrator). It puts three small programs in
# %LOCALAPPDATA%\Programs\Fleet Agent, starts the agent, and makes it start when you sign in.
# Windows asks once for permission to open the firewall for it.
#
# To remove it again:
#   & ([scriptblock]::Create((irm https://github.com/viv1810x/c8-fleet/releases/latest/download/install.ps1))) -Uninstall
param([switch]$Uninstall)

# Everything runs inside its own block, so the settings below do not stay behind in your PowerShell window.
& {
param([bool]$Uninstall)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # the progress bar makes downloads many times slower
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Base = if ($env:FLEET_BASE) { $env:FLEET_BASE } else { 'https://github.com/viv1810x/c8-fleet/releases/latest/download' }
$Zip = 'fleet-agent-windows-x64.zip'
$Dir = Join-Path $env:LOCALAPPDATA 'Programs\Fleet Agent'

function Set-UserPath([bool]$Add) {
    $parts = @([Environment]::GetEnvironmentVariable('Path', 'User') -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ne $Dir) })
    if ($Add) { $parts += $Dir }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}

if ($Uninstall) {
    if (Test-Path "$Dir\fleet-agent.exe") { & "$Dir\fleet-agent.exe" uninstall-service }
    Get-Process fleet-agentw, fleet-agent -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    if (Test-Path $Dir) { Remove-Item -Recurse -Force $Dir }
    Set-UserPath $false
    Write-Host "Fleet Agent is removed. Its pairing key is kept in $env:APPDATA\fleet-agent; delete that folder too if you want it gone."
    return
}

if (-not [Environment]::Is64BitOperatingSystem) { throw 'Fleet Agent needs 64-bit Windows.' }

$Tmp = Join-Path ([IO.Path]::GetTempPath()) ("fleet-agent-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Tmp | Out-Null
try {
    Write-Host 'Downloading Fleet Agent...'
    if (Test-Path $Base) {
        # a folder on this PC (used for testing)
        Copy-Item (Join-Path $Base $Zip) $Tmp
        Copy-Item (Join-Path $Base "$Zip.sha256") $Tmp
    } else {
        Invoke-WebRequest -UseBasicParsing "$Base/$Zip" -OutFile "$Tmp\$Zip"
        Invoke-WebRequest -UseBasicParsing "$Base/$Zip.sha256" -OutFile "$Tmp\$Zip.sha256"
    }
    $want = ((Get-Content "$Tmp\$Zip.sha256" -Raw).Trim() -split '\s+')[0].ToLower()
    $got = (Get-FileHash -Algorithm SHA256 "$Tmp\$Zip").Hash.ToLower()
    if ($want -ne $got) { throw 'The download does not match its checksum. Nothing was installed; try again.' }

    # an update: stop the running agent so its files can be replaced
    Get-Process fleet-agentw, fleet-agent -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    Expand-Archive -Force -Path "$Tmp\$Zip" -DestinationPath $Dir
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}

Set-UserPath $true
if (($env:Path -split ';') -notcontains $Dir) { $env:Path = "$env:Path;$Dir" }

& "$Dir\fleet-agent.exe" install-service
if ($LASTEXITCODE -ne 0) { throw 'Fleet Agent was installed but could not be started.' }

Write-Host ''
Write-Host 'To add this PC to Fleet, run:  fleet-qr'
Write-Host 'and scan the code with the Fleet app on your phone (Add, then Scan a QR code).'
} $Uninstall.IsPresent
