mod workloads;

use std::{
    future::Future,
    io::{self, Write},
    pin::pin,
    sync::{mpsc, Arc, Mutex},
    task::{Context as TaskContext, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};
use wgpu as w;

use crate::{cancellation, cli::CpuOptions, report::Metric, stats::Summary};

const TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const MAX_WORKLOAD_ROWS: u32 = 14;

#[derive(Clone, Copy, Default)]
pub struct Selection {
    pub adapter: Option<usize>,
    pub backend: Option<w::Backend>,
}

fn fail(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

struct ThreadWake(thread::Thread);

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn wait_future<T>(future: impl Future<Output = T>) -> io::Result<T> {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let start = Instant::now();
    loop {
        cancellation::check()?;
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return Ok(value);
        }
        if start.elapsed() >= TIMEOUT {
            return Err(fail("GPU initialization timed out"));
        }
        thread::park_timeout(Duration::from_millis(25));
    }
}

fn adapters() -> io::Result<Vec<w::Adapter>> {
    let mut descriptor = w::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = w::Backends::VULKAN | w::Backends::DX12;
    // FXC ships with supported Windows versions. Never require external DXC DLLs.
    descriptor.backend_options.dx12.shader_compiler = w::Dx12Compiler::Fxc;
    let instance = w::Instance::new(descriptor);
    let mut adapters =
        wait_future(instance.enumerate_adapters(w::Backends::VULKAN | w::Backends::DX12))?;
    adapters.retain(|adapter| adapter.get_info().device_type != w::DeviceType::Cpu);
    adapters.sort_by_key(|adapter| {
        let info = adapter.get_info();
        (
            match info.device_type {
                w::DeviceType::DiscreteGpu => 0,
                w::DeviceType::IntegratedGpu => 1,
                _ => 2,
            },
            info.vendor,
            info.device,
            u8::from(info.backend != w::Backend::Vulkan),
            info.name,
        )
    });
    Ok(adapters)
}

pub fn list() -> io::Result<Vec<String>> {
    Ok(adapters()?
        .iter()
        .enumerate()
        .map(|(index, adapter)| {
            let info = adapter.get_info();
            format!("{index}: {} ({:?})", info.name, info.backend)
        })
        .collect())
}

fn open(selection: Selection, output: &mut dyn Write) -> io::Result<(Gpu, bool)> {
    let mut last_error = None;
    let candidates = adapters()?;
    let mut amd_counts = [0, 0];
    for adapter in &candidates {
        let info = adapter.get_info();
        if info.vendor == 0x1002 {
            amd_counts[usize::from(info.backend == w::Backend::Dx12)] += 1;
        }
    }
    for (index, adapter) in candidates.into_iter().enumerate() {
        let info = adapter.get_info();
        if selection.adapter.is_some_and(|id| id != index)
            || selection
                .backend
                .is_some_and(|backend| backend != info.backend)
        {
            continue;
        }
        match Gpu::new(&adapter).and_then(|gpu| {
            workloads::probe(&gpu)?;
            Ok(gpu)
        }) {
            Ok(gpu) => {
                return Ok((
                    gpu,
                    amd_counts[usize::from(info.backend == w::Backend::Dx12)] == 1,
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(error) => {
                writeln!(
                    output,
                    "GPU adapter {index} {} ({:?}) unavailable: {error}",
                    info.name, info.backend
                )?;
                last_error = Some(error);
            }
        }
    }
    if let Some(error) = last_error {
        Err(error)
    } else {
        Err(io::Error::new(io::ErrorKind::Unsupported, "No hardware GPU adapter matches this selection. Check the installed Vulkan or DirectX 12 driver and run gpu --list."))
    }
}

pub fn probe(selection: Selection, output: &mut dyn Write) -> io::Result<()> {
    let (gpu, _) = open(selection, output)?;
    writeln!(
        output,
        "GPU probe passed: {} ({:?}), WGSL dispatch and result readback verified",
        gpu.info.name, gpu.info.backend
    )
}

pub(crate) fn diagnostic(output: &mut dyn Write) -> io::Result<String> {
    let (gpu, _) = open(Selection::default(), output)?;
    workloads::check_fp32(&gpu)?;
    workloads::check_integrity(&gpu)?;
    Ok(format!(
        "{} ({:?}) passed WGSL integer and FP32 dispatch and two 4 MiB buffer patterns",
        gpu.info.name, gpu.info.backend
    ))
}

pub fn run(
    selection: Selection,
    options: &CpuOptions,
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(Metric),
) -> io::Result<()> {
    progress("Initializing GPU", 0);
    let (gpu, unique_amd_adapter) = open(selection, output)?;
    let _active_gpu = crate::telemetry::ActiveGpu::register(&gpu.info, unique_amd_adapter);
    writeln!(
        output,
        "Thermal cancellation requires an unambiguous AMD ADLX match and valid driver readings."
    )?;
    writeln!(
        output,
        "GPU: {} ({:?}); device {:04x}:{:04x}; driver {}",
        gpu.info.name, gpu.info.backend, gpu.info.vendor, gpu.info.device, gpu.info.driver
    )?;
    writeln!(
        output,
        "GPU timing: {}; host transfers always use CPU wall time",
        gpu.timing(gpu.timestamps.is_some())
    )?;
    if gpu.info.device_type != w::DeviceType::DiscreteGpu {
        writeln!(output, "GPU buffer workloads may use shared system memory.")?;
    }
    writeln!(
        output,
        "GPU pixel output rates are compute throughput, not gaming FPS."
    )?;
    let adapter = format!(
        "{} · {:?} · {}",
        gpu.info.name, gpu.info.backend, gpu.info.driver
    )
    .chars()
    .filter(|ch| !ch.is_control())
    .take(200)
    .collect();
    workloads::run(
        &gpu,
        &mut Sink {
            options,
            output,
            progress,
            metric,
            adapter,
        },
    )
}

struct Sink<'a> {
    options: &'a CpuOptions,
    output: &'a mut dyn Write,
    progress: &'a mut dyn FnMut(&str, usize),
    metric: &'a mut dyn FnMut(Metric),
    adapter: String,
}

impl Sink<'_> {
    fn run(
        &mut self,
        name: String,
        unit: &str,
        quantity: f64,
        mut batch: impl FnMut() -> io::Result<Duration>,
        validate: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let sample = |batch: &mut dyn FnMut() -> io::Result<Duration>, duration| {
            let wall = Instant::now();
            let mut measured = Duration::ZERO;
            let mut batches = 0;
            loop {
                cancellation::check()?;
                measured += batch()?;
                batches += 1;
                if wall.elapsed() >= duration || batches == 2048 {
                    break;
                }
            }
            let value = if unit == "ms/dispatch" {
                measured.as_secs_f64() * 1000.0 / f64::from(batches)
            } else {
                quantity * f64::from(batches) / measured.as_secs_f64()
            };
            if !value.is_finite() || value <= 0.0 {
                return Err(fail("GPU timing interval is invalid"));
            }
            Ok(value)
        };
        (self.progress)(&name, 0);
        let result = (|| {
            sample(&mut batch, Duration::from_millis(250))?;
            let mut values = Vec::with_capacity(self.options.samples);
            for index in 1..=self.options.samples {
                (self.progress)(&name, index);
                values.push(sample(&mut batch, self.options.duration)?);
            }
            validate()?;
            cancellation::check()?;
            let summary = Summary::from_samples(&mut values.clone()).expect("validated samples");
            writeln!(
                self.output,
                "{name} | {unit} | median {:.3}, min {:.3}, max {:.3}, std dev {:.3}",
                summary.median, summary.min, summary.max, summary.std_dev
            )?;
            (self.metric)(Metric {
                name: name.clone(),
                unit: unit.into(),
                samples: values,
                adapter: Some(self.adapter.clone()),
            });
            Ok::<_, io::Error>(())
        })();
        result.map_err(|error| {
            let kind = error.kind();
            io::Error::new(kind, format!("{name}: {error}"))
        })
    }
}

struct Timestamps {
    queries: w::QuerySet,
    resolved: w::Buffer,
    readback: w::Buffer,
}

struct ReadbackMapping<'a>(&'a w::Buffer);

impl Drop for ReadbackMapping<'_> {
    fn drop(&mut self) {
        self.0.unmap();
    }
}

