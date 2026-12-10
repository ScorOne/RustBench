param(
    [Parameter(Mandatory)][string]$VerifiedExecutable,
    [string]$SignTool = 'signtool.exe',
    [uri]$TimestampServer = 'http://timestamp.digicert.com',
    [switch]$WithoutTimestamp
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$source = (Resolve-Path -LiteralPath $VerifiedExecutable).Path
$candidateName = 'rustbench-v1.0.0-beta-deluxe-windows-x86_64'
$destination = Join-Path $root "dist/$candidateName"
$now = Get-Date
$eligibleCertificates = @(Get-ChildItem Cert:\CurrentUser\My,Cert:\LocalMachine\My | Where-Object {
    $_.Subject -eq 'CN=RustBench' -and $_.Issuer -eq 'CN=RustBench CA' -and
    $_.HasPrivateKey -and $_.NotBefore -le $now -and $_.NotAfter -gt $now -and
    $_.EnhancedKeyUsageList.ObjectId -contains '1.3.6.1.5.5.7.3.3'
})
if ($eligibleCertificates.Count -ne 1) {
    throw "Signing preflight failed: expected exactly one valid CN=RustBench code-signing certificate issued by CN=RustBench CA with a private key in CurrentUser\My or LocalMachine\My. Found $($eligibleCertificates.Count)."
}
if (Test-Path -LiteralPath $destination) { throw 'Final release destination already exists.' }
$null = Get-Command $SignTool -CommandType Application
if (!$WithoutTimestamp -and (!$TimestampServer.IsAbsoluteUri -or $TimestampServer.Scheme -notin @('http','https'))) {
    throw 'The timestamp service must have an absolute HTTP or HTTPS URI.'
}
$expectedVersion = (Get-Content -Raw -LiteralPath (Join-Path $root 'release-version.txt')).Trim()
$metadata = (Get-Item -LiteralPath $source).VersionInfo
if ($metadata.ProductVersion -cne $expectedVersion -or $metadata.OriginalFilename -cne 'rustbench.exe') {
    throw 'The supplied executable does not have the expected RustBench version resources.'
}

$work = Join-Path $root ("target/finalize-deluxe-" + [Guid]::NewGuid().ToString('N'))
$release = Join-Path $work $candidateName
$package = Join-Path $release 'portable'
New-Item -ItemType Directory -Path (Join-Path $package 'docs') | Out-Null
$exe = Join-Path $package 'rustbench.exe'
Copy-Item -LiteralPath $source -Destination $exe
$certificate = $eligibleCertificates[0]
$arguments = @('sign','/sha1',$certificate.Thumbprint,'/s','My','/fd','SHA256')
if ($certificate.PSParentPath -like '*LocalMachine*') { $arguments += '/sm' }
& $SignTool @arguments $exe
if ($LASTEXITCODE -ne 0) { throw "Authenticode signing failed (SignTool exit $LASTEXITCODE)." }
if (!$WithoutTimestamp) {
    & $SignTool timestamp /tr $TimestampServer.AbsoluteUri /td SHA256 $exe
    if ($LASTEXITCODE -ne 0) { throw "RFC 3161 timestamp failed (SignTool exit $LASTEXITCODE)." }
}
$signature = Get-AuthenticodeSignature -LiteralPath $exe
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) {
    throw "Authenticode verification failed: $($signature.Status) — $($signature.StatusMessage)"
}
if (!$WithoutTimestamp -and !$signature.TimeStamperCertificate) { throw 'Timestamp certificate is absent.' }
$chain = [Security.Cryptography.X509Certificates.X509Chain]::new()
try {
    $chainValid = $chain.Build($signature.SignerCertificate)
    $chainStatus = ($chain.ChainStatus | ForEach-Object { "$($_.Status): $($_.StatusInformation.Trim())" }) -join '; '
} finally {
    $chain.Dispose()
}

