param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    $CargoToml = Get-Content -Path (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine workspace version from Cargo.toml"
    }

    Write-Host "== SoundCloud True Shuffle Desktop v$Version Release Build =="

    if (-not $SkipTests) {
        cargo test --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test --workspace failed with exit code $LASTEXITCODE"
        }
    }

    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release --workspace failed with exit code $LASTEXITCODE"
    }

    $AppExe = Join-Path $RepoRoot "target\release\sc-desktop-player.exe"
    $HelperExe = Join-Path $RepoRoot "target\release\sc-login-helper.exe"
    $License = Join-Path $RepoRoot "LICENSE"
    $IconIco = Join-Path $RepoRoot "packaging\icon.ico"

    if (-not (Test-Path $AppExe)) { throw "Missing $AppExe" }
    if (-not (Test-Path $HelperExe)) { throw "Missing $HelperExe" }

    $DistDir = Join-Path $RepoRoot "dist"
    if (Test-Path $DistDir) {
        Remove-Item -Path $DistDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $DistDir | Out-Null

    $ReadmeTxt = @"
SoundCloud True Shuffle Desktop v$Version
=========================================

Files:
  sc-desktop-player.exe   Main native Rust desktop player (Windows x64)
  sc-login-helper.exe     Ephemeral WebView2 helper for sign-in & Option B actions

Portable Mode:
  When `portable.mode` (or `portable.txt`) is present next to the executables,
  settings, SQLite library, stats, exports, and artwork cache are stored in .\data\.
  Without the marker file, data is stored in %LOCALAPPDATA%\sc-desktop-player\.

Credentials:
  SoundCloud session tokens are always stored encrypted in Windows Credential Manager
  (service: sc-desktop-player).

Project & Updates:
  https://github.com/mrketa/soundcloud-true-shuffle-desktop
"@

    function New-ReleaseZip {
        param(
            [string]$StageName,
            [string]$ZipName,
            [bool]$Portable
        )
        $StageDir = Join-Path $DistDir $StageName
        New-Item -ItemType Directory -Path $StageDir | Out-Null
        Copy-Item $AppExe -Destination $StageDir
        Copy-Item $HelperExe -Destination $StageDir
        if (Test-Path $License) { Copy-Item $License -Destination $StageDir }
        Set-Content -Path (Join-Path $StageDir "README.txt") -Value $ReadmeTxt -Encoding UTF8
        if ($Portable) {
            Set-Content -Path (Join-Path $StageDir "portable.mode") -Value "portable" -Encoding UTF8
        }
        $ZipPath = Join-Path $DistDir $ZipName
        Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -Force
        Remove-Item -Path $StageDir -Recurse -Force
        Write-Host "Created $ZipPath"
    }

    New-ReleaseZip -StageName "stage-portable" -ZipName "SoundCloud-True-Shuffle-Desktop-v$Version-win64-portable.zip" -Portable $true
    New-ReleaseZip -StageName "stage-standard" -ZipName "SoundCloud-True-Shuffle-Desktop-v$Version-win64.zip" -Portable $false

    $IsccCmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    $IsccPath = if ($IsccCmd) {
        $IsccCmd.Source
    } elseif (Test-Path "C:\Program Files (x86)\Inno Setup 6\ISCC.exe") {
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
    } else {
        $null
    }

    if ($IsccPath -and (Test-Path $IconIco)) {
        Write-Host "Building Inno Setup installer with $IsccPath..."
        & $IsccPath "/DMyAppVersion=$Version" (Join-Path $RepoRoot "packaging\installer.iss")
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC failed with exit code $LASTEXITCODE"
        }
    } else {
        Write-Host "Inno Setup (ISCC.exe) not installed locally; skipping installer .exe."
    }

    $SumsFile = Join-Path $DistDir "SHA256SUMS.txt"
    $SumLines = Get-ChildItem -Path $DistDir -File | Where-Object { $_.Name -ne "SHA256SUMS.txt" } | Sort-Object Name | ForEach-Object {
        $Hash = (Get-FileHash -Path $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$Hash  $($_.Name)"
    }
    Set-Content -Path $SumsFile -Value $SumLines -Encoding UTF8
    Write-Host "Wrote $SumsFile"
}
finally {
    Pop-Location
}