struct Gpu {
    info: w::AdapterInfo,
    device: w::Device,
    queue: w::Queue,
    timestamps: Option<Timestamps>,
    features: w::Features,
    error: Arc<Mutex<Option<String>>>,
}

impl Gpu {
    fn new(adapter: &w::Adapter) -> io::Result<Self> {
        let features = adapter.features()
            & (w::Features::TIMESTAMP_QUERY
                | w::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
                | w::Features::SHADER_F16
                | w::Features::SHADER_F64);
        let (device, queue) = wait_future(adapter.request_device(&w::DeviceDescriptor {
            label: Some("RustBench GPU"),
            required_features: features,
            ..Default::default()
        }))?
        .map_err(fail)?;
        let error = Arc::new(Mutex::new(None));
        let reported = Arc::clone(&error);
        device.on_uncaptured_error(Arc::new(move |error: w::Error| {
            reported
                .lock()
                .unwrap()
                .get_or_insert_with(|| error.to_string());
        }));
        let lost = Arc::clone(&error);
        device.set_device_lost_callback(move |reason, message| {
            lost.lock()
                .unwrap()
                .get_or_insert_with(|| format!("Device lost ({reason:?}): {message}"));
        });
        let timestamps = features
            .contains(w::Features::TIMESTAMP_QUERY)
            .then(|| Timestamps {
                queries: device.create_query_set(&w::QuerySetDescriptor {
                    label: Some("RustBench timestamps"),
                    ty: w::QueryType::Timestamp,
                    count: 2,
                }),
                resolved: buffer(
                    &device,
                    16,
                    w::BufferUsages::QUERY_RESOLVE | w::BufferUsages::COPY_SRC,
                ),
                readback: buffer(
                    &device,
                    16,
                    w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
                ),
            });
        Ok(Self {
            info: adapter.get_info(),
            device,
            queue,
            timestamps,
            features,
            error,
        })
    }

