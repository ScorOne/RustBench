use std::hint::black_box;
use std::io::{self, Write};
use std::sync::{mpsc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::{cancellation, cli::CpuOptions, stats::Summary};

const BATCH_SIZE: u64 = 4096;
pub(super) const WARMUP: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
pub enum Workload {
    Integer,
    FloatingPoint,
}

impl Workload {
    pub fn label(self) -> &'static str {
        match self {
            Self::Integer => "Integer",
            Self::FloatingPoint => "Floating-point",
        }
    }

    fn run(self, worker: usize, deadline: Instant) -> Measurement {
        match self {
            Self::Integer => {
                let seed = black_box(worker as u64 + 1);
                measure(seed, deadline, integer_batch)
            }
            Self::FloatingPoint => {
                let seed = black_box(0.5 + worker as f64 / 1024.0);
                measure(seed, deadline, float_batch)
            }
        }
    }
}

fn integer_batch(mut value: u64) -> u64 {
    for _ in 0..BATCH_SIZE {
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        value = value.wrapping_mul(0x2545_f491_4f6c_dd1d);
    }
    value
}

fn float_batch(mut value: f64) -> f64 {
    for _ in 0..BATCH_SIZE {
        value = 3.99 * value * (1.0 - value);
    }
    value
}

const REFERENCE_INTEGER: u64 = 0xae48e8b2fbf092cc;
const REFERENCE_FLOAT: u64 = 0x3fc0302e460ad7b7;

pub(crate) fn check_arithmetic() -> io::Result<String> {
    let integer = integer_batch(black_box(1));
    let float = float_batch(black_box(0.5));
    if integer != REFERENCE_INTEGER || float.to_bits() != REFERENCE_FLOAT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Scalar known-answer mismatch: integer {integer:#018x}, float bits {:#018x}",
                float.to_bits()
            ),
        ));
    }
    Ok(format!(
        "Integer and FP64 known answers matched after {BATCH_SIZE} iterations each"
    ))
}

pub(super) struct Measurement {
    pub iterations: u64,
    pub end: Instant,
}

fn measure<T>(mut state: T, deadline: Instant, batch: impl Fn(T) -> T) -> Measurement {
    let mut iterations = 0;
    loop {
        let end = Instant::now();
        if end >= deadline || cancellation::requested() {
            return Measurement { iterations, end };
        }
        state = black_box(batch(state));
        iterations += BATCH_SIZE;
    }
}

#[derive(Clone, Copy)]
enum Start {
    Pending,
    Running(Instant),
    Cancelled,
}

fn sample(workload: Workload, threads: usize, duration: Duration) -> io::Result<f64> {
    timed_workers(threads, duration, |worker, deadline| {
        workload.run(worker, deadline)
    })
}

pub(super) fn timed_workers(
    threads: usize,
    duration: Duration,
    run: impl Fn(usize, Instant) -> Measurement + Sync,
) -> io::Result<f64> {
    cancellation::check()?;
    let (start, measurement) = if threads == 1 {
        let start = Instant::now();
        (start, run(0, start + duration))
    } else {
        let gate = (Mutex::new(Start::Pending), Condvar::new());
        thread::scope(|scope| {
            let (arrived, arrivals) = mpsc::channel();
            let mut workers = Vec::with_capacity(threads);
            for worker in 0..threads {
                if let Err(error) = cancellation::check() {
                    *gate.0.lock().unwrap() = Start::Cancelled;
                    gate.1.notify_all();
                    return Err(error);
                }
                let (state, ready) = &gate;
                let arrived = arrived.clone();
                let run = &run;
                let spawned = thread::Builder::new().spawn_scoped(scope, move || {
                    let state = state.lock().unwrap();
                    let _ = arrived.send(());
                    let state = ready
                        .wait_while(state, |state| matches!(state, Start::Pending))
                        .unwrap();
                    let start = *state;
                    drop(state);
                    match start {
                        Start::Running(start) => Some(run(worker, start + duration)),
                        _ => None,
                    }
                });
                match spawned {
                    Ok(handle) => workers.push(handle),
                    Err(error) => {
                        *gate.0.lock().unwrap() = Start::Cancelled;
                        gate.1.notify_all();
                        return Err(error);
                    }
                }
            }

            drop(arrived);
            for _ in 0..threads {
                arrivals.recv().expect("worker must reach the start gate");
            }
            let mut state = gate.0.lock().unwrap();
            let start = Instant::now();
            *state = Start::Running(start);
            drop(state);
            gate.1.notify_all();

            let mut total = Measurement {
                iterations: 0,
                end: start,
            };
            for worker in workers {
                let measurement = worker
                    .join()
                    .map_err(|_| io::Error::other("CPU benchmark worker panicked"))?
                    .expect("started worker must report its measurement");
                total.iterations += measurement.iterations;
                total.end = total.end.max(measurement.end);
            }
            Ok((start, total))
        })?
    };

    cancellation::check()?;
    if measurement.iterations == 0 {
        return Err(io::Error::other("no CPU work completed within the sample"));
    }
    Ok(measurement.iterations as f64 / measurement.end.duration_since(start).as_secs_f64())
}

pub fn run(
    workload: Workload,
    threads: usize,
    duration: Duration,
    samples: usize,
    mut progress: impl FnMut(usize),
) -> io::Result<Vec<f64>> {
    progress(0);
    sample(workload, threads, WARMUP)?;
    let mut results = Vec::with_capacity(samples);
    for index in 1..=samples {
        progress(index);
        results.push(sample(workload, threads, duration)?);
    }
    Ok(results)
}

pub fn run_quick_recorded(
    options: CpuOptions,
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(crate::report::Metric),
) -> io::Result<()> {
    writeln!(
        output,
        "CPU benchmark  |  {} ms per sample  |  {} samples  |  million iterations/s",
        options.duration.as_millis(),
        options.samples
    )?;
    writeln!(
        output,
        "{:<16} {:>7} {:>12} {:>12} {:>12} {:>12}",
        "Workload", "Threads", "Min", "Median", "Max", "Std dev"
    )?;

    for workload in [Workload::Integer, Workload::FloatingPoint] {
        let workers = [1, options.threads];
        for &threads in &workers[..if options.threads == 1 { 1 } else { 2 }] {
            let name = format!("{} ({threads} threads)", workload.label());
            let mut samples = run(
                workload,
                threads,
                options.duration,
                options.samples,
                |sample| progress(&name, sample),
            )?;
            metric(crate::report::Metric {
                name,
                unit: "Miter/s".into(),
                samples: samples.iter().map(|value| value / 1e6).collect(),
                adapter: None,
            });
            let summary = Summary::from_samples(&mut samples).expect("validated sample count");
            writeln!(
                output,
                "{:<16} {:>7} {:>12.2} {:>12.2} {:>12.2} {:>12.2}",
                workload.label(),
                threads,
                summary.min / 1e6,
                summary.median / 1e6,
                summary.max / 1e6,
                summary.std_dev / 1e6
            )?;
            if options.threads == 1 {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_known_answers_match() {
        check_arithmetic().unwrap();
    }

    #[test]
    fn measures_both_workloads_in_both_thread_modes() {
        for workload in [Workload::Integer, Workload::FloatingPoint] {
            for threads in [1, 2] {
                let rate = sample(workload, threads, Duration::from_millis(50)).unwrap();
                assert!(rate.is_finite() && rate > 0.0);
            }
        }
    }
}
