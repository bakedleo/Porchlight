# Copies published Porchlight releases (notes, installer, zip, signatures) from git.szehner.com to GitHub Releases.
# The mirror brings commits and tags to GitHub, but not releases or their files. tools/release.ps1 runs this.
#   tools/github-upload.ps1 -SetToken                            once, and when the token has expired
#   tools/github-upload.ps1                                      the newest full release
#   tools/github-upload.ps1 -Version 1.7.4,1.7.5
#   tools/github-upload.ps1 -DryRun                              downloads and checks only; GitHub is not contacted
# Run with PowerShell 7 (pwsh); needs node. Another repository: -Repo owner/name.
# Token: a fine-grained GitHub token for that one repository with "Contents: Read and write". -SetToken asks for it,
# tries it and keeps it in %USERPROFILE%\.porchlight, encrypted with DPAPI: only this Windows user on this PC can
# read it. $env:GITHUB_TOKEN goes first. It is never printed.
# Safe to run again: it uploads only what is missing. A new release stays a draft until all of its files are there.
param(
    [string]$Repo = "bakedleo/Porchlight",
    [string[]]$Version,
    [switch]$DryRun,
    [switch]$SetToken,
    [switch]$CheckToken,  # only tries the token
    [int]$WaitMinutes = 0,  # how long to wait for the mirror to bring the tag
    [switch]$AllowOld,  # versions before 1.7.4 lack licence texts; those before 1.7.1 also hold folder paths of the PC that built them
    [string]$GitHubApi = "https://api.github.com"  # another address is for tests with a local stand-in
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"  # the progress bar makes big downloads very slow
if ($PSVersionTable.PSVersion.Major -lt 7) { throw "run this with PowerShell 7 (pwsh)" }
$firstClean = [version]"1.7.4"
$source = "https://git.szehner.com/api/v1/repos/claude/porchlight"
$zipName = "porchlight-windows-x64.zip"
$setupName = "porchlight-setup-x64.exe"
$names = foreach ($n in $setupName, $zipName) { $n; "$n.sha256"; "$n.minisig" }

$test = ([uri]$GitHubApi).IsLoopback
if (-not $test -and $GitHubApi -ne "https://api.github.com") { throw "-GitHubApi takes only a local address" }
if (-not $DryRun -and $Repo -notmatch '^[\w.-]+/[\w.-]+$') { throw "name the GitHub repository: -Repo owner/name" }

# The token, and calls to GitHub
$tokenFile = Join-Path $HOME ".porchlight\github-token.dpapi"
if ($test) { $tokenFile = Join-Path ([IO.Path]::GetTempPath()) "porchlight-test-github-token.dpapi" }
$setCommand = "pwsh $PSCommandPath -SetToken"
$token = $null
if ($SetToken) {
    $token = Read-Host "GitHub token for $Repo" -AsSecureString
    if (-not $token.Length) { throw "no token given; nothing was saved" }
} elseif (-not $DryRun) {
    if ($env:GITHUB_TOKEN) { $token = ConvertTo-SecureString $env:GITHUB_TOKEN.Trim() -AsPlainText -Force }
    elseif (Test-Path $tokenFile) {
        # (ConvertFrom-SecureString without a key is DPAPI for this user)
        $token = try { Get-Content $tokenFile -Raw | ConvertTo-SecureString } catch { throw "the saved GitHub token cannot be read by this Windows user; run: $setCommand" }
    } else { throw "no GitHub token is saved; run: $setCommand" }
}
$common = @{
    Authentication          = "Bearer"
    Token                   = $token
    AllowUnencryptedAuthentication = $test
    Headers                 = @{ Accept = "application/vnd.github+json"; "X-GitHub-Api-Version" = "2022-11-28" }
    UserAgent               = "porchlight-upload"
}
$api = "$GitHubApi/repos/$Repo"
function Invoke-GitHub([string]$method, [string]$url, $body) {
    $more = $null -eq $body ? @{} : @{ ContentType = "application/json; charset=utf-8"; Body = [Text.Encoding]::UTF8.GetBytes(($body | ConvertTo-Json)) }
    Invoke-RestMethod -Method $method -Uri $url @common @more
}
# Tries the token before anything is downloaded or built. A release without a tag name is refused as incomplete
# (422) when the token may write, so this makes nothing.
function Test-Token {
    $answer = Invoke-WebRequest -Method Get -Uri $api @common -SkipHttpErrorCheck
    switch ([int]$answer.StatusCode) {
        200 { }
        401 { throw "GitHub refused the token: it has expired, was revoked or is mistyped. Make a new one and run: $setCommand" }
        404 { throw "GitHub shows no repository $Repo to this token: the repository is not made yet, has another name, or the token is not for it" }
        default { throw "GitHub answered $_ to the token check; try again later" }
    }
    $write = Invoke-WebRequest -Method Post -Uri "$api/releases" @common -ContentType "application/json" -Body "{}" -SkipHttpErrorCheck
    if ([int]$write.StatusCode -in 403, 404) { throw "the token may read $Repo but not write to it: it needs 'Contents: Read and write'. Change that on GitHub, or run: $setCommand" }
    if ([int]$write.StatusCode -ne 422) { throw "GitHub answered $([int]$write.StatusCode) to the write check; try again later" }
    $ends = "$($answer.Headers["github-authentication-token-expiration"])" -replace " UTC$", "Z" -replace " ", "T"
    $when = [DateTimeOffset]::MinValue
    if ([DateTimeOffset]::TryParse($ends, [ref]$when)) {
        $days = [int]($when - [DateTimeOffset]::Now).TotalDays
        Write-Host "GitHub token works; it ends on $($when.LocalDateTime.ToString("yyyy-MM-dd"))"
        if ($days -lt 21) { Write-Warning "the GitHub token ends in $days days. Make a new one and run: $setCommand" }
    } else { Write-Host "GitHub token works" }
}
if (-not $DryRun) { Test-Token }
if ($SetToken) {
    New-Item -ItemType Directory -Force (Split-Path $tokenFile) | Out-Null
    ConvertFrom-SecureString $token | Set-Content $tokenFile -NoNewline
    Write-Host "saved, encrypted for this Windows user"
}
if ($SetToken -or $CheckToken) { return }

function Get-Numbers([string]$v) { [version]($v -split "-")[0] }

# Which releases
$all = for ($page = 1; ; $page++) {
    $part = @(Invoke-RestMethod "$source/releases?limit=50&page=$page" | ForEach-Object { $_ })
    $part
    if ($part.Count -lt 50) { break }
}
$all = @($all | Where-Object { -not $_.draft })
$newest = $all | Where-Object { -not $_.prerelease } | Sort-Object { Get-Numbers $_.tag_name.TrimStart("v") } | Select-Object -Last 1
$tags = $Version ? @($Version | ForEach-Object { $_ -split "," } | ForEach-Object { "v" + $_.Trim().TrimStart("v") }) : @($newest.tag_name)
$releases = foreach ($t in $tags) {
    $r = $all | Where-Object tag_name -eq $t
    if (-not $r) { throw "there is no release $t on git.szehner.com" }
    if ((Get-Numbers $t.TrimStart("v")) -lt $firstClean -and -not $AllowOld) {
        throw "$t is not meant for GitHub: $firstClean is the first version with the licences of its libraries (-AllowOld uploads it anyway)"
    }
    $r
}
$releases = @($releases | Sort-Object { Get-Numbers $_.tag_name.TrimStart("v") }, { -not $_.prerelease }, tag_name)

# Downloads one release into $dir, and checks hashes, signatures and the version signed for
function Get-Checked($release, [string]$dir) {
    foreach ($n in $names) {
        $asset = $release.assets | Where-Object name -eq $n
        if (-not $asset) { throw "$($release.tag_name) has no $n" }
        if (([uri]$asset.browser_download_url).Host -ne ([uri]$source).Host) { throw "$n is not on $(([uri]$source).Host)" }
        Invoke-WebRequest $asset.browser_download_url -OutFile (Join-Path $dir $n)
    }
    foreach ($n in $setupName, $zipName) {
        $file = Join-Path $dir $n
        $want = ((Get-Content "$file.sha256" -Raw).Trim() -split "\s+")[0]
        if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $want) { throw "$n does not match its SHA-256" }
        node (Join-Path $PSScriptRoot "minisign.mjs") verify $file $release.tag_name.TrimStart("v") (Join-Path $PSScriptRoot "..\assets\release.pub.b64")
        if ($LASTEXITCODE) { throw "the signature of $n is not right" }
    }
    # The installer is packed and cannot be searched, but it is made from the same files as the zip
    if (-not $AllowOld) {
        $open = Join-Path $dir "open"
        Expand-Archive (Join-Path $dir $zipName) $open
        foreach ($f in Get-ChildItem $open -File -Recurse) {
            $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($f.FullName)).Replace("`0", "").Replace("/", "\").Replace("\\", "\")
            if ($text.Contains((Split-Path $HOME -NoQualifier), "OrdinalIgnoreCase")) { throw "$($f.Name) contains this PC's user folder" }
        }
    }
}