foreach ($file in @('README.md','LICENSE','THIRD_PARTY_NOTICES.md','BENCHMARKS.md','DIAGNOSTICS.md','ARCHITECTURE.md','CHANGELOG.md','SECURITY.md')) {
    Copy-Item -LiteralPath (Join-Path $root $file) -Destination $package
}
foreach ($file in @('compatibility.md','benchmark-methodology.md','deluxe-final-verification.md','windows-clean-machine.md')) {
    Copy-Item -LiteralPath (Join-Path $root "docs/$file") -Destination (Join-Path $package 'docs')
}
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash.ToLowerInvariant()
$checksumFiles = @('SHA256.txt','rustbench.exe.sha256')
foreach ($file in $checksumFiles) {
    "$hash  rustbench.exe" | Set-Content -Encoding ascii -LiteralPath (Join-Path $package $file)
}
$zip = Join-Path $release "$candidateName.zip"
Compress-Archive -LiteralPath (Get-ChildItem -LiteralPath $package).FullName -DestinationPath $zip -CompressionLevel Optimal
$archiveHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
"$archiveHash  $candidateName.zip" | Set-Content -Encoding ascii -LiteralPath "$zip.sha256"
$extraction = Join-Path $work 'extracted'
Expand-Archive -LiteralPath $zip -DestinationPath $extraction
$extracted = Join-Path $extraction 'rustbench.exe'
$independentHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $extracted).Hash.ToLowerInvariant()
foreach ($location in @($package, $extraction)) {
    foreach ($file in $checksumFiles) {
        $line = (Get-Content -Raw -Encoding ascii -LiteralPath (Join-Path $location $file)).TrimEnd("`r", "`n")
        if ($line -cnotmatch '^([a-f0-9]{64})  rustbench\.exe$' -or $Matches[1] -cne $independentHash) {
            throw "Executable checksum verification failed for $file."
        }
    }
}
$expectedFiles = @(Get-ChildItem -LiteralPath $package -Recurse -File | ForEach-Object { $_.FullName.Substring($package.Length + 1) })
$extractedFiles = @(Get-ChildItem -LiteralPath $extraction -Recurse -File | ForEach-Object { $_.FullName.Substring($extraction.Length + 1) })
if (Compare-Object $expectedFiles $extractedFiles) { throw 'Archive file list differs from the release payload.' }
if ($extractedFiles -match '\.(pfx|p12|p7b|cer|pem|key|pvk)$') { throw 'Unexpected certificate or key file in the release payload.' }
$extractedSignature = Get-AuthenticodeSignature -LiteralPath $extracted
if ($extractedSignature.Status -ne 'Valid' -or $extractedSignature.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) {
    throw "Extracted signature verification failed: $($extractedSignature.Status) — $($extractedSignature.StatusMessage)"
}
$originalPath = $env:PATH
try {
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
    & $extracted --help | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Extracted executable smoke test failed (exit $LASTEXITCODE)." }
    & $extracted gpu --probe
    if ($LASTEXITCODE -ne 0) { throw "Extracted executable GPU probe failed (exit $LASTEXITCODE)." }
} finally {
    $env:PATH = $originalPath
}
$archiveSidecar = (Get-Content -Raw -Encoding ascii -LiteralPath "$zip.sha256").TrimEnd("`r", "`n")
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash.ToLowerInvariant() -cne $hash -or
    (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant() -cne $archiveHash -or
    $archiveSidecar -cne "$archiveHash  $candidateName.zip") {
    throw 'A final artifact changed during verification.'
}
@(
    "Authenticode status: $($signature.Status)"
    "Authenticode message: $($signature.StatusMessage)"
    "Certificate subject: $($certificate.Subject)"
    "Certificate issuer: $($certificate.Issuer)"
    "Certificate validity: $($certificate.NotBefore.ToString('o')) through $($certificate.NotAfter.ToString('o'))"
    "Timestamp present: $([bool]$signature.TimeStamperCertificate)"
    "Local chain build: $chainValid $chainStatus"
    'Local Windows trust does not establish public trust for a private CA.'
    "Executable bytes: $((Get-Item -LiteralPath $exe).Length)"
    "ZIP bytes: $((Get-Item -LiteralPath $zip).Length)"
    "Executable SHA-256: $hash"
    "ZIP SHA-256: $archiveHash"
    'Fresh extraction matched both executable checksums, the signer and the expected payload.'
) | Set-Content -LiteralPath (Join-Path $release 'release-verification.txt')
Move-Item -LiteralPath $release -Destination $destination -ErrorAction Stop
Get-Content -LiteralPath (Join-Path $destination 'release-verification.txt')
