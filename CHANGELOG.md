# Changelog

## 1.0.0-beta Deluxe completion pass

- Added capability-gated Vulkan FP64 and standalone GPU FP32 validation.
- Expanded GPU buffer verification to two data patterns and scoped readback mappings.
- Added a controlled RAM working-set sweep, stage timing for monitoring, and bounded sensor exports.
- Added the standard NVML installation folder, diagnostic TXT export and asynchronous monitor shutdown during TUI navigation.

## 1.0.0-beta Deluxe candidate

- Unified RAM scaling timing and advanced the benchmark methodology to 2.
- Added scalar integer dependency-chain latency, GPU dispatch round-trip latency and two integer workgroup variants.
- Scoped Radeon thermal cancellation to the active GPU workload with unique adapter matching and ADLX sample timestamps.
- Added optional System32 NVML sampling, Windows SMT and processor topology reporting, and process working set.
- Added vector floating-point cross-checks, read-only diagnostic health-volume selection, and contextual diagnostic exports.
- Added schema 3 statistics, including interpolated percentiles and Tukey outlier counts when sample sizes permit.

## 1.0.0-beta (release candidate)

- Added bounded hardware diagnostics for CPU, GPU, RAM, temporary files and historical Windows events.
- Moved TUI monitoring to a one-second worker with bounded snapshot storage and running summaries.
- Added plain-text export, backward-readable report metadata and session-only history opt-out.
- Bounded the benchmark worker update queue and disconnect it before an early join.


- Revised FP16 to use four independent chains with a binary16 CPU reference. Older single-chain results keep their original comparison identity.
- Added CPU wall-time fallback for invalid compute calibration timestamps, QD1 write readback validation, and a RAM copy-buffer allocation check.
- Corrected the terminal time estimate for CPU row counts and the detected worker limit.
- Added calibrated GPU compute batches and four independently validated FP32 chains.
- Added Windows overlapped random storage I/O, per-sample latency percentiles and explicit cached/direct labels.
- Added sample variability, elapsed time and scaling efficiency to benchmark summaries.

- Added file-based storage benchmarks for sequential, random and mixed I/O, with cached and direct modes, drive selection and bounded temporary files.
- Added an interactive first-launch guide, unit definitions, short summaries, and an optional detailed report view.
- Preserved CPU and RAM workloads, local history, profile handling, raw samples, offline exports and the existing engineering indices.
- Updated the Windows version, retained the application icon and optional signing, and rebuilt the portable EXE with a SHA-256 checksum.
- Added the embedded wgpu GPU compute suite for Vulkan and DirectX 12. Population-based ratings remain unavailable.

## Earlier development

- Added scalar and SIMD CPU workloads, the DRAM suite, hardware monitoring, a terminal interface, and portable Windows GNU packaging.


### Phase 2

- Added optional AMD ADLX monitoring and driver-limit Radeon benchmark cancellation.
- Added read-only Windows NVMe health and SMART warning queries.
- Added structured diagnostic exports, an AVX2 cross-check, and separate Windows event windows.
- Kept the timed workload inventory and comparison methodology.
