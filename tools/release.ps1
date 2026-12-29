# Builds, signs and publishes a Porchlight release on git.szehner.com and on GitHub, where the app looks for updates.
#   tools/release.ps1 -Notes notes.md              version from Cargo.toml; "-mN" versions go out as pre-releases
#   tools/release.ps1 -Notes notes.md -DryRun      build, zip and sign only (dist\)
#   tools/release.ps1 -Notes notes.md -NoGitHub    git.szehner.com only; tools/github-upload.ps1 does the rest later
#   tools/release.ps1 -Notes notes.md -Pre         goes out as a pre-release whatever the version is called; take the
#                                                  mark off on both sites once an older copy has updated itself to it
# Run with PowerShell 7 (pwsh). Needs: the release key (tools/release-key.ps1 -New, once), the
# code-signing certificate (tools/codesign.ps1), libmpv-2.dll in ..\porchlight-deps\mpv,
# the Forgejo token in ~/.ssh/forgejo_claude.token (never printed) and the GitHub token (tools/github-upload.ps1 -SetToken).
param([Parameter(Mandatory)] [string]$Notes, [switch]$DryRun, [switch]$NoGitHub, [switch]$Pre, [string]$MpvDir)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $repo
if (-not $MpvDir) { $MpvDir = Join-Path $repo "..\porchlight-deps\mpv" }

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$tag = "v$version"
$isPre = $Pre -or $version.Contains("-")
Write-Host "Porchlight $version ($(if ($isPre) { 'pre-release' } else { 'release' }))"

& (Join-Path $PSScriptRoot "codesign.ps1") -Show  # stops here, before the long build, when the certificate is missing

if (-not $DryRun) {
    if (git status --porcelain) { throw "commit first: the working tree has changes" }
    $head = (git rev-parse HEAD).Trim()
    $remote = (git ls-remote origin refs/heads/main) -split "\s+" | Select-Object -First 1
    if ($remote -ne $head) { throw "push main first (origin/main is $remote, HEAD is $head)" }
    if (-not $NoGitHub) { & (Join-Path $PSScriptRoot "github-upload.ps1") -CheckToken }  # stops here, before the long build
}

cargo test --lib --quiet
if ($LASTEXITCODE) { throw "tests failed" }
# Rust keeps source file names in the program, for panic messages. Left alone, they show this PC's
# user name and folders; these flags shorten them.
$cargoHome = $env:CARGO_HOME ? $env:CARGO_HOME : (Join-Path $HOME ".cargo")
$rustupHome = $env:RUSTUP_HOME ? $env:RUSTUP_HOME : (Join-Path $HOME ".rustup")
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
# when several match, rustc takes the last one, so the widest folder comes first
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$HOME=home"
    "--remap-path-prefix=$rustupHome=rustup"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$repo=porchlight"
) -join [char]0x1f
try { cargo build --release } finally { $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags }
if ($LASTEXITCODE) { throw "build failed" }

# Stops the release when a file holds this PC's user folder or build folder, in ASCII or UTF-16
function Assert-NoLocalPaths([string[]]$files) {
    $paths = (Split-Path $HOME -NoQualifier), (Split-Path $repo -NoQualifier)
    $needles = foreach ($p in $paths) { $p; $p.Replace("\", "/"); $p.Replace("\", "\\") }
    foreach ($file in $files) {
        $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file))
        foreach ($n in $needles) {
            $wide = [Text.Encoding]::Latin1.GetString([Text.Encoding]::Unicode.GetBytes($n))
            if ($text.Contains($n, "OrdinalIgnoreCase") -or $text.Contains($wide, "OrdinalIgnoreCase")) {
                throw "$(Split-Path $file -Leaf) contains a local path: $n"
            }
        }
    }
    Write-Host "no local paths in: $(($files | Split-Path -Leaf) -join ', ')"
}

