# Authenticode signing with the "Zehner Software" certificate, shared by all of the apps. Holds no secrets.
#   tools/codesign.ps1 -New                 makes the certificate (once): self-signed, code signing only, 10 years
#   tools/codesign.ps1 -Sign <file>[,...]   signs and timestamps .exe/.dll files in place, then checks the result
#   tools/codesign.ps1 -Backup <file.pfx>   password-protected copy of the certificate and its key; asks for the password
#   tools/codesign.ps1 -Restore <file.pfx>  puts such a copy back, on this PC or a new one
#   tools/codesign.ps1 -Show                shows the certificate's name, dates and thumbprint
# Run with PowerShell 7 (pwsh). The key is in %USERPROFILE%\.zehner-signing, encrypted with DPAPI: only this
# Windows user on this PC can use it. The .cer next to it is public; it is what goes on the PCs that trust the apps.
param([switch]$New, [string[]]$Sign, [string]$Backup, [string]$Restore, [switch]$Show)
$ErrorActionPreference = "Stop"
if ($PSVersionTable.PSVersion.Major -lt 7) { throw "run this with PowerShell 7 (pwsh)" }
Add-Type -AssemblyName System.Security
$name = "Zehner Software"
$dir = Join-Path $HOME ".zehner-signing"
$keyFile = Join-Path $dir "zehner-software.pfx.dpapi"
$cerFile = Join-Path $dir "zehner-software.cer"
# plain http is normal here: the answer is itself signed, and only a hash of the signature is sent
$timestampServers = "http://timestamp.digicert.com", "http://timestamp.sectigo.com"

function Open-Pfx([byte[]]$pfx, [string]$password, [string]$flags) {
    # the caller disposes of the certificate
    return [Security.Cryptography.X509Certificates.X509CertificateLoader]::LoadPkcs12($pfx, $password, $flags)
}

function Get-SigningCertificate([string]$flags = "UserKeySet") {
    if (-not (Test-Path $keyFile)) { throw "no signing certificate at $keyFile (use -Restore with the backup)" }
    $pfx = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($keyFile), $null, "CurrentUser")
    try { return Open-Pfx $pfx $null $flags } finally { [Array]::Clear($pfx, 0, $pfx.Length) }
}

function Save-Certificate($cert) {
    New-Item -ItemType Directory -Force $dir | Out-Null
    $pfx = $cert.Export("Pfx")
    try { [IO.File]::WriteAllBytes($keyFile, [Security.Cryptography.ProtectedData]::Protect($pfx, $null, "CurrentUser")) }
    finally { [Array]::Clear($pfx, 0, $pfx.Length) }
    [IO.File]::WriteAllBytes($cerFile, $cert.Export("Cert"))
}

function Show-Certificate($cert) {
    Write-Host "$($cert.Subject), valid $($cert.NotBefore.ToString('yyyy-MM-dd')) to $($cert.NotAfter.ToString('yyyy-MM-dd'))"
    Write-Host "thumbprint $($cert.Thumbprint)"
}

function Read-Password([string]$prompt) {
    return [Net.NetworkCredential]::new("", (Read-Host $prompt -AsSecureString)).Password
}

if ($New) {
    if (Test-Path $keyFile) { throw "a signing certificate already exists at $keyFile" }
    $rsa = [Security.Cryptography.RSA]::Create(4096)
    $req = [Security.Cryptography.X509Certificates.CertificateRequest]::new("CN=$name", $rsa, "SHA256", [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $ext = $req.CertificateExtensions
    # The PCs trust this as a root, so it must be good for signing programs and nothing else: not a CA
    # (it cannot issue certificates), and no use for web sites.
    $ext.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true))
    $ext.Add([Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new("DigitalSignature", $true))
    $eku = [Security.Cryptography.OidCollection]::new()
    [void]$eku.Add([Security.Cryptography.Oid]::new("1.3.6.1.5.5.7.3.3"))
    $ext.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($eku, $true))
    $ext.Add([Security.Cryptography.X509Certificates.X509SubjectKeyIdentifierExtension]::new($req.PublicKey, $false))
    $now = [DateTimeOffset]::UtcNow
    $cert = $req.CreateSelfSigned($now.AddDays(-1), $now.AddYears(10))
    try { Save-Certificate $cert; Show-Certificate $cert } finally { $cert.Dispose(); $rsa.Dispose() }
    Write-Host "public certificate: $cerFile"
    Write-Host "make a backup now: codesign.ps1 -Backup <file.pfx>"
    return
}

if ($Backup) {
    $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Backup)
    if (Test-Path $path) { throw "$path already exists" }
    $password = Read-Password "Password for the backup"
    if ($password.Length -lt 12) { throw "use at least 12 characters" }
    if ($password -cne (Read-Password "The same password again")) { throw "the passwords differ; nothing was written" }
    $cert = Get-SigningCertificate "EphemeralKeySet, Exportable"
    try {
        # not higher: .NET and Windows refuse to open files with very high counts
        $pbe = [Security.Cryptography.PbeParameters]::new("Aes256Cbc", "SHA256", 100000)
        $pfx = $cert.ExportPkcs12($pbe, $password)
        # open it again before trusting it
        $check = Open-Pfx $pfx $password "EphemeralKeySet"
        $same = $check.HasPrivateKey -and $check.Thumbprint -eq $cert.Thumbprint
        $check.Dispose()
        if (-not $same) { throw "the backup did not check out; nothing was written" }
        [IO.File]::WriteAllBytes($path, $pfx)
    } finally { $cert.Dispose() }
    Write-Host "backup written and checked: $path"
    return
}

if ($Restore) {
    if (Test-Path $keyFile) { throw "a signing certificate already exists at $keyFile" }
    $cert = Open-Pfx ([IO.File]::ReadAllBytes((Resolve-Path $Restore).ProviderPath)) (Read-Password "Password of the backup") "EphemeralKeySet, Exportable"
    try {
        if (-not $cert.HasPrivateKey) { throw "that file has no private key" }
        Save-Certificate $cert; Show-Certificate $cert
    } finally { $cert.Dispose() }
    return
}

if ($Show) {
    $cert = Get-SigningCertificate "EphemeralKeySet"
    try { Show-Certificate $cert } finally { $cert.Dispose() }
    return
}

if ($Sign) {
    $cert = Get-SigningCertificate
    try {
        foreach ($file in $Sign) {
            $path = (Resolve-Path -LiteralPath $file).ProviderPath
            $ok = $false
            foreach ($server in $timestampServers * 2) {
                try {
                    $null = Set-AuthenticodeSignature -LiteralPath $path -Certificate $cert -HashAlgorithm SHA256 -IncludeChain Signer -TimestampServer $server
                } catch { Write-Host "  $server`: $($_.Exception.Message)" }
                # Read back from the file. On a PC that does not trust the certificate the status is
                # UnknownError ("root not trusted"), so check the parts instead of asking for Valid.
                $s = Get-AuthenticodeSignature -LiteralPath $path
                $ok = $s.SignerCertificate -and $s.SignerCertificate.Thumbprint -eq $cert.Thumbprint -and
                    $s.TimeStamperCertificate -and $s.Status -in "Valid", "UnknownError"
                if ($ok) { break }
                Start-Sleep -Seconds 3
            }
            if (-not $ok) { throw "signing $path failed: $($s.Status) $($s.StatusMessage)" }
            Write-Host "signed as ${name}: $(Split-Path $path -Leaf)"
        }
    } finally { $cert.Dispose() }
    return
}

throw "use -New, -Sign <file>, -Backup <file.pfx>, -Restore <file.pfx> or -Show"
