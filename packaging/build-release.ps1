param(
    [switch]$SkipTests,
    [switch]$RequireInstaller
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression.FileSystem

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
    $VoiceExe = Join-Path $RepoRoot "target\release\sc-dj-voice.exe"
    $DirectMlSource = Join-Path $RepoRoot "target\release\DirectML.dll"
    $License = Join-Path $RepoRoot "LICENSE"
    $ThirdPartyNotices = Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md"
    $IconIco = Join-Path $RepoRoot "packaging\icon.ico"

    foreach ($RequiredExe in @($AppExe, $HelperExe, $VoiceExe)) {
        if (-not (Test-Path -LiteralPath $RequiredExe)) {
            throw "Missing required release binary: $RequiredExe"
        }
    }

    function Resolve-RealFilePath {
        param([string]$Path)
        $Current = $Path
        $Visited = New-Object System.Collections.Generic.HashSet[string]([System.StringComparer]::OrdinalIgnoreCase)
        for ($Hop = 0; $Hop -lt 16; $Hop++) {
            if (-not $Visited.Add($Current)) {
                throw "Circular symlink detected while resolving: $Path"
            }
            $Item = Get-Item -LiteralPath $Current -Force -ErrorAction Stop
            if (-not $Item.LinkType -or $Item.LinkType -eq "HardLink") {
                return $Item.FullName
            }
            $Target = if ($Item.Target -is [array]) { $Item.Target[0] } else { $Item.Target }
            if ([string]::IsNullOrWhiteSpace($Target)) {
                throw "Symlink has empty target: $Current"
            }
            if ([System.IO.Path]::IsPathRooted($Target)) {
                $Current = $Target
            } else {
                $Current = [System.IO.Path]::GetFullPath((Join-Path $Item.DirectoryName $Target))
            }
        }
        throw "Exceeded maximum symlink resolution depth for: $Path"
    }

    $DistDir = Join-Path $RepoRoot "dist"
    if (Test-Path -LiteralPath $DistDir) {
        Remove-Item -LiteralPath $DistDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $DistDir | Out-Null

    $IsccDepsDir = Join-Path $DistDir "_iscc_deps"
    $StagedDirectMl = $null
    $MinDirectMlBytes = 1MB

    try {
        if (Test-Path -LiteralPath $DirectMlSource) {
            New-Item -ItemType Directory -Path $IsccDepsDir | Out-Null
            $ResolvedDirectMl = Resolve-RealFilePath -Path $DirectMlSource
            if (-not (Test-Path -LiteralPath $ResolvedDirectMl)) {
                throw "Resolved DirectML.dll target does not exist: $ResolvedDirectMl"
            }
            $StagedDirectMl = Join-Path $IsccDepsDir "DirectML.dll"
            [System.IO.File]::Copy($ResolvedDirectMl, $StagedDirectMl, $true)
            $DirectMlSize = (Get-Item -LiteralPath $StagedDirectMl).Length
            if ($DirectMlSize -le $MinDirectMlBytes) {
                throw "Dereferenced DirectML.dll is unexpectedly small ($DirectMlSize bytes). Expected > 1 MB."
            }
            Write-Host ("Staged real DirectML.dll ({0:N2} MB) from {1}" -f ($DirectMlSize / 1MB), $ResolvedDirectMl)
        } else {
            Write-Host "Note: target\release\DirectML.dll not found; skipping DirectML.dll packaging."
        }

        $ReadmeTxt = @"
SoundCloud True Shuffle Desktop v$Version
=========================================

Files:
  sc-desktop-player.exe   Main native Rust desktop player (Windows x64)
  sc-login-helper.exe     Ephemeral WebView2 helper for sign-in, Option B actions,
                          and on-demand DRM playback
  sc-dj-voice.exe         Opt-in local neural AI DJ Voice sidecar (0 MB RAM when off)
  DirectML.dll            ONNX Runtime Windows dependency (used by sc-dj-voice.exe)

AI DJ Voice (Opt-In):
  No voice models are bundled in this download. When you enable AI DJ Voice in the
  app, the chosen model is downloaded on demand from HuggingFace into your data
  folder (dj-voice\):
    - Kokoro 82M Studio HD (~88 MB quantized ONNX)
    - KittenTTS Nano Fast Lite (~26 MB int8 ONNX)

Portable Mode:
  When portable.mode (or portable.txt) is present next to the executables,
  settings, SQLite library, stats, exports, artwork cache, and optional AI DJ Voice
  models are stored in .\data\.
  Without the marker file, data is stored in %LOCALAPPDATA%\sc-desktop-player\.

Runtime Requirement:
  On clean Windows installations, install the Microsoft Visual C++ Redistributable
  (x64) if the app or AI DJ Voice sidecar reports a missing VCRUNTIME140/MSVCP140 DLL.

Credentials:
  SoundCloud session tokens are always stored encrypted in Windows Credential Manager
  (service: sc-desktop-player).

License & Notices:
  MIT License — see LICENSE and THIRD_PARTY_NOTICES.md.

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
            Copy-Item -LiteralPath $AppExe -Destination $StageDir
            Copy-Item -LiteralPath $HelperExe -Destination $StageDir
            Copy-Item -LiteralPath $VoiceExe -Destination $StageDir
            if ($StagedDirectMl) {
                [System.IO.File]::Copy($StagedDirectMl, (Join-Path $StageDir "DirectML.dll"), $true)
            }
            if (Test-Path -LiteralPath $License) {
                Copy-Item -LiteralPath $License -Destination $StageDir
            }
            if (Test-Path -LiteralPath $ThirdPartyNotices) {
                Copy-Item -LiteralPath $ThirdPartyNotices -Destination $StageDir
            }
            Set-Content -Path (Join-Path $StageDir "README.txt") -Value $ReadmeTxt -Encoding UTF8
            if ($Portable) {
                Set-Content -Path (Join-Path $StageDir "portable.mode") -Value "portable" -Encoding UTF8
            }
            $ZipPath = Join-Path $DistDir $ZipName
            Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -Force
            Remove-Item -LiteralPath $StageDir -Recurse -Force

            # Verify archive entries and sizes
            $Zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
            try {
                $Entries = @{}
                foreach ($Entry in $Zip.Entries) {
                    $Entries[$Entry.FullName] = $Entry.Length
                }
                foreach ($Req in @("sc-desktop-player.exe", "sc-login-helper.exe", "sc-dj-voice.exe")) {
                    if (-not $Entries.ContainsKey($Req) -or $Entries[$Req] -le 0) {
                        throw "Archive $ZipName is missing non-empty $Req"
                    }
                }
                if ($StagedDirectMl) {
                    if (-not $Entries.ContainsKey("DirectML.dll") -or $Entries["DirectML.dll"] -le $MinDirectMlBytes) {
                        throw "Archive $ZipName has missing or truncated DirectML.dll ($($Entries['DirectML.dll']) bytes)"
                    }
                }
            }
            finally {
                $Zip.Dispose()
            }
            Write-Host "Created and verified $ZipPath"
        }

        New-ReleaseZip -StageName "stage-portable" -ZipName "SoundCloud-True-Shuffle-Desktop-v$Version-win64-portable.zip" -Portable $true
        New-ReleaseZip -StageName "stage-standard" -ZipName "SoundCloud-True-Shuffle-Desktop-v$Version-win64.zip" -Portable $false

        $IsccCmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
        $IsccPath = if ($IsccCmd) {
            $IsccCmd.Source
        } elseif (Test-Path -LiteralPath "C:\Program Files (x86)\Inno Setup 6\ISCC.exe") {
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
        } elseif (Test-Path -LiteralPath "C:\Program Files\Inno Setup 6\ISCC.exe") {
            "C:\Program Files\Inno Setup 6\ISCC.exe"
        } else {
            $null
        }

        if ($IsccPath -and (Test-Path -LiteralPath $IconIco)) {
            Write-Host "Building Inno Setup installer with $IsccPath..."
            $IsccArgs = @("/DMyAppVersion=$Version")
            if ($StagedDirectMl) {
                $IsccArgs += "/DDirectMlPath=$StagedDirectMl"
            }
            $IsccArgs += (Join-Path $RepoRoot "packaging\installer.iss")
            & $IsccPath @IsccArgs
            if ($LASTEXITCODE -ne 0) {
                throw "ISCC failed with exit code $LASTEXITCODE"
            }
            $SetupExe = Join-Path $DistDir "SoundCloud-True-Shuffle-Desktop-v$Version-win64-setup.exe"
            if (-not (Test-Path -LiteralPath $SetupExe) -or (Get-Item -LiteralPath $SetupExe).Length -le 1MB) {
                throw "Expected installer executable missing or unexpectedly small: $SetupExe"
            }
            Write-Host ("Created and verified {0} ({1:N2} MB)" -f $SetupExe, ((Get-Item -LiteralPath $SetupExe).Length / 1MB))
        } elseif ($RequireInstaller) {
            throw "Inno Setup (ISCC.exe) or packaging\icon.ico not found, and -RequireInstaller was specified."
        } else {
            Write-Host "Inno Setup (ISCC.exe) not installed locally; skipping installer .exe."
        }
    }
    finally {
        if (Test-Path -LiteralPath $IsccDepsDir) {
            Remove-Item -LiteralPath $IsccDepsDir -Recurse -Force
        }
    }

    foreach ($RequiredExe in @($AppExe, $HelperExe, $VoiceExe)) {
        if (-not (Test-Path -LiteralPath $RequiredExe)) {
            throw "Post-build verification failed; missing $RequiredExe"
        }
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