$dist = Join-Path $repo "dist"
$stage = Join-Path $dist "stage"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target\release\porchlight.exe (Join-Path $stage "Porchlight.exe")  # the name Task Manager shows
# Authenticode, before the hash and the minisign signature. The uninstaller stays unsigned on purpose: a signed
# one needs an unins000.msg next to it, which installs updated from an older version would not have.
& (Join-Path $PSScriptRoot "codesign.ps1") -Sign (Join-Path $stage "Porchlight.exe")
Copy-Item (Join-Path $MpvDir "libmpv-2.dll") $stage
Copy-Item README.md, LICENSE $stage
# The licences of everything inside go into the same file: a new file would stay behind when a copy that was
# updated in the app is uninstalled
node (Join-Path $PSScriptRoot "notices.mjs") (Join-Path $stage "LICENSE")
if ($LASTEXITCODE) { throw "the licences of the libraries are not complete" }
# The uninstaller program goes into the zip too, so that an in-app update can replace the installed one
$iscc = Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
$numeric = ($version -split "-")[0]
$un = Join-Path $dist "uninstaller"
& $iscc /Qp "/DAppVer=$version" "/DFileVer=$numeric" "/DOutDir=$un" (Join-Path $repo "installer\uninstaller.iss")
if ($LASTEXITCODE) { throw "uninstaller build failed" }
Start-Process (Join-Path $un "uninstaller-build.exe") -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=`"$un\app`"" -Wait
Copy-Item (Join-Path $un "app\unins000.exe") (Join-Path $stage "uninstaller.bin")

# everything in the zip; the installer packs the same files
Assert-NoLocalPaths (Get-ChildItem $stage -File).FullName

$zipName = "porchlight-windows-x64.zip"
$zip = Join-Path $dist $zipName
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$zip.sha256" -Value "$hash  $zipName" -NoNewline -Encoding ascii
& (Join-Path $PSScriptRoot "release-key.ps1") -Sign $zip -Version $version
if (-not (Test-Path "$zip.minisig")) { throw "signing failed" }
Write-Host "dist ready: $zipName  sha256 $hash"

# Per-user installer (Inno Setup); version info needs plain numbers
& $iscc /Qp "/DAppVer=$version" "/DFileVer=$numeric" "/DSrcDir=$stage" "/DOutDir=$dist" (Join-Path $repo "installer\porchlight.iss")
if ($LASTEXITCODE) { throw "installer build failed" }
$setup = Join-Path $dist "porchlight-setup-x64.exe"
Assert-NoLocalPaths $setup
& (Join-Path $PSScriptRoot "codesign.ps1") -Sign $setup
$shash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$setup.sha256" -Value "$shash  porchlight-setup-x64.exe" -NoNewline -Encoding ascii
& (Join-Path $PSScriptRoot "release-key.ps1") -Sign $setup -Version $version
if (-not (Test-Path "$setup.minisig")) { throw "signing the installer failed" }
Write-Host "installer ready: sha256 $shash"
if ($DryRun) { return }

$token = (Get-Content (Join-Path $HOME ".ssh\forgejo_claude.token") -Raw).Trim()
$api = "https://git.szehner.com/api/v1/repos/claude/porchlight"
$headers = @{ Authorization = "token $token" }
$body = @{
    tag_name         = $tag
    target_commitish = "main"
    name             = "Porchlight $version"
    body             = [IO.File]::ReadAllText((Resolve-Path $Notes))
    prerelease       = $isPre
    draft            = $false
} | ConvertTo-Json
$rel = Invoke-RestMethod -Method Post -Uri "$api/releases" -Headers $headers -ContentType "application/json; charset=utf-8" -Body ([Text.Encoding]::UTF8.GetBytes($body))
foreach ($f in @($zip, "$zip.sha256", "$zip.minisig", $setup, "$setup.sha256", "$setup.minisig")) {
    $name = Split-Path $f -Leaf
    $form = @{ attachment = Get-Item $f }
    Invoke-RestMethod -Method Post -Uri "$api/releases/$($rel.id)/assets?name=$name" -Headers $headers -Form $form | Out-Null
    Write-Host "uploaded $name"
}
if (-not $NoGitHub) {
    # the mirror also runs by itself, only later
    try { Invoke-RestMethod -Method Post -Uri "$api/push_mirrors-sync" -Headers $headers | Out-Null } catch { Write-Warning "could not start the mirror: $($_.Exception.Message)" }
}
$token = $headers = $null
Write-Host "published: https://git.szehner.com/claude/porchlight/releases/tag/$tag"
if ($NoGitHub) { Write-Host "the app looks for updates on GitHub: run tools\github-upload.ps1 -Version $version" }
else { & (Join-Path $PSScriptRoot "github-upload.ps1") -Version $version -WaitMinutes 10 }
