# RustBench

![Version](https://img.shields.io/badge/version-1.0.0--beta-orange)
![Rust](https://img.shields.io/badge/written%20in-Rust-orange)
![Platform](https://img.shields.io/badge/platform-Windows-blue)
![License](https://img.shields.io/badge/license-MIT-green)

RustBench is a portable, open-source hardware benchmarking and diagnostic tool written primarily in Rust.

It combines hardware performance testing, system monitoring and diagnostics in a single terminal-based application. No installation, account or internet connection is required to run benchmarks.

## Features

### CPU
- Single-threaded and multi-threaded benchmarks
- Integer and floating-point workloads
- AVX2 and AVX-512 acceleration on supported processors
- CPU scaling and cache performance analysis

### GPU
- Vulkan and DirectX 12 compute benchmarks
- FP32, FP16 and FP64 workloads on supported hardware
- GPU memory and dispatch performance testing

### RAM & Storage
- Memory bandwidth and latency testing
- Memory integrity checks
- Sequential and random storage benchmarks
- Cached and direct I/O testing

### Monitoring & Diagnostics
- Real-time hardware monitoring
- AMD Radeon ADLX support
- Optional NVIDIA NVML integration
- Thermal protection on supported Radeon GPUs
- Hardware diagnostics and integrity checks
- Local benchmark history
- JSON, CSV, TXT and HTML report exports

## Download

**[Download RustBench](https://github.com/ScorOne/RustBench/releases)**

Download the Windows x86-64 ZIP archive, verify its SHA-256 checksum, extract it and launch `rustbench.exe`.

No installation required. All controls and instructions are available directly within the application.

## Tested Hardware

| Component | Specification |
|---|---|
| CPU | AMD Ryzen 5 7500X3D |
| GPU | AMD Radeon RX 7800 XT |
| RAM | 16 GB DDR5 |
| OS | Windows 11 |
| Graphics backends | Vulkan / DirectX 12 |

## Privacy

RustBench operates locally.

- No telemetry
- No account required
- No automatic data uploads
- No cloud processing
- Local benchmark results and reports

## Technologies

| Technology | Purpose |
|---|---|
| Rust | Application core and benchmark engine |
| WGSL | GPU compute shaders |
| x86 Assembly | Specialized CPU workloads |
| PowerShell | Build and release automation |

## Development Status

RustBench is currently in beta.

- Up to 103 full-system measurement rows
- 46 automated tests passed during release verification
- Windows x86-64 support
- Portable executable

Some hardware sensors remain unsupported. Additional physical testing on Intel and NVIDIA hardware is required.

Standardized performance ratings are not yet available.

The current executable is unsigned and may trigger Windows security warnings or blocks.

## Documentation

- [Benchmark methodology](BENCHMARKS.md)
- [System architecture](ARCHITECTURE.md)
- [Hardware diagnostics](DIAGNOSTICS.md)
- [Hardware compatibility](docs/compatibility.md)
- [Release verification](docs/deluxe-final-verification.md)
- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)
- [Security](SECURITY.md)

## Building from Source

RustBench requires Rust, Cargo and a compatible Windows GNU build toolchain.

```sh
cargo build --locked --release
```

Run automated tests:

```sh
cargo test --locked
```

## Roadmap

- Expanded hardware compatibility
- Improved sensor support
- Additional benchmark workloads
- Standardized performance scoring
- Linux support
- Performance and stability improvements

## Contributing

Bug reports, feature suggestions and contributions are welcome through [GitHub Issues](https://github.com/ScorOne/RustBench/issues).

## License

RustBench is licensed under the [MIT License](LICENSE).

Copyright (c) 2026 ScorOne.

See [Third-Party Notices](THIRD_PARTY_NOTICES.md) for dependency licensing information.
