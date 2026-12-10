use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::{
    io::{self, Write},
    path::PathBuf,
};

use crate::{
    benchmarks::full::{self, Group},
    cancellation,
    cli::CpuOptions,
};

pub enum Plan {
    Quick,
    Diagnostics,
    Groups(Vec<Group>),
    System {
        full: bool,
        storage: Option<(PathBuf, bool)>,
    },
    Storage(PathBuf, bool),
    Gpu(crate::benchmarks::gpu::Selection),
}

pub enum Update {
    Line(String),
    Phase { workload: String, sample: usize },
    Metric(crate::report::Metric),
}

pub struct Job {
    pub updates: Receiver<Update>,
    pub thermal_guard: bool,
    worker: Option<JoinHandle<io::Result<usize>>>,
}

impl Job {
    pub fn spawn(options: CpuOptions, plan: Plan) -> io::Result<Self> {
        cancellation::reset();
        let thermal_guard = matches!(plan, Plan::Gpu(_) | Plan::System { .. });
        let (sender, updates) = mpsc::sync_channel(64);
        let worker = thread::Builder::new()
            .name("benchmark".into())
            .spawn(move || {
                let mut output = LineWriter {
                    sender: &sender,
                    pending: Vec::new(),
                };
                let mut progress = |name: &str, sample| {
                    let _ = sender.send(Update::Phase {
                        workload: name.into(),
                        sample,
                    });
                };
                let mut metric = |row| {
                    let _ = sender.send(Update::Metric(row));
                };
                let mut failures = 0;
                match plan {
                    Plan::Diagnostics => crate::diagnostics::run(&mut output)?,
                    Plan::Quick => crate::benchmarks::cpu::run_quick_recorded(
                        options,
                        &mut output,
                        &mut progress,
                        &mut metric,
                    )?,
                    Plan::Groups(groups) => full::run_recorded(
                        &options,
                        &groups,
                        &mut output,
                        &mut progress,
                        &mut metric,
                    )?,
                    Plan::Storage(directory, direct) => crate::benchmarks::storage::run(
                        &directory,
                        direct,
                        &options,
                        &mut output,
                        &mut progress,
                        &mut metric,
                    )?,
                    Plan::Gpu(selection) => crate::benchmarks::gpu::run(
                        selection,
                        &options,
                        &mut output,
                        &mut progress,
                        &mut metric,
                    )?,
                    Plan::System { full, storage } => {
                        failures = crate::benchmarks::system_suite::run(
                            &options,
                            full,
                            false,
                            storage
                                .as_ref()
                                .map(|(path, direct)| (path.as_path(), *direct)),
                            &mut output,
                            &mut progress,
                            &mut metric,
                        )?;
                    }
                }
                output.flush()?;
                Ok(failures)
            })?;
        Ok(Self {
            updates,
            thermal_guard,
            worker: Some(worker),
        })
    }

    pub fn finished(&mut self) -> Option<io::Result<usize>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        let worker = self.worker.take().expect("checked worker");
        Some(
            worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("benchmark worker panicked"))),
        )
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            cancellation::request();
            // Disconnect first so a sender blocked on a full queue can exit.
            let (_, disconnected) = mpsc::channel();
            drop(std::mem::replace(&mut self.updates, disconnected));
            let _ = worker.join();
        }
    }
}

struct LineWriter<'a> {
    sender: &'a SyncSender<Update>,
    pending: Vec<u8>,
}

impl Write for LineWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            if let Some(line) = part.strip_suffix(b"\n") {
                self.pending.extend_from_slice(line);
                self.flush()?;
            } else {
                self.pending.extend_from_slice(part);
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            self.sender
                .send(Update::Line(line))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn selected_workload_streams_results_and_progress() {
        let options = CpuOptions {
            full: true,
            duration: Duration::from_millis(100),
            threads: 1,
            samples: 2,
        };
        let mut job = Job::spawn(options, Plan::Groups(vec![Group::Scaling])).unwrap();
        let mut phases = Vec::new();
        let mut lines = Vec::new();
        loop {
            let finished = job.finished();
            for update in job.updates.try_iter() {
                match update {
                    Update::Line(line) => lines.push(line),
                    Update::Metric(_) => {}
                    Update::Phase { workload, sample } => {
                        assert!(workload.starts_with("Integer scaling"));
                        phases.push(sample);
                    }
                }
            }
            if let Some(result) = finished {
                result.unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(phases, [0, 1, 2]);
        assert!(lines.iter().any(|line| line.starts_with("Integer scaling")));
        assert!(!lines.iter().any(|line| line.starts_with("FP32 scalar")));
    }
}
