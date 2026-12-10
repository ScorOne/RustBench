# RustBench measurements

## Measurement methodology

Each row starts with a 250 ms warm-up. RustBench then reports the median, minimum, maximum, and sample standard deviation (with denominator *n* − 1) from repeated measurements. Rates use decimal units. A monotonic wall clock is checked between batches. Full batches count against the actual elapsed time, which can run past the requested duration by a batch and any scheduling delay. The suite runs rows serially and prepares input buffers before the timed intervals. The operating system controls affinity, scheduling, clocks and power.

GB/s and MB/s count billions and millions of payload bytes per second. Gop/s counts billions of operations of the stated mix per second. IOPS counts completed application requests per second. Nanoseconds (ns) and milliseconds (ms) are billionths and thousandths of a second. Throughput and IOPS are higher-is-better and latency is lower-is-better for matching workloads.

### Full suite

| Workload | Method |
| --- | --- |
| Integer, FP32 and FP64 | Four independently seeded register chains run for 4,096 steps per batch. Each step is a wrapping i32 multiply and XOR, or a separately rounded floating-point multiply and add. Each lane counts as two operations. The x86-64 scalar baseline uses scalar instructions. AVX2 uses 8 i32/FP32 or 4 FP64 lanes per vector. AVX-512F uses 16 i32/FP32 or 8 FP64 lanes per vector. These are throughputs for the stated instruction mixes and dependency structure. |
| SHA-256 | Hashes a fixed 64 KiB synthetic byte buffer in software and includes SHA-256 padding and finalization. MB/s uses the original message length. The feature list may report SHA instructions even though this workload uses the portable implementation. |
| FP32 matrix multiplication | Multiplies two deterministic 96×96 row-major matrices, looping over output rows, the shared dimension and then output columns. The batch includes clearing the output. Gop/s counts two operations per multiply-add pair. |
| Compression and decompression | Uses byte-oriented run-length encoding with `(length, value)` pairs and run lengths of up to 255 bytes. A fixed-seed generator builds 64 KiB of repeated-byte runs. Compression measures original input bytes and decompression measures recovered output bytes. Both reuse buffers allocated before measurement. |
| L1, L2 and L3 read bandwidth | CPUID supplies the data or unified cache geometry. Each buffer is usually half of the reported cache size, with a three-quarter size fallback when needed to exceed the immediately smaller cache. The buffer is rounded down to whole lines and capped at 32 MiB. The kernel streams through the buffer in chunks of up to 32 KiB and consumes the sum. GB/s counts payload bytes read. |
| L1, L2 and L3 load latency | Uses the same working set as the bandwidth row. A fixed-seed Sattolo shuffle links one index per cache line in a single cycle. Each load determines the address of the next. The result is elapsed nanoseconds per load, including the loop's overhead. |
| Branch prediction | x86 inline assembly executes a conditional jump for each byte in a 64 KiB pattern. The predictable pattern alternates runs of 64 zeros and 64 ones. The pseudorandom pattern shuffles the same bytes with a fixed seed, keeping the proportion of taken branches identical. The rate counts branch decisions, including the loop and input-load overhead. |
| Thread scaling | Runs the quick-mode integer kernel at 1, 2, 4, and successive powers of two up to the selected limit, including the limit itself. Rates are aggregate millions of completed kernel iterations per second. |

On x86, RustBench prints the CPUID brand string and checks relevant instruction features through Rust's runtime detection. AVX2 and AVX-512F run in separate functions only when detection confirms CPU and operating system support for the required vector state. Unavailable variants are reported as skipped. Cache rows are skipped when the geometry is unavailable or the bounded working set cannot exceed the smaller cache. The cache rows target working-set sizes. Prefetching, shared caches, thread migration, and address translation can all affect the result. On other architectures, model and feature reporting is limited to the architecture name and x86-specific measurements are unavailable.

For comparisons, use the same release build, parameters and machine conditions. Allow temperature to stabilize and keep competing workloads consistent. The output contains measured rates and latencies in their original units.

### Quick suite and scaling kernel

