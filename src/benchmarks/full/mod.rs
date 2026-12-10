pub(crate) mod arithmetic;
pub(crate) mod hardware;
mod memory;
pub(crate) mod ram;
pub(crate) mod sha256;
mod workloads;

use std::hint::black_box;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use super::cpu::{self, Workload, WARMUP};
use crate::{cancellation, cli::CpuOptions, stats::Summary};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Arithmetic,
    Applications,
    Cache,
    Branches,
    Scaling,
    Ram,
    RamSweep,
    Integrity,
}

impl Group {
    pub const ALL: [Self; 5] = [
        Self::Arithmetic,
        Self::Applications,
        Self::Cache,
        Self::Branches,
        Self::Scaling,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Arithmetic => "Scalar and SIMD arithmetic",
            Self::Applications => "Real-world workloads",
            Self::Cache => "Cache bandwidth and latency",
            Self::Branches => "Branch prediction",
            Self::Scaling => "Integer thread scaling",
            Self::Ram => "DRAM bandwidth and latency",
            Self::RamSweep => "Memory stream working-set sweep",
            Self::Integrity => "Bounded memory integrity",
        }
    }
}

enum Unit {
    Operations,
    Megabytes,
    Gigabytes,
    Nanoseconds,
    NanosecondsPerStep,
    Decisions,
    Iterations,
}

impl Unit {
    fn label(&self) -> &'static str {
        match self {
            Self::Operations => "Gop/s",
            Self::Megabytes => "MB/s",
            Self::Gigabytes => "GB/s",
            Self::Nanoseconds => "ns/load",
            Self::NanosecondsPerStep => "ns/step",
            Self::Decisions => "Mbranch/s",
            Self::Iterations => "Miter/s",
        }
    }

    fn convert(&self, count: u64, elapsed: Duration) -> f64 {
        let seconds = elapsed.as_secs_f64();
        let count = count as f64;
        match self {
            Self::Nanoseconds | Self::NanosecondsPerStep => seconds * 1e9 / count,
            Self::Operations | Self::Gigabytes => count / seconds / 1e9,
            Self::Megabytes | Self::Decisions | Self::Iterations => count / seconds / 1e6,
        }
    }
}

struct Measurements<'a> {
    options: &'a CpuOptions,
    output: &'a mut dyn Write,
    progress: &'a mut dyn FnMut(&str, usize),
    metric: &'a mut dyn FnMut(crate::report::Metric),
}

impl Measurements<'_> {
    fn measure(
        &mut self,
        name: &str,
        unit: Unit,
        mut batch: impl FnMut() -> u64,
    ) -> io::Result<()> {
        let mut sample = |duration| {
            cancellation::check()?;
            let start = Instant::now();
            let mut count = 0;
            let elapsed = loop {
                count += batch();
                let elapsed = start.elapsed();
                cancellation::check()?;
                if elapsed >= duration {
                    break elapsed;
                }
            };
            Ok::<_, io::Error>(unit.convert(count, elapsed))
        };
        (self.progress)(name, 0);
        sample(WARMUP)?;
        let mut samples = (1..=self.options.samples)
            .map(|index| {
                (self.progress)(name, index);
                sample(self.options.duration)
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.report(name, unit, &mut samples)
    }

    fn report(&mut self, name: &str, unit: Unit, samples: &mut [f64]) -> io::Result<()> {
        cancellation::check()?;
        (self.metric)(crate::report::Metric {
            name: name.into(),
            unit: unit.label().into(),
            samples: samples.to_vec(),
            adapter: None,
        });
        let summary = Summary::from_samples(samples).expect("validated sample count");
        writeln!(
            self.output,
            "{name:<31} {:<10} {:>12.3} {:>12.3} {:>12.3} {:>12.3}",
            unit.label(),
            summary.median,
            summary.min,
            summary.max,
            summary.std_dev
        )
    }
}

pub fn run_recorded(
    options: &CpuOptions,
    groups: &[Group],
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(crate::report::Metric),
) -> io::Result<()> {
    cancellation::check()?;
    let hardware = hardware::Hardware::detect();
    let logical = std::thread::available_parallelism().map_or(1, usize::from);
    let thread_limit = logical.min(options.threads);
    writeln!(output, "CPU: {}", hardware.model)?;
    writeln!(
        output,
        "Logical processors available: {logical}; scaling limit: {thread_limit}"
    )?;
    writeln!(
        output,
        "Detected x86 instruction features: {}",
        hardware.features.join(", ")
    )?;
    writeln!(
        output,
        "{} ms/sample; {} samples; {} ms warm-up per row",
        options.duration.as_millis(),
        options.samples,
        WARMUP.as_millis()
    )?;
    writeln!(
        output,
        "{:<31} {:<10} {:>12} {:>12} {:>12} {:>12}",
        "Workload", "Unit", "Median", "Min", "Max", "Std dev"
    )?;
    let mut suite = Measurements {
        options,
        output,
        progress,
        metric,
    };
    for group in groups {
        match group {
            Group::Arithmetic => {
                suite.measure("Integer i32 scalar", Unit::Operations, arithmetic::integer)?;
                suite.measure(
                    "Integer i32 dependent chain",
                    Unit::NanosecondsPerStep,
                    arithmetic::integer_latency,
                )?;
                suite.measure("FP32 scalar", Unit::Operations, arithmetic::fp32)?;
                suite.measure("FP64 scalar", Unit::Operations, arithmetic::fp64)?;
                vector_arithmetic(&mut suite, &hardware)?;
            }
            Group::Applications => application_workloads(&mut suite)?,
            Group::Cache => memory::run(&mut suite, hardware.caches)?,
            Group::Branches => branch_workloads(&mut suite)?,
            Group::Scaling => scaling(&mut suite, thread_limit)?,
            Group::Ram => ram::run(&mut suite, thread_limit)?,
            Group::RamSweep => ram::stream_sweep(&mut suite, thread_limit)?,
            Group::Integrity => ram::integrity(suite.output)?,
        }
    }
    Ok(())
}

fn scaling(suite: &mut Measurements<'_>, thread_limit: usize) -> io::Result<()> {
    let mut threads = 1;
    loop {
        let name = format!("Integer scaling ({threads} threads)");
        let mut rates = cpu::run(
            Workload::Integer,
            threads,
            suite.options.duration,
            suite.options.samples,
            |index| (suite.progress)(&name, index),
        )?;
        for rate in &mut rates {
            *rate /= 1e6;
        }
        suite.report(&name, Unit::Iterations, &mut rates)?;
        if threads == thread_limit {
            break;
        }
        threads = (threads * 2).min(thread_limit);
    }
    Ok(())
}

fn vector_arithmetic(
    suite: &mut Measurements<'_>,
    hardware: &hardware::Hardware,
) -> io::Result<()> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        use arithmetic::x86;
        // The standard library checks both CPUID and OS support for vector state.
        if hardware.avx2 {
            suite.measure("Integer i32 AVX2", Unit::Operations, || unsafe {
                x86::avx2_integer()
            })?;
            suite.measure("FP32 AVX2", Unit::Operations, || unsafe {
                x86::avx2_fp32()
            })?;
            suite.measure("FP64 AVX2", Unit::Operations, || unsafe {
                x86::avx2_fp64()
            })?;
        } else {
            writeln!(suite.output, "AVX2 skipped: unsupported")?;
        }
        if hardware.avx512 {
            suite.measure("Integer i32 AVX-512", Unit::Operations, || unsafe {
                x86::avx512_integer()
            })?;
            suite.measure("FP32 AVX-512", Unit::Operations, || unsafe {
                x86::avx512_fp32()
            })?;
            suite.measure("FP64 AVX-512", Unit::Operations, || unsafe {
                x86::avx512_fp64()
            })?;
        } else {
            writeln!(suite.output, "AVX-512F skipped: unsupported")?;
        }
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        let _ = (hardware.avx2, hardware.avx512);
        writeln!(suite.output, "AVX2 and AVX-512 skipped: x86 only")?;
    }
    Ok(())
}

