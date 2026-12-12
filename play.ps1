#Requires -Version 5.1
<#
.SYNOPSIS
    Starts the local Frontier Docker server stack and opens the all-in-one Frontier Launcher
    (with patched Xenia already embedded).
#>
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $Root

$Repo = if ($env:FRONTIER_REPO) { $env:FRONTIER_REPO } else { "alien-life/frontier" }
$Port = if ($env:FRONTIER_CONTROL_PORT) { $env:FRONTIER_CONTROL_PORT } else { "8360" }
$ControlUrl = "http://127.0.0.1:$Port"
$AssetName = "frontier-launcher-windows-x64.exe"
$BinDir = Join-Path $Root "bin"
$BinLauncher = Join-Path $BinDir "frontier-launcher.exe"

Write-Host "==> Checking Docker..." -ForegroundColor Cyan
try {
    docker info *> $null
    if ($LASTEXITCODE -ne 0) { throw "docker info failed" }
} catch {
    Write-Host "Docker does not appear to be running. Please start Docker Desktop and re-run play.bat." -ForegroundColor Red
    exit 1
}

# The released server image is downloaded; the image is built from this source tree instead when FRONTIER_BUILD=1 is set,
# or when the download is not possible (no release yet, no network).
$BuildFiles = @("-f", "docker-compose.yml", "-f", "docker-compose.build.yml")
$FromSource = ($env:FRONTIER_BUILD -eq "1")
if (-not $FromSource) {
    docker compose pull --quiet *> $null
    if ($LASTEXITCODE -ne 0) {
        Write-Host "==> The released server image could not be downloaded: building it from this source tree." -ForegroundColor Yellow
        $FromSource = $true
    }
}
if ($FromSource) {
    Write-Host "==> Building the server image from this source tree (several minutes the first time)..." -ForegroundColor Cyan
    docker compose @BuildFiles up -d --build
} else {
    Write-Host "==> Starting Frontier server stack..." -ForegroundColor Cyan
    docker compose up -d
}
if ($LASTEXITCODE -ne 0) {
    Write-Host "docker compose up failed." -ForegroundColor Red
    exit $LASTEXITCODE
}

Write-Host "==> Waiting for local server at $ControlUrl..." -ForegroundColor Cyan
$Ready = $false
for ($i = 0; $i -lt 60; $i++) {
    try {
        $resp = Invoke-RestMethod -Uri "$ControlUrl/api/launcher/connect" -TimeoutSec 2
        if ($resp.server_ready -and $resp.gateway_key) {
            $Ready = $true
            break
        }
    } catch {}
    Start-Sleep -Seconds 1
}
if (-not $Ready) {
    Write-Host "Server did not become ready within 60s. Check 'docker compose logs'." -ForegroundColor Red
    exit 1
}
Write-Host "==> Server and gateway are ready." -ForegroundColor Green

function Find-Launcher {
    $downloads = Join-Path $env:USERPROFILE "Downloads"
    $desktop = Join-Path $env:USERPROFILE "Desktop"
    $candidates = @(
        $BinLauncher,
        (Join-Path $Root $AssetName),
        (Join-Path $Root "frontier-launcher.exe"),
        (Join-Path $Root "frontier.exe"),
        (Join-Path $downloads $AssetName),
        (Join-Path $downloads "frontier-launcher.exe"),
        (Join-Path $desktop $AssetName),
        (Join-Path $desktop "frontier-launcher.exe"),
        (Join-Path $Root "launcher\target\release\frontier-launcher.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path $c) { return $c }
    }
    return $null
}

# A downloaded launcher must match the checksum its release publishes (SHA256SUMS.txt); anything else is deleted.
function Test-Download([string]$File) {
    $sumsFile = Join-Path $BinDir "SHA256SUMS.txt"
    Remove-Item -Force $sumsFile -ErrorAction SilentlyContinue
    try {
        Invoke-WebRequest -Uri "https://github.com/$Repo/releases/latest/download/SHA256SUMS.txt" -OutFile $sumsFile -UseBasicParsing
    } catch {
        if (Get-Command gh -ErrorAction SilentlyContinue) {
            gh release download --repo $Repo --pattern "SHA256SUMS.txt" --dir $BinDir --clobber *> $null
        }
    }
    $want = $null
    if (Test-Path $sumsFile) {
        foreach ($line in Get-Content $sumsFile) {
            $parts = $line -split '\s+', 2
            if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq $AssetName) { $want = $parts[0].ToLower(); break }
        }
        Remove-Item -Force $sumsFile -ErrorAction SilentlyContinue
    }
    $got = (Get-FileHash -Algorithm SHA256 -Path $File).Hash.ToLower()
    if (-not $want) {
        Write-Host "The release has no checksum for $AssetName (SHA256SUMS.txt): not running the download." -ForegroundColor Red
        return $false
    }
    if ($want -ne $got) {
        Write-Host "Checksum mismatch for ${AssetName}: the release says $want, the download is $got. Not running it." -ForegroundColor Red
        return $false
    }
    Write-Host "    Checksum OK ($got)"
    return $true
}

