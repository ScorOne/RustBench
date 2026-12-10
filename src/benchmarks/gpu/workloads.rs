use std::{cell::RefCell, hint::black_box, io, time::Instant};

use super::{buffer, fail, Gpu, Sink};
use crate::cancellation;
use wgpu as w;

const MIB: usize = 1024 * 1024;
const LANES: usize = 262_144;
const MATRIX: usize = 256;
const TRANSFER: u64 = 16 * MIB as u64;
const STORAGE: w::BufferUsages = w::BufferUsages::STORAGE
    .union(w::BufferUsages::COPY_SRC)
    .union(w::BufferUsages::COPY_DST);
const MAP: w::BufferUsages = w::BufferUsages::MAP_READ.union(w::BufferUsages::COPY_DST);

fn pattern(index: usize) -> u32 {
    (index as u32).wrapping_mul(1664525) ^ 0x79b9f4a7
}

fn integer(mut value: u32) -> u32 {
    for _ in 0..256 {
        value = (value ^ 0x9e3779b9).wrapping_mul(1664525);
    }
    value
}

fn module(gpu: &Gpu, source: &'static str) -> w::ShaderModule {
    gpu.device.create_shader_module(w::ShaderModuleDescriptor {
        label: Some("RustBench embedded WGSL"),
        source: w::ShaderSource::Wgsl(source.into()),
    })
}

struct Kernel {
    pipeline: w::ComputePipeline,
    bindings: w::BindGroup,
    groups: (u32, u32),
}

impl Kernel {
    fn new(
        gpu: &Gpu,
        module: &w::ShaderModule,
        entry: &str,
        input: Option<&w::Buffer>,
        output: &w::Buffer,
        groups: (u32, u32),
        constants: &[(&str, f64)],
    ) -> io::Result<Self> {
        let pipeline = gpu
            .device
            .create_compute_pipeline(&w::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: w::PipelineCompilationOptions {
                    constants,
                    ..Default::default()
                },
                cache: None,
            });
        gpu.check()?;
        let mut entries = Vec::new();
        if let Some(input) = input {
            entries.push(w::BindGroupEntry {
                binding: 0,
                resource: input.as_entire_binding(),
            });
        }
        entries.push(w::BindGroupEntry {
            binding: 1,
            resource: output.as_entire_binding(),
        });
        let bindings = gpu.device.create_bind_group(&w::BindGroupDescriptor {
            label: Some(entry),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        gpu.check()?;
        Ok(Self {
            pipeline,
            bindings,
            groups,
        })
    }

    fn dispatch(&self, encoder: &mut w::CommandEncoder, query: Option<&w::QuerySet>) {
        self.dispatch_batch(encoder, query, 1);
    }

    fn dispatch_batch(
        &self,
        encoder: &mut w::CommandEncoder,
        query: Option<&w::QuerySet>,
        count: u32,
    ) {
        for index in 0..count {
            let first = index == 0;
            let last = index + 1 == count;
            let mut pass = encoder.begin_compute_pass(&w::ComputePassDescriptor {
                label: None,
                timestamp_writes: query.filter(|_| first || last).map(|query_set| {
                    w::ComputePassTimestampWrites {
                        query_set,
                        beginning_of_pass_write_index: first.then_some(0),
                        end_of_pass_write_index: last.then_some(1),
                    }
                }),
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.dispatch_workgroups(self.groups.0, self.groups.1, 1);
        }
    }
}

fn validate(
    gpu: &Gpu,
    output: &w::Buffer,
    indices: &[usize],
    expected: impl Fn(usize, u32) -> bool,
) -> io::Result<()> {
    let staging = buffer(
        &gpu.device,
        (indices.len() * 4).next_multiple_of(8) as u64,
        MAP,
    );
    let mut encoder = gpu.encoder();
    for (position, &index) in indices.iter().enumerate() {
        encoder.copy_buffer_to_buffer(
            output,
            (index * 4) as u64,
            &staging,
            (position * 4) as u64,
            4,
        );
    }
    gpu.emit(encoder)?;
    gpu.mapped(&staging, |data| {
        for (&index, bytes) in indices.iter().zip(data.as_chunks::<4>().0) {
            let actual = u32::from_le_bytes(*bytes);
            if !expected(index, actual) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("GPU result validation failed at word {index}: {actual:#x}"),
                ));
            }
        }
        Ok(())
    })?
}

