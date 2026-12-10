mod benchmarks;
mod cancellation;
mod cli;
mod diagnostics;
mod report;
mod stats;
mod storage_health;
mod system;
mod telemetry;
mod tui;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use benchmarks::cpu::run_quick_recorded;
use cli::{Command, CpuOptions};

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    let result = match cli::parse(args) {
        Ok(command @ (Command::Interactive | Command::Portable)) => {
            if io::stdin().is_terminal() && io::stdout().is_terminal() {
                tui::run(matches!(command, Command::Portable))
            } else {
                writeln!(io::stdout().lock(), "{}", cli::HELP)
            }
        }
        Ok(Command::Help) => writeln!(io::stdout().lock(), "{}", cli::HELP),
        Ok(Command::Monitor { samples, output }) => cancellation::install().and_then(|_handler| tui::monitor::run_cli(samples, output.as_deref(), &mut io::stdout().lock())),
        Ok(Command::Diagnostics { output, health_volume }) => cancellation::install().and_then(|_handler| diagnostics::run_with_export(&mut io::stdout().lock(), output.as_deref(), health_volume.as_deref())),
        Ok(Command::Info) => print_lines(system::information()),
        Ok(Command::Gpu { selection, list, probe, options, output }) =>
            cancellation::install().and_then(|_handler| {
                use benchmarks::gpu;
                let stdout = io::stdout();
                if list {
                    let adapters = gpu::list()?;
                    if adapters.is_empty() { return Err(io::Error::other("No hardware GPU adapter found")); }
                    return print_lines(adapters);
                }
                if probe { return gpu::probe(selection, &mut stdout.lock()); }
                let mut monitor = tui::monitor::benchmark_guard();
                let mut report = report::Report::new(options);
                gpu::run(selection, &options, &mut stdout.lock(), &mut |_, _| {},
                    &mut |metric| report.metrics.push(metric))?;
                report.telemetry = monitor.report_lines();
                monitor.stop();
                finish_report(report, output)
            }),
        Ok(Command::Storage {
            directory,
            direct,
            options,
            output,
        }) => cancellation::install().and_then(|_handler| {
            let mut report = report::Report::new(options);
            benchmarks::storage::run(
                &directory,
                direct,
                &options,
                &mut io::stdout(),
                &mut |_, _| {},
                &mut |metric| report.metrics.push(metric),
            )?;
            finish_report(report, output)
        }),
        Ok(Command::Compare(a, b)) => report::Report::load(&a).and_then(|left| {
            left.comparison(&report::Report::load(&b)?)
                .and_then(print_lines)
        }),
        Ok(Command::Export(source, destination)) => {
            report::Report::load(&source).and_then(|report| report.export(&destination))
        }
        Ok(Command::Suite {
            system,
            integrity,
            stream_sweep,
            options,
            output,
            storage,
        }) => cancellation::install().and_then(|_handler| {
            use benchmarks::full::Group;
            let mut report = report::Report::new(options);
            if system {
                let mut monitor = tui::monitor::benchmark_guard();
                let failures = benchmarks::system_suite::run(
                    &options, true, integrity, storage.as_ref().map(|(path, direct)| (path.as_path(), *direct)),
                    &mut io::stdout(), &mut |_, _| {}, &mut |metric| report.metrics.push(metric),
                )?;
                report.telemetry = monitor.report_lines();
                monitor.stop();
                finish_report(report, output)?;
                if failures > 0 {
                    return Err(io::Error::other(format!("{failures} benchmark categories failed; completed measurements were retained")));
                }
                return Ok(());
            }
            let mut groups = Vec::new();
            groups.push(if stream_sweep { Group::RamSweep } else { Group::Ram });
            if integrity {
                groups.push(Group::Integrity);
            }
            benchmarks::full::run_recorded(
                &options,
                &groups,
                &mut io::stdout(),
                &mut |_, _| {},
                &mut |metric| report.metrics.push(metric),
            )?;
            finish_report(report, output)
        }),
        Ok(Command::Cpu(options)) => cancellation::install().and_then(|_handler| {
            if options.full {
                let mut report = report::Report::new(options);
                benchmarks::full::run_recorded(
                    &options,
                    &benchmarks::full::Group::ALL,
                    &mut io::stdout(),
                    &mut |_, _| {},
                    &mut |metric| report.metrics.push(metric),
                )?;
                finish_report(report, None)
            } else {
                run_cpu(options)
            }
        }),
        Err(error) => {
            eprintln!("rustbench: {error}\nRun rustbench --help for usage.");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rustbench: {error}");
            if error.kind() == io::ErrorKind::Interrupted {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn finish_report(report: report::Report, output: Option<std::path::PathBuf>) -> io::Result<()> {
    print_lines(report.beginner_summary())?;
    print_lines(report.lines())?;
    if let Some(path) = output {
        report.export(&path)?;
    }
    Ok(())
}

fn print_lines(lines: Vec<String>) -> io::Result<()> {
    let mut output = io::stdout().lock();
    for line in lines {
        writeln!(output, "{line}")?;
    }
    Ok(())
}

fn run_cpu(options: CpuOptions) -> io::Result<()> {
    let mut output = io::stdout().lock();
    let progress = io::stderr();
    let interactive = progress.is_terminal();
    let mut report = report::Report::new(options);
    let result = run_quick_recorded(
        options,
        &mut output,
        &mut |name, sample| {
            if !interactive {
                return;
            }
            let phase = if sample == 0 {
                String::from("warm-up")
            } else {
                format!("sample {sample}/{}", options.samples)
            };
            let mut progress = progress.lock();
            let _ = write!(progress, "\r{name:<35} {phase:<16}");
            let _ = progress.flush();
        },
        &mut |metric| report.metrics.push(metric),
    );
    if interactive {
        let _ = write!(progress.lock(), "\r{:52}\r", "");
    }
    result?;
    for line in report.beginner_summary() {
        writeln!(output, "{line}")?;
    }
    Ok(())
}