- The integer kernel applies three XOR-shifts and a wrapping multiplication to a dependent `u64` state. The floating-point kernel iterates the logistic map with a dependent `f64` state. Every completed kernel iteration counts once.
- The program reports millions of kernel iterations per second.
- The kernels feed their state across batches of 4,096 iterations. `std::hint::black_box` obscures the starting value and each batch result. A monotonic `Instant` is checked between batches, and every full batch is counted against the actual elapsed time.
- For multi-thread samples, the timer starts after every worker reaches the start gate. Workers share a start time and deadline, and throughput is total completed iterations divided by wall time through the last worker's measurement. Scheduling delays, including wake-up delays, can affect the result. The application leaves affinity and power management to the operating system.

## DRAM

- Each buffer is chosen from 128, 256, or 512 MiB and must be at least twice the reported aggregate data/unified cache capacity. The combined buffers must fit within half of available and one sixteenth of total physical memory, with at least 512 MiB left available. RustBench checks free memory again before allocating the copy buffer. Buffer initialization occurs before timing. The suite skips DRAM measurement when it cannot identify a safe working set.
- Sequential read reduces words, write fills the destination, and copy counts each payload byte once. The normal batch is 2 MiB. The block-size sweep uses 4, 64, and 256 KiB batches against the same working set. Read scaling uses nonoverlapping ranges and a common start.
- Sequential and independent random loads use a 64-byte stride. Random-load results include pseudorandom indexing and may benefit from overlapping loads. Pointer chase uses a deterministic single cycle in which every loaded word determines the next address. Results include loop overhead and address translation. A large working set reduces cache residency, but external load and paging can still affect results.
- Optional integrity testing writes and verifies two opposing position-dependent patterns to a buffer of up to 64 MiB. The result cannot guarantee detection of every hardware fault.

## Storage methodology v2

Storage testing is opt-in. The selected directory must reside on a local fixed or removable writable volume with at least 512 MiB of caller-available space. The program opens a uniquely named 32 MiB file with exclusive creation and Windows delete-on-close. The operating system releases it when the application closes the handle. Existing files are never opened for benchmark I/O. A separate zero-access handle may query volume metadata. No benchmark opens a raw physical disk or modifies a partition.

The file is initialized and two sentinel blocks are checked before timed samples. Each QD1 sample that writes verifies its last completed write by reading it back after timing. QD1 means synchronous I/O with one request at a time. QD8 bursts submit up to eight Windows overlapped 4 KiB requests to distinct offsets and drain each burst before issuing the next. The operating system or driver may complete some requests immediately, so actual outstanding depth can be lower. Mixed QD1 I/O alternates reads and writes. Sequential transfers use 256 KiB blocks. Cached sequential reads traverse up to 32 MiB per sample. Direct sequential reads may loop over the same file for up to 256 MiB or the time limit. Sequential writes are capped at 8 MiB per sample. QD1 random workloads each have a 2 MiB transfer cap. QD8 workloads each have a 1 MiB cap. Including warm-ups, initialization, and 11 measured samples, the maximum application-issued write traffic is 176 MiB. Requests already in flight can finish after the sample budget. Cancelled overlapped requests are drained before the program releases their buffers. OS or device write amplification is outside these limits.

MB/s and IOPS count completed payload and requests over the sample's actual wall time. The report includes that time, the mean request latency and nearest-rank p50, p95 and p99 within each sample, followed by statistics across samples. QD1 latency includes any seek; QD8 latency runs from submission to observed completion. Check completed request counts when interpreting high percentiles for short samples. Cached mode includes the Windows file cache and can measure RAM speed. Direct mode requests unbuffered I/O and write-through with aligned buffers. Controller caching, file-system filters, flash state and other system activity can still affect direct results. This is a bounded file test, so even repeated direct reads and the best sample do not characterize steady-state media throughput. Cached and direct rows have distinct comparison identities.

