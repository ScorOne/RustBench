# RustBench 1.0.0-beta

RustBench is a local CPU, GPU, RAM, and storage benchmark for Windows x86-64. It provides an interactive terminal interface, raw samples, local history, and offline reports. It requires no administrator privileges and sends no telemetry.

GPU compute requires a compatible installed driver. Standardized scores remain unavailable without a reference dataset. See the [verification summary](docs/deluxe-final-verification.md) and [compatibility limitations](docs/compatibility.md).

## Tested Hardware

- CPU: AMD Ryzen 5 7500X3D
- GPU: AMD Radeon RX 7800 XT
- RAM: 16 GB DDR5
- Operating system: Windows 11
- Tested graphics backends: Vulkan and DirectX 12

## Run

When the 1.0.0-beta release is available on the repository's GitHub Releases page, download rustbench-v1.0.0-beta-windows-x86_64.zip and its matching .zip.sha256 from the release assets. Run the first command below next to the ZIP and compare the hash with the sidecar. Extract to a writable directory and run the second command inside the extracted folder. Compare that hash with the included rustbench.exe.sha256 before running the executable.

```powershell
Get-FileHash ./rustbench-v1.0.0-beta-windows-x86_64.zip -Algorithm SHA256

# After extracting and opening the portable folder
Get-FileHash ./rustbench.exe -Algorithm SHA256
./rustbench.exe
./rustbench.exe --portable
```

Use the arrow keys to select, Enter to open, Tab to switch panels, and Esc to go back. Ctrl+C cancels a running benchmark. Q quits and restores the terminal. D switches a completed benchmark between its short summary and detailed results, and E exports it. Enter dismisses the first-launch guide. Open About RustBench to read it again.

History shows the 30 most recent completed interactive runs. Press I to import a RustBench JSON report. Standard mode uses the Windows local application data directory. Set `RUSTBENCH_HOME` to override it, or use Settings to select a directory for the current session. Portable mode defaults to `rustbench-data` beside the executable. Custom Benchmark can save and load named profiles. Keep local history, reports, and profiles out of public releases.

## Command line

```powershell
./rustbench.exe info
./rustbench.exe cpu --full --duration 500 --samples 5
./rustbench.exe gpu --list
./rustbench.exe gpu --backend vulkan --duration 500 --samples 5 --output gpu.json
./rustbench.exe gpu --probe --backend dx12
./rustbench.exe ram --duration 500 --threads 4 --samples 5 --integrity
./rustbench.exe ram --stream-sweep --duration 100 --threads 12 --samples 3 --output sweep.json
./rustbench.exe monitor --samples 40 --output sensors.json
$benchDir = Join-Path (Get-Location).Path 'rustbench-test'
./rustbench.exe storage --drive $benchDir --duration 500 --samples 3 --direct --output storage.json
./rustbench.exe system --duration 500 --samples 5 --storage $benchDir --output system.json
./rustbench.exe diagnostics --health-volume (Get-Location).Path --output findings.json
./rustbench.exe export system.json system.csv
./rustbench.exe export system.json system.html
./rustbench.exe compare system.json baseline.json
```

The storage target is a directory on a local drive. RustBench creates missing directories after checking the backing volume. In the TUI, Enter accepts the displayed default, Up/Down selects a detected drive, and you can type a different path. In the full-system form, F2 skips storage. The CLI system command only writes benchmark files when given `--storage`. A failed category does not stop the rest of the system run. The CLI exports completed measurements before returning an error for category failures. Ctrl+C returns exit code 130. JSON preserves raw samples, CSV includes individual samples and statistics, and HTML works offline.

## Build and verify

The GPU menu lists adapter indices. Enter selects automatically, or type an index to select a specific backend. Automatic selection tests WGSL dispatch and result readback before measuring. Quick and Full System include GPU benchmarks. The exported GPU rows identify the adapter, backend and timing source.

