mod history;

use crate::{
    cancellation,
    system::{self, PerCpu},
    telemetry::{GpuProvider, ThermalGuard, GPU_METRICS},
};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Monitor {
    worker: Option<Worker>,
    last_sample: Option<(Instant, u64)>,
    pub lines: Vec<String>,
}

struct Worker {
    stop: std::sync::mpsc::Sender<()>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    thread: JoinHandle<()>,
    history: Arc<Mutex<Vec<history::Sample>>>,
    stopping: bool,
}

struct Snapshot {
    collected: Instant,
    sequence: u64,
    lines: Vec<String>,
}

impl Monitor {
    pub fn report_lines(&mut self) -> Vec<String> {
        self.refresh();
        self.lines
            .iter()
            .filter(|line| {
                line.contains("min/avg/max")
                    || line.contains("N/A")
                    || line.starts_with("GPU provider:")
                    || line.starts_with("NVML clock event")
                    || line.starts_with("ADLX sample timestamp")
            })
            .take(crate::report::MAX_TELEMETRY)
            .cloned()
            .collect()
    }

    pub fn tick(&mut self, active: bool, thermal_guard: bool, benchmark: bool) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.stopping && worker.thread.is_finished())
        {
            self.stop();
        }
        if !active {
            self.request_stop();
            return false;
        }
        if self.worker.as_ref().is_some_and(|worker| worker.stopping) {
            if self.lines.is_empty() {
                self.lines
                    .push("Hardware monitoring: N/A (previous provider call is finishing)".into());
                return true;
            }
            return false;
        }
        if self.worker.is_none() {
            match Worker::start(thermal_guard, benchmark, 0) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    let line = format!("Hardware monitoring unavailable ({error})");
                    if self.lines.first() == Some(&line) {
                        return false;
                    }
                    self.lines = vec![line];
                    return true;
                }
            }
        }
        self.refresh()
    }

    pub fn refresh(&mut self) -> bool {
        if let Some(snapshot) = self
            .worker
            .as_ref()
            .filter(|worker| !worker.stopping)
            .and_then(|worker| worker.latest.lock().ok()?.take())
        {
            self.last_sample = Some((snapshot.collected, snapshot.sequence));
            self.lines = snapshot.lines;
            return true;
        }
        if self
            .last_sample
            .is_some_and(|(collected, _)| collected.elapsed() > Duration::from_secs(3))
        {
            self.last_sample = None;
            self.lines = vec!["Hardware monitoring: N/A (latest sample is stale)".into()];
            return true;
        }
        false
    }

    pub fn stop(&mut self) {
        self.request_stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.thread.join();
        }
    }

    pub fn request_stop(&mut self) {
        if let Some(worker) = self.worker.as_mut().filter(|worker| !worker.stopping) {
            let _ = worker.stop.send(());
            worker.stopping = true;
        }
        self.lines.clear();
        self.last_sample = None;
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    fn start(thermal_guard: bool, benchmark: bool, history_limit: usize) -> std::io::Result<Self> {
        let (stop, signal) = std::sync::mpsc::channel();
        let latest = Arc::new(Mutex::new(None));
        let result = Arc::clone(&latest);
        let history = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&history);
        let thread = thread::Builder::new()
            .name("hardware-monitor".into())
            .spawn(move || {
                let per_cpu = PerCpu::open();
                let gpu = GpuProvider::open();
                let storage = if benchmark {
                    Vec::new()
                } else {
                    let path = crate::benchmarks::storage::default_directory();
                    match crate::storage_health::query(&path) {
                        Ok(health) => health.lines(),
                        Err(error) => {
                            let prediction = crate::storage_health::smart_prediction(&path)
                                .map(crate::storage_health::prediction_label)
                                .map_or_else(|error| format!("N/A ({error})"), str::to_owned);
                            let temperature = crate::storage_health::temperature(&path)
                                .map_or_else(
                                    |error| format!("N/A ({error})"),
                                    |value| format!("{value} °C"),
                                );
                            vec![
                                format!(
                                    "Default-volume drive temperature (sensor 0): {temperature}"
                                ),
                                format!("Default-volume NVMe health: N/A ({error})"),
                                format!("Default-volume SMART prediction: {prediction}"),
                            ]
                        }
                    }
                };
                let mut gpu_stats = [Aggregate::default(); GPU_METRICS.len()];
                let mut extra_gpu_stats = [Aggregate::default(); 3];
                let mut guard = ThermalGuard::default();
                let mut trip = None;
                let mut previous = None;
                let mut stats = [Aggregate::default(); 4];
                let mut working_set = Aggregate::default();
                let mut sequence = 0;
                let epoch = Instant::now();
                let cpu_epoch = system::thread_cpu_ms();
                let mut gpu_cost = Aggregate::default();
                let mut pdh_cost = Aggregate::default();
                let mut os_cost = Aggregate::default();
                loop {
                    let started = Instant::now();
                    let current = system::cpu_times();
                    let cpu = utilization(previous, current);
                    previous = current;
                    let memory = system::memory();
                    let frequency = system::frequency().map(f64::from);
                    let process_mib = system::process_working_set().map(|bytes| bytes as f64 / 1048576.0);
                    let os_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let base = [
                        ("CPU utilization", cpu, "%", "Windows GetSystemTimes, derived"),
                        ("Physical RAM used", memory.map(|m| m.used_percent()), "%", "Windows GlobalMemoryStatusEx, derived"),
                        ("CPU frequency (OS-reported)", frequency, " MHz", "Windows processor power information"),
                        ("RustBench process working set (Windows)", process_mib, " MiB", "Windows K32GetProcessMemoryInfo"),
                    ];
                    let mut lines = Vec::new();
                    for (index, (name, value, unit, _)) in base[..3].iter().copied().enumerate()
                    {
                        let summary = stats[index].record(value, unit);
                        lines.push(format!("{name}: {summary}"));
                    }
                    if let Some(memory) = memory {
                        lines.push(format!(
                            "Physical RAM available / total: {:.2} / {:.2} GiB",
                            memory.available as f64 / 1073741824.0,
                            memory.total as f64 / 1073741824.0
                        ));
                    }
                    lines.push(format!(
                        "RustBench process working set (Windows): {}",
                        working_set.record(
                            process_mib,
                            " MiB",
                        ),
                    ));
                    lines
                        .push("CPU temperature, effective clock, power and throttling: N/A".into());
                    let stage = Instant::now();
                    let snapshot = gpu.sample();
                    let gpu_ms = stage.elapsed().as_secs_f64() * 1000.0;
                    lines.push(format!("GPU provider: {}", gpu.source));
                    if let Some(timestamp) = snapshot.driver_timestamp_ms {
                        lines.push(format!("ADLX sample timestamp: {timestamp} ms (driver epoch)"));
                    }
                    for (i, (name, unit)) in GPU_METRICS.into_iter().enumerate() {
                        lines.push(format!(
                            "{name}: {}",
                            gpu_stats[i].record(snapshot.values[i], unit)
                        ));
                    }
                    let extra = [
                        ("GPU VRAM used (NVML)", " MiB", snapshot.vram_mib),
                        (
                            "GPU memory controller utilization (NVML)",
                            "%",
                            snapshot.memory_load,
                        ),
                        ("GPU fan command (NVML)", "%", snapshot.fan_percent),
                    ];
                    for (i, (name, unit, value)) in extra.into_iter().enumerate()
                    {
                        if let Some(value) = value {
                            lines.push(format!(
                                "{name}: {}",
                                extra_gpu_stats[i].record(Some(value), unit)
                            ));
                        }
                    }
                    lines.push(format!(
                        "Radeon temperature maxima, edge / hotspot: {} / {}",
                        threshold(snapshot.edge_max),
                        threshold(snapshot.hotspot_max)
                    ));
                    lines.push(snapshot.clock_event_bits.map_or_else(
                        || "GPU clock limitation indicators: N/A".into(),
                        |bits| format!("NVML clock event flags: {bits:#018x}"),
                    ));
                    if thermal_guard && trip.is_none() {
                        if signal.try_recv().is_ok() { break; }
                        let (available, reason) = gpu.check_thermal(&mut guard, &snapshot);
                        trip = reason;
                        if !available {
                            lines.push("GPU thermal guard: N/A (requires matched adapter, timestamp and sensor limit)".into());
                        }
                    }
                    if let Some(reason) = &trip {
                        lines.push(format!("Thermal stop: {reason}"));
                    }
                    let stage = Instant::now();
                    let per_processor = per_cpu.as_ref().map(PerCpu::sample).unwrap_or_default();
                    let pdh_ms = stage.elapsed().as_secs_f64() * 1000.0;
                    if per_processor.is_empty() {
                        lines.push("Per-processor utilization: N/A".into());
                    } else {
                        lines.extend(per_processor);
                    }
                    lines.extend(storage.iter().cloned());
                    let cpu_ms = system::thread_cpu_ms().zip(cpu_epoch).map(|(now, start)| (now - start).max(0.0));
                    let cost_ms = started.elapsed().as_secs_f64() * 1000.0;
                    lines.push(format!("Monitor OS counter wall time: {}", os_cost.record(Some(os_ms), " ms")));
                    lines.push(format!("Monitor GPU provider wall time: {}", gpu_cost.record(Some(gpu_ms), " ms")));
                    lines.push(format!("Monitor per-processor wall time: {}", pdh_cost.record(Some(pdh_ms), " ms")));
                    lines.push(cpu_ms.map_or_else(|| "Monitor thread CPU time: N/A".into(), |ms| format!("Monitor thread CPU time: {ms:.3} ms cumulative")));
                    lines.push(format!(
                        "Monitor sampling wall time: {}",
                        stats[3].record(Some(cost_ms), " ms")
                    ));
                    if sequence < history_limit as u64 {
                        use history::Reading;
                        let time = [
                            ("Monitor sampling wall time", Some(cost_ms)),
                            ("Monitor OS counter wall time", Some(os_ms)),
                            ("Monitor GPU provider wall time", Some(gpu_ms)),
                            ("Monitor per-processor wall time", Some(pdh_ms)),
                            ("Monitor thread CPU time (cumulative)", cpu_ms),
                        ];
                        let readings = base.into_iter().map(|(name, value, unit, source)| Reading { name, unit, source, value })
                            .chain(GPU_METRICS.into_iter().zip(snapshot.values).map(|((name, unit), value)| Reading { name, unit, source: "GPU", value }))
                            .chain(extra.into_iter().map(|(name, unit, value)| Reading { name, unit, source: "GPU", value }))
                            .chain(time.into_iter().map(|(name, value)| Reading { name, unit: "ms", source: "RustBench monitor", value }))
                            .collect();
                        if let Ok(mut history) = recorded.lock() {
                            history.push(history::Sample {
                                elapsed_ms: started.duration_since(epoch).as_millis() as u64,
                                gpu_source: gpu.source.clone(),
                                gpu_timestamp_ms: snapshot.driver_timestamp_ms,
                                readings,
                            });
                        }
                    }
                    if let Ok(mut slot) = result.lock() {
                        sequence += 1;
                        *slot = Some(Snapshot {
                            collected: Instant::now(),
                            sequence,
                            lines,
                        });
                    }
                    if signal.recv_timeout(Duration::from_secs(1).saturating_sub(started.elapsed()))
                        != Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop,
            latest,
            thread,
            history,
            stopping: false,
        })
    }
}