[Windows file buffering and alignment](https://learn.microsoft.com/windows/win32/fileio/file-buffering) · [Storage property queries](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-ioctl_storage_query_property)

## GPU compute methodology

RustBench embeds WGSL and validates a short integer dispatch before accepting an adapter. Automatic mode prefers discrete adapters and tries Vulkan before DirectX 12 for the same PCI vendor/device pair. A failed initialization or probe may fall back to another adapter/backend. Once measurement starts, a failed GPU workload reports an error and does not mix data across backends.

- FP32 dispatches 262,144 invocations in workgroups of 64. Each invocation runs four independent, input-seeded FMA chains for 256 iterations and stores all four outputs. The count is 536,870,912 floating-point operations per dispatch (one multiply and one add per FMA). The independent chains expose more instruction-level parallelism. FP16 uses the same invocation count, four-chain structure and multipliers, with binary16 arithmetic and exactly representable six-bit input biases. Its CPU reference explicitly rounds to binary16 and checks both fused and separately rounded execution. Both precision variants count 536,870,912 floating-point operations per dispatch. The FP16 comparison identity changed because the prior version used one chain. Fewer independent chains can expose dependency latency. Driver lowering, register use, clock behavior and native half-rate execution can also affect the precision ratio. Integer compute counts one wrapping multiply and one XOR per iteration. The matrix benchmark computes a 256×256 FP32 product using one thread per output and counts two operations per inner iteration.
- The read workload reduces a device buffer to observable output. The write workload stores a generated pattern. Copy uses a native buffer-to-buffer command and counts payload bytes once. Each device buffer is 96 MiB on discrete adapters or 32 MiB on other hardware. Cache residency may contribute, so the results measure device-buffer throughput and are not a claim about uncached physical VRAM speed.
- The sphere workload shades a 512×512 RGBA image with a compute shader and reports millions of output pixels per second. It has no display, presentation, or game loop.
- Upload and download each transfer 16 MiB. Upload includes CPU staging and queue completion. Download includes copying from device to a staging buffer, mapping it and copying bytes into host memory. Transfer rates use CPU wall time and may reflect unified memory.
- Compute dispatches are calibrated and batched in groups of 1–16 targeting about 2 ms of work. GPU timestamps bracket the first and last compute passes, or the copy commands, and intervals are checked against the host submit-and-wait envelope. CPU wall time is identified where used. An invalid compute calibration timestamp selects CPU wall time for the whole row. A timestamp failure after calibration rejects that row. One batch is in flight at a time. Each workload warms up for 250 ms and reports repeated measurements. CPU references check sampled GPU output positions, including all four FP32 chains, before reporting. Download validation checks every word from the final batch outside its timed interval. GPU execution time is not a hardware utilization sensor.

## Reference and scoring policy v1

Standardized CPU, GPU, RAM, Storage and Overall System Scores require a documented compatible reference population. No such population is included. This candidate displays **Insufficient reference data** and does not award Excellent, Above Average, Average, Below Average, or Poor. Comparisons against a selected local report are percentage differences, not population ratings.

The existing measurement indices remain available for historical continuity. They are separate from standardized scores:

| Legacy index v1 | Formula |
| --- | --- |
| CPU Overall | Geometric mean of scalar i32, FP32 and FP64 median rates expressed in Gop/s. |
| Memory Bandwidth | Geometric mean of the 1-thread read, write and copy medians expressed in GB/s. |
| Memory Latency | 1000 divided by the DRAM pointer-chase median in ns/load. |
| RAM Overall | Geometric mean of Memory Bandwidth and Memory Latency, weighted 50% each. |
| Combined System | Geometric mean of CPU Overall and RAM Overall, weighted 50% each. |
| Performance Consistency | 100 divided by one plus the mean per-workload coefficient of variation. |

Unavailable components give unavailable dependent indices. The reference policy does not adopt standardized weights or a normalization formula until the dataset and matching workloads are defined.

## Measurement inventory

A methodology 2 full run with 12 workers, all three cache levels, AVX2, AVX-512F, FP16, FP64, all three integer GPU workgroup widths, and one selected storage mode has 103 rows. Hardware, worker limits and optional categories determine the actual row count. The integrity check reports pass, mismatch or skipped separately.

| Category | Rows in this configuration | Measurements |
| --- | ---: | --- |
| CPU arithmetic | 10 | Scalar, AVX2 and AVX-512F for each of i32, FP32 and FP64 (Gop/s). Scalar floating point uses scalar SSE/SSE2 instructions on x86-64. The additional scalar dependent-chain row counts each wrapping multiply and XOR pair as one step and includes loop overhead (ns/step). |
| CPU applications | 4 | SHA-256, RLE encode and RLE decode (MB/s), and FP32 matrix multiplication (Gop/s). |
| CPU cache | 6 | L1, L2 and L3 reads (GB/s) and dependent loads (ns/load). |
| CPU branches | 2 | Predictable and pseudorandom input patterns (Mbranch/s). |
| CPU scaling | 5 | Integer kernel at 1, 2, 4, 8 and 12 workers (Miter/s). Quick CPU separately offers integer and floating-point rows at 1 and the selected worker count. |
| DRAM | 13 | Read, write and copy at 1 worker (GB/s), three read block sizes (GB/s), sequential, random and dependent loads (ns/load), and four additional read scaling rows (GB/s). |
| GPU | 14 | Integer, FP32, FP16, FP64 and matrix arithmetic (Gop/s), buffer read, write and copy (GB/s), sphere output (Mpixel/s), upload and download (GB/s), integer throughput at two additional workgroup widths, and one single-workgroup dispatch round trip (ms/dispatch). |
| Storage | 49 | Five QD1 workloads and two QD8 workloads in the selected mode. Each reports MB/s, IOPS, mean, p50, p95 and p99 request latency (ns/op), and actual sample time (ms). |

Thread scaling uses the multi-worker median divided by the equivalent single-worker median for speedup. Efficiency is speedup divided by the worker count and expressed as a percentage. The reports calculate sample CV as sample standard deviation divided by arithmetic mean.

GPU and CPU rows use time-targeted samples. Storage samples end at the time or transfer ceiling, whichever comes first, after accounting for requests already in flight. GPU sampling also has a batch ceiling. The terminal estimate uses configured sample budgets and may differ because of unsupported rows, preparation, or work that reaches a ceiling early.


## Counting rows

The Phase 2 configuration had 98 metric rows across 56 configured workload instances and 32 workload families. The expanded Deluxe configuration has 103 rows across 61 configured instances. FP64 is a precision variant of GPU compute under this family count. Each of the seven storage instances contributes seven metrics. Workgroup sizes, CPU vector widths, cache levels, branch patterns, thread counts, RAM block sizes and QD1/QD8 are variants within their respective workload families. The separate memory sweep, repeated samples and diagnostics are outside these counts.

Methodology 2 uses the same reset-at-sample-start read loop and time denominator for every RAM scaling row. The total buffer size stays constant across worker counts. Reuse within worker partitions, placement and scheduler effects can still affect measured scaling. The application rejects cross-methodology comparisons and can still read and compare historical reports with the same methodology and settings.

The GPU integer workgroup comparison runs fixed widths of 32, 64 and 128 when device limits permit, at the same invocation count and integer step count. The default width for other existing kernels remains 64. Each variant is calibrated and validated independently. The single-workgroup round trip is CPU wall time for encoding, submission, a 64-lane integer dispatch and completion. Pipeline creation and result validation occur outside that interval. The result includes host/driver and GPU work.

The FP64 row uses wgpu's native Vulkan FP64 capability. Its four seeded chains use a double-precision multiply/add pair at each step. An independent binary64 CPU reference checks selected lanes for finite and numerically consistent results. Existing GPU rows retain their methodology and comparison keys.

`ram --stream-sweep` runs the same timed read loop over 1, 8, 64 and 256 MiB at one worker and increasing worker counts. It allocates one shared working set at a time, partitions it into disjoint slices, and skips sizes beyond the memory budget. Small sets deliberately capture cache reuse. Use the same working set and worker count when comparing reports.

JSON schema 3 adds per-row derived statistics. TXT and CSV include p10 and p90 for ten or more samples, using linear interpolation. Tukey outlier counts use 1.5 interquartile ranges for eight or more samples. All samples remain in the calculations. Rows at or above 10 percent sample CV receive an advisory. Short and potentially correlated runs do not establish an independent sampling model for a confidence interval.
