# Saved as UTF-8 with BOM: Windows PowerShell 5.1 reads files without BOM in the ANSI code page
# and would garble the umlauts it writes into THIRD_PARTY_NOTICES.txt.
#
# Builds vidconfer.exe in release mode and packs it with Velopack into a per-user installer:
# Setup.exe installs to %LOCALAPPDATA%\VidConfer without administrator rights, adds a Start
# menu entry and an entry under "Apps" in the Windows settings for uninstalling.
#
#   powershell -ExecutionPolicy Bypass -File native\client\scripts\build-installer.ps1 `
#       [-Version 0.1.0] [-Output C:\dev\vidconfer\installer] [-SignParams "..."] `
#       [-Channel win] [-UploadDir C:\dev\vidconfer\upload\windows]
#
# Requirements: Rust (rustup, MSVC target), Visual Studio 2022 C++ tools, the .NET 8 SDK
# (for the pinned Velopack CLI `vpk`, see .config/dotnet-tools.json) and libwebrtc fetched with
# scripts/fetch-libwebrtc.mjs (or LK_CUSTOM_WEBRTC). Build output goes to CARGO_TARGET_DIR if set.
#
# Code signing is prepared, not active: pass -SignParams with signtool parameters, e.g.
#   -SignParams '/fd sha256 /tr http://timestamp.digicert.com /td sha256 /sha1 <Fingerabdruck>'
# Velopack then signs vidconfer.exe, its update helper and Setup.exe. See README.md.
#
# Updates (the app checks once per start, see crates/vidconfer-app/src/update.rs):
# - -Channel names the update channel (default "win"); an installed app only sees releases of
#   its own channel (releases.<channel>.json). Keep the default for normal releases.
# - -UploadDir copies the release into a folder laid out for a static web server, merging with
#   the releases already there (`vpk upload local`, nothing leaves this computer):
#   releases.<channel>.json, RELEASES, VidConfer-<version>-full.nupkg (and -delta.nupkg),
#   VidConfer-win-Setup.exe, VidConfer-win-Portable.zip. Copy that folder's content to e.g.
#   https://video.if-schule.de/downloads/windows/ and start the app with
#   VIDCONFER_UPDATE_URL=https://video.if-schule.de/downloads/windows/ (or the setting
#   "updateUrl") to use it.
# - GitHub releases (the app's default source) are created with, by hand and never by this
#   script, a token with "contents: write" for the repository:
#     cd native\client
#     dotnet vpk upload github --outputDir <Output>\Releases --channel win `
#       --repoUrl https://github.com/henningmattes/VidConfer --token <TOKEN> `
#       --releaseName "VidConfer für Windows <Version>" --tag windows-v<Version>
#   Without --publish the release stays a draft, which the app does not see (anonymous API
#   requests list published releases only); publish it on GitHub after checking it.
param(
    [string]$Version = "0.1.0",
    [string]$Output = "",
    [string]$SignParams = "",
    [string]$Channel = "",
    [string]$UploadDir = ""
)
$ErrorActionPreference = "Stop"
$client = Resolve-Path (Join-Path $PSScriptRoot "..")
$repo = Resolve-Path (Join-Path $client "..\..")
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $client "target" }
if (-not $Output) { $Output = Join-Path $target "installer" }
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$env:DOTNET_CLI_TELEMETRY_OPTOUT = "1"
$env:DOTNET_NOLOGO = "1"

Push-Location $client
try {
    # The cargo configuration (libwebrtc path, compiler flags) is read from this directory.
    cargo build --release -p vidconfer-app
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    $publish = Join-Path $Output "publish"
    if (Test-Path $publish) { Remove-Item -Recurse -Force $publish }
    New-Item -ItemType Directory -Force $publish | Out-Null
    Copy-Item (Join-Path $target "release\vidconfer.exe") $publish
    Copy-Item (Join-Path $repo "LICENSE") (Join-Path $publish "LICENSE.txt")
    Copy-Item (Join-Path $repo "NOTICE") (Join-Path $publish "NOTICE.txt")

    # Licences of everything compiled into vidconfer.exe: the Rust crates (from cargo
    # metadata) and LiveKit's prebuilt libwebrtc with its own third-party notices.
    $metadata = cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
    $lines = @("Drittanbieter-Komponenten in VidConfer für Windows $Version", "",
        "Rust-Crates (Name, Version, Lizenz):")
    foreach ($p in ($metadata.packages | Sort-Object name, version)) {
        if ($p.source) { $lines += "  $($p.name) $($p.version): $($p.license)" }
    }
    $lines += @("", "libwebrtc (LiveKit-Build webrtc-a6e4448, BSD-3-Clause und weitere, Lizenztext folgt):", "")
    $webrtcDir = if ($env:LK_CUSTOM_WEBRTC) { $env:LK_CUSTOM_WEBRTC } else { Join-Path $client "target\webrtc\win-x64-release" }
    $webrtcLicense = Join-Path $webrtcDir "LICENSE.md"
    $text = ($lines -join "`r`n") + "`r`n" + (Get-Content -Raw $webrtcLicense)
    [IO.File]::WriteAllText((Join-Path $publish "THIRD_PARTY_NOTICES.txt"), $text, (New-Object Text.UTF8Encoding $false))

    dotnet tool restore | Out-Null
    $arguments = @("vpk", "pack",
        "--packId", "VidConfer",
        "--packVersion", $Version,
        "--packDir", $publish,
        "--mainExe", "vidconfer.exe",
        "--packTitle", "VidConfer",
        "--packAuthors", "VidConfer",
        "--icon", (Join-Path $client "crates\vidconfer-app\assets\vidconfer.ico"),
        "--shortcuts", "StartMenuRoot",
        "--outputDir", (Join-Path $Output "Releases"))
    if ($SignParams) { $arguments += @("--signParams", $SignParams) }
    if ($Channel) { $arguments += @("--channel", $Channel) }
    dotnet @arguments
    if ($LASTEXITCODE -ne 0) { throw "vpk pack failed" }
    Get-ChildItem (Join-Path $Output "Releases") | Select-Object Name, Length | Format-Table -AutoSize

    if ($UploadDir) {
        # A local copy in the layout of the update server; no network access.
        New-Item -ItemType Directory -Force $UploadDir | Out-Null
        $upload = @("vpk", "upload", "local", "--outputDir", (Join-Path $Output "Releases"), "--path", $UploadDir)
        if ($Channel) { $upload += @("--channel", $Channel) }
        dotnet @upload
        if ($LASTEXITCODE -ne 0) { throw "vpk upload local failed" }
        Write-Host "Ready for the update server (copy the content of $UploadDir):"
        Get-ChildItem $UploadDir | Select-Object Name, Length | Format-Table -AutoSize
    }
} finally {
    Pop-Location
}