pub(crate) fn benchmark_guard() -> Monitor {
    Monitor {
        worker: Worker::start(true, true, 0).ok(),
        last_sample: None,
        lines: Vec::new(),
    }
}

fn threshold(limit: Option<f64>) -> String {
    limit.map_or_else(|| "N/A".into(), |limit| format!("{limit:.0} °C"))
}

pub fn run_cli(
    samples: usize,
    destination: Option<&Path>,
    output: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    let export = destination.map(history::Format::from_path).transpose()?;
    let mut monitor = Monitor {
        worker: Some(Worker::start(
            false,
            false,
            if export.is_some() { samples } else { 0 },
        )?),
        last_sample: None,
        lines: Vec::new(),
    };
    let deadline = Instant::now() + Duration::from_secs(samples as u64 + 10);
    loop {
        cancellation::check()?;
        monitor.refresh();
        if monitor
            .last_sample
            .is_some_and(|(_, count)| count >= samples as u64)
        {
            for line in &monitor.lines {
                writeln!(output, "{line}")?;
            }
            if let Some((format, path)) = export.zip(destination) {
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)?;
                let history = monitor
                    .worker
                    .as_ref()
                    .ok_or_else(|| std::io::Error::other("Monitor worker stopped"))?
                    .history
                    .lock()
                    .map_err(|_| std::io::Error::other("Monitor history unavailable"))?;
                let mut file = std::io::BufWriter::new(file);
                format.write(&mut file, &history, &monitor.lines)?;
                std::io::Write::flush(&mut file)?;
            }
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "monitor snapshot deadline elapsed",
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn utilization(previous: Option<(u64, u64)>, current: Option<(u64, u64)>) -> Option<f64> {
    let ((old_idle, old_total), (idle, total)) = previous.zip(current)?;
    let total = total.checked_sub(old_total)?;
    let idle = idle.checked_sub(old_idle)?;
    (total > 0 && idle <= total).then(|| (total - idle) as f64 * 100.0 / total as f64)
}

#[derive(Clone, Copy, Default)]
struct Aggregate {
    count: u64,
    min: f64,
    mean: f64,
    max: f64,
}

impl Aggregate {
    fn record(&mut self, value: Option<f64>, unit: &str) -> String {
        let Some(value) = value.filter(|v| v.is_finite()) else {
            return "N/A".into();
        };
        if self.count == 0 {
            self.min = value;
            self.max = value;
        }
        self.count += 1;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        self.mean += (value - self.mean) / self.count as f64;
        format!(
            "{value:.1}{unit} (min/avg/max {:.1}/{:.1}/{:.1}{unit}, n={})",
            self.min, self.mean, self.max, self.count
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_samples_and_shuts_down() {
        let mut monitor = Monitor::default();
        let started = Instant::now();
        monitor.tick(true, false, false);
        while started.elapsed() < Duration::from_secs(3) {
            monitor.tick(true, false, false);
            if monitor.lines.iter().any(|line| line.contains("n=3")) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        for line in monitor.lines.iter().take(6).chain(monitor.lines.last()) {
            println!("{line}");
        }
        assert!(monitor
            .lines
            .iter()
            .any(|line| line.starts_with("Monitor sampling wall time:")));
        let stopping = Instant::now();
        monitor.stop();
        assert!(monitor.worker.is_none());
        println!(
            "Monitor shutdown wall time: {:.3} ms",
            stopping.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn unavailable_values_do_not_affect_summary() {
        let mut stats = Aggregate::default();
        assert_eq!(stats.record(None, "%"), "N/A");
        stats.record(Some(10.0), "%");
        stats.record(Some(f64::NAN), "%");
        stats.record(Some(30.0), "%");
        assert_eq!(
            (stats.count, stats.min, stats.mean, stats.max),
            (2, 10.0, 20.0, 30.0)
        );
    }

    #[test]
    fn cpu_counter_resets_are_unavailable() {
        assert_eq!(utilization(Some((10, 20)), Some((20, 40))), Some(50.0));
        assert_eq!(utilization(Some((10, 20)), Some((5, 40))), None);
        assert_eq!(utilization(Some((10, 20)), None), None);
    }
}