On 64-bit Windows, install Rust through rustup and install x86-64 GNU binutils. The MSYS2 package `mingw-w64-x86_64-binutils` provides `as.exe`, `dlltool.exe`, `objdump.exe`, and `windres.exe`. The commands below assume MSYS2 is installed in its default location. Adjust the tool directory if needed. Cargo fetches dependencies from crates.io on the first build. Open PowerShell in the extracted `RustBench` directory, which contains `Cargo.toml`.

```powershell
$toolchain = '1.100.1-x86_64-pc-windows-gnu'
rustup toolchain install $toolchain --profile minimal --component rustfmt --component clippy
$binutils = 'C:/msys64/mingw64/bin'
$env:Path = "$binutils;$env:Path"

cargo +$toolchain fmt --check
cargo +$toolchain check --locked
cargo +$toolchain test --locked
cargo +$toolchain clippy --locked --all-targets -- -D warnings
cargo +$toolchain build --locked --release
./target/release/rustbench.exe --help
```

For the portable release recipe, run the following from the same directory. The recipe runs a GPU probe, so use a Windows build host with a supported GPU and driver.

```powershell
./scripts/Build-Release.ps1 -Toolchain $toolchain -Binutils $binutils -VerifyOnly
./scripts/Inspect-PeImports.ps1 -Path ./target/portable/x86_64-pc-windows-gnu/release/rustbench.exe
```

The verify-only build writes under `target/portable`. The script selects a generic x86-64 baseline and static compiler runtime, remaps build paths, checks PE imports with two readers, and verifies the generated Windows version metadata. Use `-Offline` once the locked dependencies are cached. `release-version.txt` controls the Windows version, with `RUSTBENCH_RELEASE_VERSION` available for CI. Keep it aligned with the package version for public tags.

Optional Authenticode signing through `Build-Release.ps1` uses `-SignThumbprint` with a certificate from the current user's store, `-SignTool` if SignTool is outside PATH, and `-TimestampUrl` for RFC 3161 timestamping. The separate `Finalize-Deluxe.ps1` helper is for maintainers with the configured project certificate and a verified executable. Keep private keys and passwords outside the project.

- [Benchmark methodology and units](BENCHMARKS.md)
- [Hardware compatibility and troubleshooting](docs/compatibility.md)
- [Clean Windows test checklist](docs/windows-clean-machine.md)
- [Contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md)

RustBench is available under the [MIT license](LICENSE).


The Windows x86-64 beta ZIP contains an unsigned executable. Windows may show an unknown-publisher prompt or restrict execution under local application-control policy.

See [third-party notices](THIRD_PARTY_NOTICES.md) for dependency licensing.

## Diagnostics and monitoring

Open **Hardware Diagnostics** or run `rustbench diagnostics` for bounded checks. The hardware monitor reports available Windows counters and displays N/A when a sensor cannot be measured. See [DIAGNOSTICS.md](DIAGNOSTICS.md) and [ARCHITECTURE.md](ARCHITECTURE.md).

Reports also export to `.txt`. Set `RUSTBENCH_NO_HISTORY=1` before launch for session-only history. To delete persisted results, exit RustBench and delete the RustBench-generated `.rustbench` records in the result directory shown in Settings. Leave profile files and other files in the directory in place.

### Deluxe telemetry and comparisons

Hardware Monitor reads available Radeon ADLX counters and can fall back to the installed NVIDIA NVML module in System32 or the standard NVSMI location under Program Files. The Radeon guard requires a unique match to the selected benchmark device and a valid advancing driver sample. Run `rustbench monitor --samples 40` for a bounded summary. Diagnostic exports include evidence, source, limitations and a suggested next step. See [DIAGNOSTICS.md](DIAGNOSTICS.md).

Benchmark methodology 2 aligns the single-worker and parallel RAM scaling timing. RustBench accepts older JSON for viewing and exporting and requires matching methodology versions for comparison.
