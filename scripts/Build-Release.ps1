param([switch]$Offline, [switch]$VerifyOnly, [string]$Toolchain = 'stable-x86_64-pc-windows-gnu',
    [string]$Binutils = 'C:/msys64/mingw64/bin', [string]$BuildDirectory = 'target/portable',
    [string]$SignThumbprint, [string]$SignTool = 'signtool.exe', [uri]$TimestampUrl)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-gnu'
$flags = [Environment]::GetEnvironmentVariable('CARGO_ENCODED_RUSTFLAGS')
$epoch = [Environment]::GetEnvironmentVariable('SOURCE_DATE_EPOCH')
$originalPath = $env:PATH
$originalWindres = $env:RUSTBENCH_WINDRES
$stagedExe = $null
$stagedChecksum = $null
function Install-StagedFile([string]$Source, [string]$Destination) {
    if ([IO.File]::Exists($Destination)) {
        [IO.File]::Replace($Source, $Destination, [NullString]::Value)
    } else {
        [IO.File]::Move($Source, $Destination)
    }
}
Push-Location $root
try {
    if (!((Get-Content -LiteralPath 'Cargo.toml' -Raw) -match '(?m)^\s*wgpu\s*=')) {
        throw 'Public release blocked: the wgpu backend is missing.'
    }
    if ($SignThumbprint -and $SignThumbprint -notmatch '^[A-Fa-f0-9]{40}$') {
        throw 'Pass a 40-character certificate thumbprint from the current user certificate store.'
    }
    if ($TimestampUrl -and (!$SignThumbprint -or !$TimestampUrl.IsAbsoluteUri -or
            $TimestampUrl.Scheme -notin @('http','https'))) {
        throw 'TimestampUrl requires signing and an absolute HTTP or HTTPS timestamp URL.'
    }
    if ($SignThumbprint) { Get-Command $SignTool -CommandType Application -ErrorAction Stop | Out-Null }
    $version = rustup run $Toolchain rustc --version
    if ($LASTEXITCODE -ne 0 -or $version -notmatch '^rustc 1\.100\.1\b') {
        throw 'This release recipe requires stable Rust 1.100.1 for Windows GNU.'
    }
    $sysroot = rustup run $Toolchain rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { throw 'Could not locate the Rust sysroot.' }
    $gnuTools = Join-Path $sysroot "lib/rustlib/$target/bin/self-contained"
    if (!(Test-Path -LiteralPath (Join-Path $gnuTools 'dlltool.exe'))) {
        throw 'Rust GNU toolchain is missing its bundled dlltool.exe.'
    }
    foreach ($tool in @('as.exe','dlltool.exe','objdump.exe','windres.exe')) {
        if (!(Test-Path -LiteralPath (Join-Path $Binutils $tool))) {
            throw "Install x86-64 GNU binutils on the build machine or pass -Binutils (missing $tool)."
        }
    }
    $env:PATH = "$gnuTools;$Binutils;$originalPath"
    $dlltool = Join-Path (Resolve-Path -LiteralPath $Binutils).Path 'dlltool.exe'
    $env:RUSTBENCH_WINDRES = Join-Path (Resolve-Path -LiteralPath $Binutils).Path 'windres.exe'
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $env:CARGO_ENCODED_RUSTFLAGS = @('-Ctarget-cpu=x86-64', '-Ctarget-feature=+crt-static', "-Cdlltool=$dlltool",
        '-Clink-arg=-Wl,--no-insert-timestamp', "--remap-path-prefix=$root=rustbench",
        "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$sysroot=rust-toolchain") -join [char]31
    $env:SOURCE_DATE_EPOCH = '1796169600'
    $options = @('build','--release','--locked','--target',$target,'--target-dir',$BuildDirectory)
    if ($Offline) { $options += '--offline' }
    rustup run $Toolchain cargo @options
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)." }
    $exe = Join-Path $BuildDirectory "$target/release/rustbench.exe"
    $productVersion = if ($env:RUSTBENCH_RELEASE_VERSION) { $env:RUSTBENCH_RELEASE_VERSION } else {
        (Get-Content -LiteralPath (Join-Path $root 'release-version.txt') -Raw).Trim()
    }
    $metadata = (Get-Item -LiteralPath $exe).VersionInfo
    if ($metadata.ProductVersion -cne $productVersion -or $metadata.FileVersion -cne ($productVersion -split '-', 2)[0] -or
        $metadata.ProductName -cne 'RustBench' -or $metadata.CompanyName -cne 'RustBench Project' -or
        $metadata.FileDescription -cne 'Portable CPU and RAM Benchmarking Suite' -or
        $metadata.OriginalFilename -cne 'rustbench.exe') {
        throw 'Windows version resources do not match the release metadata.'
    }
    $imports = & "$PSScriptRoot/Inspect-PeImports.ps1" -Path $exe
    $allow = @('api-ms-win-core-synch-l1-2-0.dll','bcryptprimitives.dll','dxgi.dll','kernel32.dll','msvcrt.dll',
        'ntdll.dll','oleaut32.dll','pdh.dll','powrprof.dll','setupapi.dll','shell32.dll','user32.dll','wevtapi.dll')
    $unexpected = @($imports | Where-Object { $_ -notin $allow })
    if ($unexpected.Count) { throw "Unapproved runtime imports: $($unexpected -join ', ')" }
    $dump = & (Join-Path $Binutils 'objdump.exe') -p $exe
    if ($LASTEXITCODE -ne 0) { throw 'objdump could not inspect the executable.' }
    $dumpImports = @($dump | Select-String '\bDLL Name:\s*(\S+)' |
        ForEach-Object { $_.Matches[0].Groups[1].Value.ToLowerInvariant() } | Sort-Object -Unique)
    if (!$dumpImports -or (Compare-Object @($imports) $dumpImports)) {
        throw 'PE parser and objdump disagree about runtime imports.'
    }
    & $exe --help | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Release smoke test failed.' }
    & $exe gpu --probe
    if ($LASTEXITCODE -ne 0) { throw 'Public release blocked: the executable did not pass its real GPU availability probe.' }
    if ($VerifyOnly) {
        "Candidate: $exe"
        "PE imports: $($imports -join ', ')"
        return
    }
    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    $destination = Join-Path $dist 'rustbench.exe'
    $stagingName = '.rustbench-' + [Guid]::NewGuid().ToString('N')
    $stagedExe = Join-Path $dist "$stagingName.exe"
    $stagedChecksum = Join-Path $dist "$stagingName.sha256"
    Copy-Item -LiteralPath $exe -Destination $stagedExe
    if ($SignThumbprint) {
        $signOptions = @('sign','/sha1',$SignThumbprint,'/fd','SHA256')
        if ($TimestampUrl) { $signOptions += @('/tr',$TimestampUrl.AbsoluteUri,'/td','SHA256') }
        & $SignTool @signOptions $stagedExe
        if ($LASTEXITCODE -ne 0) { throw 'Authenticode signing failed.' }
        & $SignTool verify /pa $stagedExe
        if ($LASTEXITCODE -ne 0) { throw 'Authenticode verification failed.' }
    }
    $hash = (Get-FileHash -LiteralPath $stagedExe -Algorithm SHA256).Hash
    Set-Content -LiteralPath $stagedChecksum -Encoding ASCII -Value "$($hash.ToLowerInvariant())  rustbench.exe"
    Install-StagedFile $stagedExe $destination
    Install-StagedFile $stagedChecksum "$destination.sha256"
    $file = Get-Item -LiteralPath $destination
    "Executable: $($file.FullName) ($($file.Length) bytes)"
    "Product version: $productVersion"
    "SHA-256: $hash"
    "PE imports: $($imports -join ', ')"
} finally {
    foreach ($staged in @($stagedExe, $stagedChecksum)) {
        if ($staged -and (Test-Path -LiteralPath $staged)) { Remove-Item -LiteralPath $staged -ErrorAction SilentlyContinue }
    }
    [Environment]::SetEnvironmentVariable('RUSTBENCH_WINDRES', $originalWindres)
    [Environment]::SetEnvironmentVariable('CARGO_ENCODED_RUSTFLAGS', $flags)
    [Environment]::SetEnvironmentVariable('SOURCE_DATE_EPOCH', $epoch)
    $env:PATH = $originalPath
    Pop-Location
}