$Launcher = Find-Launcher

if (-not $Launcher) {
    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
    $DownloadUrl = "https://github.com/$Repo/releases/latest/download/$AssetName"
    Write-Host "==> Downloading all-in-one Frontier Launcher (emulator embedded)..." -ForegroundColor Cyan
    $Downloaded = $false
    try {
        Invoke-WebRequest -Uri $DownloadUrl -OutFile "$BinLauncher.tmp" -UseBasicParsing
        if (-not (Test-Download "$BinLauncher.tmp")) {
            Remove-Item -Force "$BinLauncher.tmp" -ErrorAction SilentlyContinue
            exit 1
        }
        Move-Item -Force "$BinLauncher.tmp" $BinLauncher
        $Downloaded = $true
    } catch {
        Remove-Item -Force "$BinLauncher.tmp" -ErrorAction SilentlyContinue
        if (Get-Command gh -ErrorAction SilentlyContinue) {
            Write-Host "    Direct download unavailable (private repo?); trying GitHub CLI..." -ForegroundColor Yellow
            gh release download --repo $Repo --pattern $AssetName --dir $BinDir --clobber *> $null
            $ghFile = Join-Path $BinDir $AssetName
            if ($LASTEXITCODE -eq 0 -and (Test-Path $ghFile)) {
                if (-not (Test-Download $ghFile)) {
                    Remove-Item -Force $ghFile -ErrorAction SilentlyContinue
                    exit 1
                }
                Move-Item -Force $ghFile $BinLauncher
                $Downloaded = $true
            }
        }
    }
    if ($Downloaded) {
        $Launcher = $BinLauncher
    }
}

if (-not $Launcher) {
    $XeniaPath = $env:FRONTIER_XENIA_BIN
    if (-not $XeniaPath) {
        foreach ($xc in @((Join-Path $BinDir "xenia.exe"), (Join-Path $Root "xenia.exe"))) {
            if (Test-Path $xc) { $XeniaPath = $xc; break }
        }
    }
    if ($XeniaPath -and (Test-Path $XeniaPath) -and (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host "==> Building all-in-one Frontier Launcher with embedded $XeniaPath..." -ForegroundColor Cyan
        $env:FRONTIER_XENIA_BIN = $XeniaPath
        Push-Location (Join-Path $Root "launcher")
        try {
            cargo build --release -p frontier-launcher
            if ($LASTEXITCODE -eq 0) {
                New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
                Copy-Item -Force "target\release\frontier-launcher.exe" $BinLauncher
                $Launcher = $BinLauncher
            }
        } finally {
            Pop-Location
        }
    }
}

if (-not $Launcher) {
    Write-Host ""
    Write-Host "Server is running at $ControlUrl, but Frontier Launcher could not be downloaded automatically." -ForegroundColor Yellow
    Write-Host "  (If this repo is still private, download '$AssetName' from GitHub Releases and double-click it directly — no folder move needed.)"
    Write-Host "  Releases: https://github.com/$Repo/releases/latest"
    exit 1
}

Write-Host "==> Launching $Launcher..." -ForegroundColor Green
$env:FRONTIER_SITE = $ControlUrl
Start-Process -FilePath $Launcher