pub(super) fn probe(gpu: &Gpu) -> io::Result<()> {
    let shader = module(gpu, include_str!("kernels.wgsl"));
    let input = buffer(&gpu.device, 256, STORAGE);
    let output = buffer(&gpu.device, 256, STORAGE);
    let data: Vec<_> = (0..64).flat_map(|i| pattern(i).to_le_bytes()).collect();
    gpu.queue.write_buffer(&input, 0, &data);
    let kernel = Kernel::new(gpu, &shader, "integer", Some(&input), &output, (1, 1), &[])?;
    let mut encoder = gpu.encoder();
    kernel.dispatch(&mut encoder, None);
    gpu.emit(encoder)?;
    let indices: [usize; 64] = std::array::from_fn(|i| i);
    validate(gpu, &output, &indices, |index, value| {
        value == integer(pattern(index))
    })
}

pub(super) fn check_integrity(gpu: &Gpu) -> io::Result<()> {
    const BYTES: u64 = 4 * 1024 * 1024;
    let source = buffer(&gpu.device, BYTES, STORAGE);
    let device_copy = buffer(&gpu.device, BYTES, STORAGE);
    let staging = buffer(&gpu.device, BYTES, MAP);
    let mut chunk = vec![0_u8; 64 * 1024];
    for mask in [0, u32::MAX] {
        for block in 0..BYTES as usize / chunk.len() {
            crate::cancellation::check()?;
            let offset = block * chunk.len();
            for (i, word) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *word = (pattern(offset / 4 + i) ^ mask).to_le_bytes();
            }
            gpu.queue.write_buffer(&source, offset as u64, &chunk);
        }
        let mut encoder = gpu.encoder();
        encoder.copy_buffer_to_buffer(&source, 0, &device_copy, 0, BYTES);
        encoder.copy_buffer_to_buffer(&device_copy, 0, &staging, 0, BYTES);
        gpu.emit(encoder)?;
        gpu.mapped(&staging, |data| {
            for (index, word) in data.as_chunks::<4>().0.iter().enumerate() {
                if index.is_multiple_of(8192) {
                    crate::cancellation::check()?;
                }
                if u32::from_le_bytes(*word) != pattern(index) ^ mask {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("GPU buffer readback mismatch at word {index}"),
                    ));
                }
            }
            Ok(())
        })??;
    }
    Ok(())
}

pub(super) fn check_fp32(gpu: &Gpu) -> io::Result<()> {
    let shader = module(gpu, include_str!("kernels.wgsl"));
    let input = buffer(&gpu.device, 1024, STORAGE);
    let output = buffer(&gpu.device, 1024, STORAGE);
    let data: Vec<_> = (0..256).flat_map(|i| pattern(i).to_le_bytes()).collect();
    gpu.queue.write_buffer(&input, 0, &data);
    let kernel = Kernel::new(gpu, &shader, "fp32", Some(&input), &output, (1, 1), &[])?;
    let mut encoder = gpu.encoder();
    kernel.dispatch(&mut encoder, None);
    gpu.emit(encoder)?;
    let indices: [usize; 256] = std::array::from_fn(|i| i);
    validate(gpu, &output, &indices, |index, word| {
        close(fp32_reference(index), word)
    })
}

fn fp32_reference(index: usize) -> f32 {
    let bias = ((pattern(index) & 65535) + 1) as f32 / 262144.0;
    let scale = [0.9921875, 0.98828125, 0.984375, 0.98046875][index % 4];
    (0..256).fold(bias, |value, _| value.mul_add(scale, bias))
}

fn close(expected: f32, actual: u32) -> bool {
    (expected - f32::from_bits(actual)).abs() <= 0.0005 * expected.abs().max(1.0)
}

fn matrix_value(index: usize) -> f32 {
    ((index.wrapping_mul(17) ^ (index >> 4)) & 127) as f32 / 128.0
}

