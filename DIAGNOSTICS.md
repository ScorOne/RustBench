# Hardware diagnostics

Choose **Hardware Diagnostics** in the existing menu or run `rustbench diagnostics`. Add `--output FILE.json` or `--output FILE.csv` for a structured findings export. Findings include observed evidence, scope, classification, source, interpretation, limits and a non-destructive next step. Exports create new files. The checks run once and can be cancelled between batches or when pending I/O and GPU work return. GPU diagnostics use automatic adapter selection. Use `--health-volume DIRECTORY` to select an existing volume for read-only health queries. The temporary file check still uses the default benchmark directory.

| Check | Evidence | Coverage |
| --- | --- | --- |
| CPU | Known answers for quick integer and FP64, runtime feature listing, AVX2 integer lane and AVX2/AVX-512F floating-point lane comparisons | Checks deterministic multiply/add and wrapping sequences on available paths |
| GPU | Integer dispatch, FP32 validation of 256 output lanes, and two opposing patterns across a 4 MiB device buffer | One adapter/backend and application-owned buffers, potentially in shared memory |
| RAM | Two opposing deterministic patterns with every allocated word checked | At most 64 MiB subject to available and total RAM limits. A bootable memory diagnostic can cover substantially more physical addresses. |
| Storage | SHA-256 over each of 256 blocks after flush and readback | One temporary 1 MiB file using cached I/O. Requires 512 MiB of caller-available space on the selected volume. |
| Windows | Separate capped counts for WHEA, Display event 4101, and storage warnings/errors from selected System log providers | Separate historical and in-diagnostic time windows use captured UTC boundaries. Historical lookback is seven days. Each count caps at 16. Event payloads and private identifiers are omitted. |

**Passed** means the bounded check completed and matched its reference or found zero matching events. **Warning** identifies observations such as historical records. **Failed** indicates observed invalid data or a short transfer. **Unsupported** identifies unavailable platform or device support. **Inconclusive** indicates errors that prevented a determination, such as access restrictions or an insufficient allocation budget. Windows event counts cannot identify a faulty component or attribute an event to a benchmark. Current errors are reported by the checks that observe them.

## Monitoring

| Metric | Provider and support |
| --- | --- |
| Total CPU utilization | Windows system-time deltas, where the process can observe the relevant processor group. First sample is N/A. |
| Logical processor and physical-core aggregate utilization | English PDH counters on supported single-group Windows systems. Core figures summarize logical counters. |
| CPU frequency | Windows processor power information, labeled OS-reported. Effective frequency, temperatures, package power and thermal throttling are N/A. |
| RAM | Windows physical total and available memory. Used percentage is derived. The RustBench process working set comes from Windows process memory counters. OS memory pressure is unavailable. |
| Radeon GPU | ADLX edge and hotspot temperatures, utilization, core and memory clock, chip and board power, used VRAM, and fan RPM when the driver reports support. Thermal throttling status remains N/A. |
| NVIDIA GPU | System32-only NVML fallback when ADLX is unavailable. Queries index zero for GPU temperature, utilization, memory utilization, clocks, reported power, fan percentage, framebuffer memory and clock-event bits. Each export is optional except those required to initialize and name the device. Physical validation is outstanding. |
| Storage | One startup snapshot for the default benchmark volume in standalone Monitor. Windows NVMe SMART/Health provides composite temperature, endurance estimate, spare, warning flags, media errors, hours and host writes if the controller exposes them. The diagnostic also queries Windows drive temperature sensor index 0 and SMART failure prediction where supported. SATA vendor-specific attributes and live activity remain unavailable. |

The TUI samples approximately once per second on a separate worker. CPU utilization, reported CPU frequency and physical RAM used show minimum, running mean, maximum and count. The wall time spent collecting and formatting samples is displayed separately. This number includes provider call latency and excludes worker startup, rendering and scheduling delays between samples.

RustBench uses short workloads, memory budgets and transfer ceilings. During the measured GPU stage, the Radeon guard requests cancellation at the driver-reported edge or hotspot range maximum, or after two consecutive one-second samples within 5 °C of that upper bound. Activation requires a single AMD adapter on the active backend, a single ADLX adapter, and matching provider and benchmark names. Ambiguity or a missing sample disables the corresponding comparison. CPU thermal guarding and Intel/NVIDIA GPU guarding are unavailable. GPU drivers and synchronous OS calls can delay cancellation.

Windows Event Log API reference. [Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/wes/querying-for-events)

Use `rustbench monitor --samples 40` for a bounded, approximately 40-second summary. Startup and shutdown time are outside the sampling cost. The ADLX driver is loaded from Windows System32 only. Unsupported readings remain N/A.

Use `monitor --samples 40 --output sensors.json`, with CSV or TXT as alternatives, to record a bounded history for CPU and RAM summaries, GPU provider readings and monitor timing stages. The history includes collector elapsed time, ADLX driver timestamp where available, units, source and availability. Windows thread CPU time is cumulative after collector startup. Stage wall times include scheduling delays. The history does not persist automatically when the monitor runs in the TUI.

AMD ADL was evaluated, including its legacy and deprecated PMLog interfaces. ADLX supplies supported Radeon measurements. Intel IGCL and Ryzen Master Monitoring SDK remain candidates for future providers. The AMD and NVIDIA modules come from the installed display driver. The monitor marks a live snapshot stale after three seconds without an update.

References. [AMD ADLX metrics](https://gpuopen.com/manuals/adlx/adlx-sdk-references/adlx-interfaces/performance-monitoring/iadlxgpumetrics/) · [AMD thermal ceiling example](https://gpuopen.com/learn/how-goals-delivers-performance-handheld-pcs-part1/) · [Microsoft NVMe property queries](https://learn.microsoft.com/en-us/windows/win32/fileio/working-with-nvme-devices) · [Microsoft SMART prediction](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddstor/ni-ntddstor-ioctl_storage_predict_failure) · [NVIDIA NVML](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceQueries.html) · [Intel IGCL](https://intel.github.io/drivers.gpu.control-library/Control/api.html) · [AMD Ryzen monitoring SDK](https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html)