    fn check(&self) -> io::Result<()> {
        cancellation::check()?;
        if let Some(error) = &*self.error.lock().unwrap() {
            return Err(fail(error));
        }
        Ok(())
    }

    fn wait(&self, index: w::SubmissionIndex) -> io::Result<()> {
        let start = Instant::now();
        loop {
            self.check()?;
            match self.device.poll(w::PollType::Wait {
                submission_index: Some(index.clone()),
                timeout: Some(Duration::from_millis(25)),
            }) {
                Ok(_) => return self.check(),
                Err(w::PollError::Timeout) if start.elapsed() < TIMEOUT => {}
                Err(error) => return Err(fail(format!("GPU submission wait failed: {error}"))),
            }
        }
    }

    fn encoder(&self) -> w::CommandEncoder {
        self.device
            .create_command_encoder(&w::CommandEncoderDescriptor::default())
    }

    fn emit(&self, encoder: w::CommandEncoder) -> io::Result<()> {
        self.check()?;
        self.wait(self.queue.submit([encoder.finish()]))
    }

    fn mapped<T>(&self, readback: &w::Buffer, work: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
        let slice = readback.slice(..);
        let (send, receive) = mpsc::sync_channel(1);
        slice.map_async(w::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        // The view, if constructed, is dropped before this scoped mapping.
        // Pending map requests are cancelled on early return as well.
        let _mapping = ReadbackMapping(readback);
        let start = Instant::now();
        loop {
            self.check()?;
            self.device.poll(w::PollType::Poll).map_err(fail)?;
            match receive.try_recv() {
                Ok(result) => {
                    result.map_err(fail)?;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) if start.elapsed() < TIMEOUT => {
                    thread::sleep(Duration::from_micros(100));
                }
                Err(error) => return Err(fail(format!("GPU readback mapping failed: {error}"))),
            }
        }
        let view = slice.get_mapped_range().map_err(fail)?;
        Ok(work(&view))
    }

    fn timing(&self, gpu: bool) -> &'static str {
        if gpu {
            "GPU timestamps"
        } else {
            "CPU wall"
        }
    }

    fn timed(
        &self,
        gpu: bool,
        encode: impl FnOnce(&mut w::CommandEncoder, Option<&w::QuerySet>),
    ) -> io::Result<Duration> {
        let query = self.timestamps.as_ref().filter(|_| gpu);
        self.check()?;
        let start = Instant::now();
        let mut encoder = self.encoder();
        encode(&mut encoder, query.map(|query| &query.queries));
        if let Some(query) = query {
            encoder.resolve_query_set(&query.queries, 0..2, &query.resolved, 0);
            encoder.copy_buffer_to_buffer(&query.resolved, 0, &query.readback, 0, 16);
        }
        self.emit(encoder)?;
        let wall = start.elapsed();
        let Some(query) = query else {
            return Ok(wall);
        };
        let (begin, end) = self.mapped(&query.readback, |bytes| {
            (
                u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            )
        })?;
        let nanos = end.wrapping_sub(begin) as f64 * f64::from(self.queue.get_timestamp_period());
        if !(1.0..=(TIMEOUT.as_nanos() as f64)).contains(&nanos)
            || nanos > wall.as_secs_f64().mul_add(1.25e9, 50_000.0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid GPU timestamp interval",
            ));
        }
        Ok(Duration::from_secs_f64(nanos / 1e9))
    }
}

fn buffer(device: &w::Device, size: u64, usage: w::BufferUsages) -> w::Buffer {
    device.create_buffer(&w::BufferDescriptor {
        label: None,
        size,
        usage,
        mapped_at_creation: false,
    })
}