fn pixel(index: usize) -> u32 {
    let x = (index as u32 % 512) as f32 / 256.0 - 255.5 / 256.0;
    let y = (index as u32 / 512) as f32 / 256.0 - 255.5 / 256.0;
    let r2 = x * x + y * y;
    let (r, g, b) = if r2 < 0.64 {
        let light = ((-0.4 * x + 0.2 * y + 0.9 * (0.64 - r2).sqrt()) / 0.8).clamp(0.0, 1.0);
        (
            (15.0 + 60.0 * light) as u32,
            (30.0 + 180.0 * light) as u32,
            (45.0 + 180.0 * light) as u32,
        )
    } else {
        (14, 24, 32)
    };
    r | (g << 8) | (b << 16) | 0xff00_0000
}

struct Work<'a> {
    gpu: &'a Gpu,
    shader: w::ShaderModule,
    source: w::Buffer,
    destination: w::Buffer,
    bytes: usize,
}

impl Work<'_> {
    fn label(&self, name: &str, gpu_time: bool) -> String {
        format!(
            "GPU {name} [{:?}; {}]",
            self.gpu.info.backend,
            self.gpu.timing(gpu_time)
        )
    }

    fn dispatch_round_trip(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        let output = buffer(&self.gpu.device, 256, STORAGE);
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "integer",
            Some(&self.source),
            &output,
            (1, 1),
            &[],
        )?;
        sink.run(
            self.label("Single-workgroup dispatch round trip", false),
            "ms/dispatch",
            1.0,
            || {
                self.gpu
                    .timed(false, |encoder, _| kernel.dispatch(encoder, None))
            },
            || {
                let indices: [usize; 64] = std::array::from_fn(|i| i);
                validate(self.gpu, &output, &indices, |index, value| {
                    value == integer(pattern(index))
                })
            },
        )
    }

    fn compute(
        &self,
        sink: &mut Sink<'_>,
        name: &str,
        unit: &str,
        quantity: f64,
        kernel: &Kernel,
        validate_output: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let single_dispatch = |gpu_time| {
            self.gpu
                .timed(gpu_time, |encoder, query| kernel.dispatch(encoder, query))
        };
        let mut gpu_time = self.gpu.timestamps.is_some();
        let calibration = match single_dispatch(gpu_time) {
            Err(error) if gpu_time && error.kind() == io::ErrorKind::InvalidData => {
                writeln!(sink.output, "GPU {name}: {error}. Using CPU wall time.")?;
                gpu_time = false;
                single_dispatch(false)?
            }
            result => result?,
        };
        // Aim for roughly two milliseconds of work without increasing queue depth.
        let count = (2_000_000 / calibration.as_nanos().max(1)).clamp(1, 16) as u32;
        sink.run(
            self.label(&format!("{name} (batch v2)"), gpu_time),
            unit,
            quantity * f64::from(count),
            || {
                self.gpu.timed(gpu_time, |encoder, query| {
                    kernel.dispatch_batch(encoder, query, count)
                })
            },
            validate_output,
        )
    }

    fn arithmetic(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        let indices = [0, 41, 4095, 65_538, LANES - 1];
        let groups = ((LANES / 64) as u32, 1);
        let operations = (LANES * 256 * 2) as f64 / 1e9;
        let limits = self.gpu.device.limits();
        for (size, entry, name) in [
            (64, "integer", "Integer compute"),
            (32, "integer_wg32", "Integer compute WG32"),
            (128, "integer_wg128", "Integer compute WG128"),
        ] {
            let group_count = LANES as u32 / size;
            if size > limits.max_compute_invocations_per_workgroup
                || size > limits.max_compute_workgroup_size_x
                || group_count > limits.max_compute_workgroups_per_dimension
            {
                writeln!(
                    sink.output,
                    "GPU {name} skipped: workgroup configuration exceeds device limits."
                )?;
                continue;
            }
            let kernel = Kernel::new(
                self.gpu,
                &self.shader,
                entry,
                Some(&self.source),
                &self.destination,
                (group_count, 1),
                &[],
            )?;
            self.compute(sink, name, "Gop/s", operations, &kernel, || {
                validate(self.gpu, &self.destination, &indices, |index, value| {
                    value == integer(pattern(index))
                })
            })?;
        }
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "fp32",
            Some(&self.source),
            &self.destination,
            groups,
            &[],
        )?;
        self.compute(
            sink,
            "FP32 compute 4 chains",
            "Gop/s",
            operations * 4.0,
            &kernel,
            || {
                validate(
                    self.gpu,
                    &self.destination,
                    &[0, 1, 2, 3, 8191, LANES * 4 - 1],
                    |index, value| close(fp32_reference(index), value),
                )
            },
        )?;
        if self.gpu.features.contains(w::Features::SHADER_F16) {
            let shader = module(self.gpu, include_str!("half.wgsl"));
            let kernel = Kernel::new(
                self.gpu,
                &shader,
                "fp16",
                Some(&self.source),
                &self.destination,
                groups,
                &[],
            )?;
            self.compute(
                sink,
                "FP16 compute 4 chains",
                "Gop/s",
                operations * 4.0,
                &kernel,
                || {
                    validate(
                        self.gpu,
                        &self.destination,
                        &[0, 1, 2, 3, 8191, LANES * 4 - 1],
                        |index, word| {
                            let actual = f32::from_bits(word);
                            [false, true].into_iter().any(|fused| {
                                let expected = half_reference(pattern(index), index % 4, fused);
                                (actual - expected).abs() <= expected / 512.0
                            })
                        },
                    )
                },
            )?;
        } else {
            writeln!(
                sink.output,
                "GPU FP16 skipped: adapter/compiler does not expose SHADER_F16."
            )?;
        }
        Ok(())
    }

    fn double_precision(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        if !self.gpu.features.contains(w::Features::SHADER_F64) {
            return writeln!(
                sink.output,
                "GPU FP64 skipped: backend does not expose SHADER_F64."
            );
        }
        let shader = module(self.gpu, include_str!("double.wgsl"));
        let kernel = Kernel::new(
            self.gpu,
            &shader,
            "fp64",
            Some(&self.source),
            &self.destination,
            ((LANES / 64) as u32, 1),
            &[],
        )?;
        self.compute(
            sink,
            "FP64 compute 4 chains",
            "Gop/s",
            (LANES * 256 * 4 * 2) as f64 / 1e9,
            &kernel,
            || {
                let indices = [0, 1, 2, 3, 8191, LANES * 4 - 1];
                let staging = buffer(&self.gpu.device, (indices.len() * 8) as u64, MAP);
                let mut encoder = self.gpu.encoder();
                for (offset, index) in indices.iter().enumerate() {
                    encoder.copy_buffer_to_buffer(
                        &self.destination,
                        (*index * 8) as u64,
                        &staging,
                        (offset * 8) as u64,
                        8,
                    );
                }
                self.gpu.emit(encoder)?;
                self.gpu.mapped(&staging, |data| {
                    for (&index, &bytes) in indices.iter().zip(data.as_chunks::<8>().0) {
                        let bias = f64::from((pattern(index) & 65535) + 1) / 262144.0;
                        let scale = [0.9921875, 0.98828125, 0.984375, 0.98046875][index % 4];
                        let expected = (0..256).fold(bias, |value, _| value * scale + bias);
                        let actual = f64::from_le_bytes(bytes);
                        if !actual.is_finite() || (actual - expected).abs() > 2e-13 * expected {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("FP64 mismatch at lane {index}: {actual} vs {expected}"),
                            ));
                        }
                    }
                    Ok(())
                })?
            },
        )
    }

    fn memory(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        const READ_LANES: usize = 131_072;
        let rows = self.bytes / (READ_LANES * 4);
        let size = self.bytes / MIB;
        let gigabytes = self.bytes as f64 / 1e9;
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "memory_read",
            Some(&self.source),
            &self.destination,
            ((READ_LANES / 64) as u32, 1),
            &[("memory_rows", rows as f64)],
        )?;
        self.compute(
            sink,
            &format!("Buffer read {size} MiB"),
            "GB/s",
            gigabytes,
            &kernel,
            || {
                validate(
                    self.gpu,
                    &self.destination,
                    &[0, 19, 2047, 32_799, READ_LANES - 1],
                    |index, value| {
                        let sum = (0..rows).fold(0_u32, |sum, row| {
                            sum.wrapping_add(pattern(index + row * READ_LANES))
                        });
                        value == sum
                    },
                )
            },
        )?;
        let groups = (64, (self.bytes / (4096 * 4)) as u32);
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "memory_write",
            None,
            &self.destination,
            groups,
            &[],
        )?;
        let indices = [0, 128, self.bytes / 16, self.bytes / 8, self.bytes / 4 - 1];
        self.compute(
            sink,
            &format!("Buffer write {size} MiB"),
            "GB/s",
            gigabytes,
            &kernel,
            || {
                validate(self.gpu, &self.destination, &indices, |index, value| {
                    value == pattern(index)
                })
            },
        )?;

        // Clear the output so the copy test cannot validate earlier write results.
        let mut clear = self.gpu.encoder();
        clear.clear_buffer(&self.destination, 0, None);
        self.gpu.emit(clear)?;
        let use_gpu = self.gpu.timestamps.is_some()
            && self
                .gpu
                .features
                .contains(w::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        sink.run(
            self.label(&format!("Buffer copy {size} MiB"), use_gpu),
            "GB/s",
            gigabytes,
            || {
                self.gpu.timed(use_gpu, |encoder, query| {
                    if let Some(query) = query {
                        encoder.write_timestamp(query, 0);
                    }
                    encoder.copy_buffer_to_buffer(
                        &self.source,
                        0,
                        &self.destination,
                        0,
                        self.bytes as u64,
                    );
                    if let Some(query) = query {
                        encoder.write_timestamp(query, 1);
                    }
                })
            },
            || {
                validate(self.gpu, &self.destination, &indices, |index, value| {
                    value == pattern(index)
                })
            },
        )
    }

    fn applications(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        let count = MATRIX * MATRIX;
        let data: Vec<_> = (0..count * 2)
            .flat_map(|index| matrix_value(index).to_le_bytes())
            .collect();
        let matrix_input = buffer(&self.gpu.device, data.len() as u64, STORAGE);
        self.gpu.queue.write_buffer(&matrix_input, 0, &data);
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "matrix",
            Some(&matrix_input),
            &self.destination,
            ((count / 64) as u32, 1),
            &[],
        )?;
        self.compute(
            sink,
            "Matrix multiply 256x256 FP32",
            "Gop/s",
            (2 * MATRIX.pow(3)) as f64 / 1e9,
            &kernel,
            || {
                validate(
                    self.gpu,
                    &self.destination,
                    &[0, 128, 16_387, 32_770, count - 1],
                    |index, actual| {
                        let (row, col) = (index / MATRIX, index % MATRIX);
                        let expected = (0..MATRIX).fold(0.0, |sum, k| {
                            matrix_value(row * MATRIX + k)
                                .mul_add(matrix_value(count + k * MATRIX + col), sum)
                        });
                        close(expected, actual)
                    },
                )
            },
        )?;
        let kernel = Kernel::new(
            self.gpu,
            &self.shader,
            "render_sphere",
            None,
            &self.destination,
            ((LANES / 64) as u32, 1),
            &[],
        )?;
        self.compute(
            sink,
            "Compute sphere 512x512",
            "Mpixel/s",
            LANES as f64 / 1e6,
            &kernel,
            || {
                validate(
                    self.gpu,
                    &self.destination,
                    &[
                        0,
                        128 * 512 + 256,
                        511 * 512 + 511,
                        256 * 512 + 256,
                        270 * 512 + 140,
                    ],
                    |index, actual| actual == pixel(index),
                )
            },
        )
    }

    fn transfers(&self, sink: &mut Sink<'_>) -> io::Result<()> {
        let bytes: Vec<_> = (0..TRANSFER as usize / 4)
            .flat_map(|index| (!pattern(index)).to_le_bytes())
            .collect();
        let readback = buffer(&self.gpu.device, TRANSFER, MAP);
        let target = &self.destination;
        let gpu = self.gpu;
        let gigabytes = TRANSFER as f64 / 1e9;
        sink.run(
            self.label("Upload CPU to GPU 16 MiB", false),
            "GB/s",
            gigabytes,
            || {
                let start = Instant::now();
                gpu.queue.write_buffer(target, 0, black_box(&bytes));
                gpu.wait(gpu.queue.submit([]))?;
                Ok(start.elapsed())
            },
            || {
                validate(
                    gpu,
                    target,
                    &[0, 6789, TRANSFER as usize / 4 - 1],
                    |index, value| value == !pattern(index),
                )
            },
        )?;
        let host = RefCell::new(vec![0_u8; TRANSFER as usize]);
        sink.run(
            self.label("Download GPU to CPU 16 MiB", false),
            "GB/s",
            gigabytes,
            || {
                let start = Instant::now();
                let mut encoder = gpu.encoder();
                encoder.copy_buffer_to_buffer(&self.source, 0, &readback, 0, TRANSFER);
                gpu.emit(encoder)?;
                gpu.mapped(&readback, |mapped| {
                    let mut host = host.borrow_mut();
                    host.copy_from_slice(mapped);
                    black_box(&*host);
                })?;
                Ok(start.elapsed())
            },
            || {
                // Validate every downloaded word from the final batch before reporting the row.
                if host
                    .borrow()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .enumerate()
                    .all(|(index, bytes)| u32::from_le_bytes(*bytes) == pattern(index))
                {
                    Ok(())
                } else {
                    Err(fail("GPU download validation failed"))
                }
            },
        )
    }
}

