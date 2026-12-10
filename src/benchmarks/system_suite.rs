use std::{
    io::{self, Write},
    path::Path,
};

use super::{
    cpu,
    full::{self, Group},
    gpu, storage,
};
use crate::{cancellation, cli::CpuOptions, report::Metric};

pub fn run(
    options: &CpuOptions,
    full_cpu: bool,
    integrity: bool,
    storage_target: Option<(&Path, bool)>,
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(Metric),
) -> io::Result<usize> {
    let mut failures = 0;
    if let Some((directory, direct)) = storage_target {
        failures += category("Storage", output, metric, |output, metric| {
            storage::run(directory, direct, options, output, progress, metric)
        })?;
    } else {
        writeln!(output, "Storage skipped: no destination selected.")?;
    }

    failures += category("CPU", output, metric, |output, metric| {
        if full_cpu {
            full::run_recorded(options, &Group::ALL, output, progress, metric)
        } else {
            cpu::run_quick_recorded(*options, output, progress, metric)
        }
    })?;
    failures += category("RAM", output, metric, |output, metric| {
        full::run_recorded(options, &[Group::Ram], output, progress, metric)
    })?;
    if integrity {
        failures += category("Memory integrity", output, metric, |output, metric| {
            full::run_recorded(options, &[Group::Integrity], output, progress, metric)
        })?;
    }
    failures += category("GPU", output, metric, |output, metric| {
        gpu::run(gpu::Selection::default(), options, output, progress, metric)
    })?;
    cancellation::check()?;
    Ok(failures)
}

fn category(
    name: &str,
    output: &mut dyn Write,
    metric: &mut dyn FnMut(Metric),
    run: impl FnOnce(&mut dyn Write, &mut dyn FnMut(Metric)) -> io::Result<()>,
) -> io::Result<usize> {
    cancellation::check()?;
    let mut count = 0;
    let result = run(output, &mut |value| {
        count += 1;
        metric(value);
    });
    match result {
        Ok(()) if count == 0 && name != "Memory integrity" => writeln!(
            output,
            "{name} skipped: this category produced no measurements."
        )?,
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::Unsupported && count == 0 => {
            writeln!(output, "{name} skipped: {error}")?
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
        Err(error) => {
            writeln!(
                output,
                "{name} failed: {error} ({count} completed measurements retained)."
            )?;
            return Ok(1);
        }
    }
    Ok(0)
}
