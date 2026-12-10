# Hardware compatibility and troubleshooting

RustBench targets Windows 10 and Windows 11 on x86-64. The release executable uses a generic CPU baseline. The CPU suite dispatches AVX2 and AVX-512 only when runtime feature detection permits them. Unsupported CPU features and unsafe DRAM working sets produce skipped rows.

## Compatibility matrix

Physical testing covered the configuration listed under [Tested Hardware](../README.md#tested-hardware). Broader hardware validation and sensor testing are outstanding.

| Area | Implemented behavior | Evidence and limits |
| --- | --- | --- |
| Tested AMD CPU | Scalar, AVX2, AVX-512F, cache, scaling, topology | SIMD workloads depend on runtime feature detection. |
| Other Ryzen, Threadripper, EPYC, older AMD, Intel Core, Core Ultra and Xeon | Generic x86-64 paths, runtime SIMD gating, Windows topology | Untested physically. Processor group and mixed efficiency class parsing exercised with fixtures. Group-spanning CPU telemetry, SMT-affinity comparisons and heterogeneous placement are outstanding. |
| Tested AMD GPU | Vulkan, DirectX 12, ADLX, timestamped guard input | Thermal trips and ambiguous adapter selection were tested with simulated inputs. |
| Other Radeon and AMD iGPU | wgpu capability checks and ADLX where exposed | Untested physically. Guard becomes unavailable on ambiguous AMD configurations. Shared memory may contribute to reported GPU buffer throughput. |
| GeForce and NVIDIA professional GPUs | Vulkan/DX12 capability checks and NVML fallback for System32 and standard NVSMI installs | Untested physically. Native output handling was tested with mock responses. Device-bound NVIDIA monitoring and safety are outstanding. |
| Intel Arc and Intel integrated graphics | Vulkan/DX12 capability checks | Untested physically. Intel-specific sensor provider unavailable. |
| DDR5 | Bounded data buffers, stream and dependent read tests, SMBIOS labels when available | SMBIOS labels depend on firmware reporting. |
| DDR3, DDR4, LPDDR and ECC | OS-visible memory workloads and optional SMBIOS reporting | Untested physically. ECC-specific counters and DIMM-level attribution unavailable. |
| SATA SSD | Cached/direct storage, QD1/QD8, optional temperature and SMART prediction | I/O mode and SMART availability depend on the filesystem, device, driver and access. |
| NVMe | File workloads and read-only Windows NVMe SMART/Health decoder | Decoder exercised with fixtures. Live health decoding remains unverified. |
| HDD, external SSD, USB, RAID and virtual devices | File-level I/O on writable local volumes, subject to alignment and driver support | Untested physically. Health mapping requires a single reported disk extent. |
| Windows 10 and Linux | Conditional platform boundaries and a generic x86-64 target | Windows 10 remains untested. Linux build and hardware verification are outstanding. |

- **GPU compute.** Vulkan requires the loader and a normal installed GPU driver. DirectX 12 uses the Windows system shader compiler (FXC), so the application does not ship DXC or require a GPU SDK. FXC does not expose native FP16 for this benchmark. Use `gpu --list` and `gpu --probe --backend vulkan|dx12` to diagnose initialization. Software adapters are excluded.
- **GPU FP64.** The optional Vulkan workload requires wgpu's native FP64 feature. DirectX 12 skips this row.
- **Storage.** Local SSD, NVMe and HDD volumes use the same file-based methodology. Bus and seek-penalty data may be unavailable behind USB bridges, RAID, virtualization or restrictive drivers. A direct-mode error may indicate unsupported file-system flags or alignment. Try cached mode and label the result accordingly.
- **Free space and memory.** Select a writable directory with the required free space. A skipped RAM row means RustBench could not establish a safe working set larger than cache.
- **Stalled storage request.** Ctrl+C is checked between synchronous requests. A driver may delay completion of a request already in progress. Windows closes the temporary handle when the process exits.
- **History or export errors.** Check permissions and available space. Exports refuse to overwrite existing files. Set a writable `RUSTBENCH_HOME` or run in a writable portable directory.
- **Terminal.** Use a terminal with keyboard input and resize if the menu does not fit. On narrow screens Tab switches between the two panels.
- **Startup and verification.** Compare the executable's SHA-256 to the published checksum. If Windows reports a missing DLL, record its name and OS build for diagnosis. Keep existing Windows security settings.

See the [clean-machine checklist](windows-clean-machine.md) for hardware and OS combinations that still need validation.