pub(super) fn run(gpu: &Gpu, sink: &mut Sink<'_>) -> io::Result<()> {
    let bytes = if gpu.info.device_type == w::DeviceType::DiscreteGpu {
        96 * MIB
    } else {
        32 * MIB
    };
    writeln!(
        sink.output,
        "GPU buffer working set: {} MiB per buffer; device caches may contribute",
        bytes / MIB
    )?;
    let work = Work {
        gpu,
        shader: module(gpu, include_str!("kernels.wgsl")),
        source: buffer(&gpu.device, bytes as u64, STORAGE),
        destination: buffer(&gpu.device, bytes as u64, STORAGE),
        bytes,
    };
    let mut slab = vec![0_u8; MIB];
    for block in 0..bytes / MIB {
        cancellation::check()?;
        for (index, word) in slab.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *word = pattern(block * (MIB / 4) + index).to_le_bytes();
        }
        gpu.queue
            .write_buffer(&work.source, (block * MIB) as u64, &slab);
        // Keep at most eight MiB of uploads staged before waiting.
        if (block + 1).is_multiple_of(8) {
            gpu.wait(gpu.queue.submit([]))?;
        }
    }
    let stages = [
        Work::dispatch_round_trip,
        Work::arithmetic,
        Work::double_precision,
        Work::memory,
        Work::applications,
        Work::transfers,
    ];
    let mut failed = 0;
    for (name, stage) in [
        "dispatch latency",
        "arithmetic",
        "double precision",
        "device buffers",
        "applications",
        "transfers",
    ]
    .into_iter()
    .zip(stages)
    {
        cancellation::check()?;
        if let Err(error) = stage(&work, sink) {
            if error.kind() == io::ErrorKind::Interrupted {
                return Err(error);
            }
            writeln!(sink.output, "GPU {name} failed: {error}")?;
            gpu.check()?;
            failed += 1;
        }
    }
    if failed > 0 {
        return Err(fail(format!("{failed} GPU workload groups failed")));
    }
    Ok(())
}

fn half_reference(seed: u32, chain: usize, fused: bool) -> f32 {
    // All values in this recurrence are positive normal binary16 numbers.
    // Remove the low 13 binary32 fraction bits with ties-to-even rounding.
    let round = |value: f32| {
        let bits = value.to_bits();
        f32::from_bits((bits + 0xfff + ((bits >> 13) & 1)) & !0x1fff)
    };
    let bias = ((seed & 63) + 1) as f32 / 256.0;
    let scale = [0.9921875, 0.98828125, 0.984375, 0.98046875][chain];
    (0..256).fold(bias, |value, _| {
        if fused {
            round(value.mul_add(scale, bias))
        } else {
            round(round(value * scale) + bias)
        }
    })
}

#[cfg(test)]
mod validation_tests {
    use super::*;

    #[test]
    fn float_reference_rejects_nonfinite_and_incorrect_values() {
        assert!(close(1.0, 1.0_f32.to_bits()));
        assert!(!close(1.0, f32::NAN.to_bits()));
        assert!(!close(1.0, f32::INFINITY.to_bits()));
        assert!(!close(1.0, 1.01_f32.to_bits()));
    }
}
