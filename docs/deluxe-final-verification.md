# RustBench v1.0.0-beta verification

The Windows x86-64 beta was exercised on the single configuration listed under [Tested Hardware](../README.md#tested-hardware).

- The full system suite supports up to 103 measurement rows, subject to the selected workloads and available hardware features.
- Automated checks cover benchmark validation, report handling and hardware feature detection. Release verification previously passed formatting, compilation, 46 automated tests, strict Clippy and the locked Windows GNU release build.
- The Windows executable is unsigned. Broader physical hardware validation and additional sensor testing are outstanding.

See [benchmark methodology](../BENCHMARKS.md), [hardware compatibility](compatibility.md), and [diagnostics and monitoring](../DIAGNOSTICS.md).