$temp = Join-Path ([IO.Path]::GetTempPath()) "porchlight-upload-$([guid]::NewGuid())"
try {
    $existing = @()
    if (-not $DryRun) {
        # Drafts are only in the list, not under releases/tags
        $existing = @(for ($page = 1; ; $page++) {
            $part = @(Invoke-GitHub Get "$api/releases?per_page=100&page=$page" | ForEach-Object { $_ })
            $part
            if ($part.Count -lt 100) { break }
        })
        # Without the tag GitHub would make one itself, on whatever main is there
        foreach ($r in $releases) {
            $want = (Invoke-RestMethod "$source/tags/$($r.tag_name)").commit.sha
            for ($end = (Get-Date).AddMinutes($WaitMinutes); ; Start-Sleep ($test ? 1 : 15)) {
                $got = try { (Invoke-GitHub Get "$api/commits/tags/$($r.tag_name)").sha } catch {
                    if ([int]$_.Exception.Response.StatusCode -notin 404, 409, 422) { throw }
                }
                if ($got -or (Get-Date) -ge $end) { break }
                if (-not $said) { $said = $true; Write-Host "waiting for the mirror to bring $($r.tag_name) to GitHub" }
            }
            if (-not $got) { throw "$($r.tag_name) is not on GitHub yet, so nothing was uploaded. Look at the push mirror in the repository settings on git.szehner.com, then run: pwsh $PSCommandPath -Version $($r.tag_name.TrimStart("v"))" }
            if ($got -ne $want) { throw "$($r.tag_name) is another commit on GitHub than on git.szehner.com" }
        }
    }
    foreach ($r in $releases) {
        $tag = $r.tag_name
        $dir = Join-Path $temp $tag
        New-Item -ItemType Directory -Force $dir | Out-Null
        Write-Host "$tag`: downloading and checking"
        Get-Checked $r $dir
        if ($DryRun) { Write-Host "$tag`: all files are in order; nothing was uploaded"; continue }

        $latest = $tag -eq $newest.tag_name ? "true" : "false"
        $gh = $existing | Where-Object tag_name -eq $tag | Select-Object -First 1
        if (-not $gh) {
            $gh = Invoke-GitHub Post "$api/releases" @{ tag_name = $tag; name = $r.name; body = $r.body; prerelease = $r.prerelease; draft = $true }
        }
        $upload = $gh.upload_url -replace '\{.*$'
        if (-not $test -and ([uri]$upload).Host -ne "uploads.github.com") { throw "unexpected upload address" }
        foreach ($n in $names) {
            $file = Join-Path $dir $n
            $digest = "sha256:" + (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
            $old = $gh.assets | Where-Object name -eq $n
            if ($old -and $old.state -eq "uploaded") {
                if ($old.digest ? $old.digest -ne $digest : $old.size -ne (Get-Item $file).Length) { throw "$tag on GitHub already has another $n; delete it there first" }
                Write-Host "$tag`: $n is already there"
                continue
            }
            if ($old) { Invoke-GitHub Delete "$api/releases/assets/$($old.id)" | Out-Null }  # the rest of an upload that broke off
            $new = Invoke-RestMethod -Method Post -Uri "${upload}?name=$n" @common -ContentType "application/octet-stream" -InFile $file
            if ($new.state -ne "uploaded" -or ($new.digest -and $new.digest -ne $digest)) { throw "$n did not arrive whole; run this again" }
            Write-Host "$tag`: uploaded $n"
        }
        if ($gh.draft) {
            $gh = Invoke-GitHub Patch "$api/releases/$($gh.id)" @{ draft = $false; prerelease = $r.prerelease; make_latest = $latest }
        }
        Write-Host "$tag`: published at $($gh.html_url)"
    }
} finally {
    if (Test-Path $temp) { Remove-Item -Recurse -Force $temp }
}