fn application_workloads(suite: &mut Measurements<'_>) -> io::Result<()> {
    let input = workloads::corpus(64 * 1024);
    suite.measure("SHA-256 software (64 KiB)", Unit::Megabytes, || {
        black_box(sha256::digest(black_box(&input)));
        input.len() as u64
    })?;
    let size = workloads::MATRIX_SIZE;
    let left: Vec<_> = (0..size * size).map(|i| (i % 31) as f32 / 31.0).collect();
    let right: Vec<_> = (0..size * size).map(|i| (i % 37) as f32 / 37.0).collect();
    let mut result = vec![0.0; size * size];
    suite.measure("FP32 matrix 96x96", Unit::Operations, || {
        workloads::matrix(black_box(&left), black_box(&right), &mut result, size);
        black_box(&result);
        2 * (size as u64).pow(3)
    })?;
    let mut encoded = Vec::with_capacity(2 * input.len());
    suite.measure("RLE compression (64 KiB)", Unit::Megabytes, || {
        workloads::compress(black_box(&input), &mut encoded);
        black_box(&encoded);
        input.len() as u64
    })?;
    let mut decoded = vec![0; input.len()];
    suite.measure("RLE decompression (64 KiB)", Unit::Megabytes, || {
        assert!(workloads::decompress(black_box(&encoded), &mut decoded));
        black_box(&decoded);
        decoded.len() as u64
    })
}

fn branch_workloads(suite: &mut Measurements<'_>) -> io::Result<()> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        let mut random = 0x5d1f_c499_25b2_6ba3;
        let mut pattern: Vec<_> = (0..64 * 1024).map(|i| (i / 64 % 2) as u8).collect();
        suite.measure("Branch predictable", Unit::Decisions, || {
            workloads::branches(&pattern);
            pattern.len() as u64
        })?;
        for i in (1..pattern.len()).rev() {
            random = next_random(random);
            pattern.swap(i, (random % (i as u64 + 1)) as usize);
        }
        suite.measure("Branch pseudorandom", Unit::Decisions, || {
            workloads::branches(&pattern);
            pattern.len() as u64
        })?;
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    writeln!(suite.output, "Branch benchmarks skipped: x86 only")?;
    Ok(())
}

fn next_random(mut state: u64) -> u64 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^ (state << 17)
}

#[cfg(all(test, any(target_arch = "x86", target_arch = "x86_64")))]
mod tests {
    use super::*;

    #[test]
    fn simd_detection_agrees_with_runtime_and_disabled_paths_are_skipped() {
        let mut hardware = hardware::Hardware::detect();
        assert_eq!(hardware.avx2, std::is_x86_feature_detected!("avx2"));
        assert_eq!(hardware.avx512, std::is_x86_feature_detected!("avx512f"));
        hardware.avx2 = false;
        hardware.avx512 = false;
        let options = CpuOptions {
            full: true,
            duration: Duration::from_millis(100),
            threads: 1,
            samples: 2,
        };
        let mut text = Vec::new();
        let mut suite = Measurements {
            options: &options,
            output: &mut text,
            progress: &mut |_, _| panic!("unsupported instructions must not start"),
            metric: &mut |_| panic!("skipped workloads do not produce scores"),
        };
        vector_arithmetic(&mut suite, &hardware).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains("AVX2 skipped"));
        assert!(text.contains("AVX-512F skipped"));
    }
}
