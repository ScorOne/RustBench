use std::{path::PathBuf, time::Duration};

pub const HELP: &str = "\
RustBench — local CPU, RAM, and storage benchmarks

Usage:
  rustbench          Open the interactive benchmark menu
  rustbench cpu [OPTIONS]
  rustbench ram [OPTIONS] [--integrity] [--stream-sweep] [--output FILE]
  rustbench system [OPTIONS] [--integrity] [--storage DIRECTORY] [--direct] [--output FILE]
  rustbench storage --drive DIRECTORY [--direct] [--duration MS] [--samples COUNT] [--output FILE]
  rustbench gpu [--list | --probe] [--adapter INDEX] [--backend vulkan|dx12]
                [--duration MS] [--samples COUNT] [--output FILE]
  rustbench diagnostics [--health-volume DIRECTORY] [--output FILE.json|csv|txt]
  rustbench monitor [--samples COUNT] [--output FILE.json|csv|txt]
  rustbench info
  rustbench compare A.json B.json
  rustbench export INPUT.json OUTPUT.json|csv|txt|html
  rustbench --portable
  rustbench --help

CPU options:
  --duration <MS>    Duration per sample, 100–60000 ms (default: 1000)
  --threads <COUNT>  Multi-thread worker count, 1–256 (default: available parallelism)
  --samples <COUNT>  Samples per workload and thread count, 2–31 (default: 3)
  --full             Run the full suite (up to 5000 ms, 11 samples);
                     --threads limits thread scaling
  -h, --help         Print help";

pub enum Command {
    Interactive,
    Portable,
    Help,
    Cpu(CpuOptions),
    Suite {
        system: bool,
        integrity: bool,
        stream_sweep: bool,
        options: CpuOptions,
        output: Option<PathBuf>,
        storage: Option<(PathBuf, bool)>,
    },
    Storage {
        directory: PathBuf,
        direct: bool,
        options: CpuOptions,
        output: Option<PathBuf>,
    },
    Gpu {
        selection: crate::benchmarks::gpu::Selection,
        list: bool,
        probe: bool,
        options: CpuOptions,
        output: Option<PathBuf>,
    },
    Info,
    Diagnostics {
        output: Option<PathBuf>,
        health_volume: Option<PathBuf>,
    },
    Monitor {
        samples: usize,
        output: Option<PathBuf>,
    },
    Compare(PathBuf, PathBuf),
    Export(PathBuf, PathBuf),
}

#[derive(Clone, Copy)]
pub struct CpuOptions {
    pub full: bool,
    pub duration: Duration,
    pub threads: usize,
    pub samples: usize,
}

pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let command = args.next();
    match command.as_deref() {
        None => return Ok(Command::Interactive),
        Some("-h" | "--help") => return Ok(Command::Help),
        Some("--portable") if args.next().is_none() => return Ok(Command::Portable),
        Some("monitor") => {
            let mut samples = None;
            let mut output = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--samples" if samples.is_none() => {
                        samples = Some(number(&flag, args.next(), 1, 120)?)
                    }
                    "--output" if output.is_none() => output = Some(path(&flag, args.next())?),
                    _ => return Err(format!("unexpected monitor option '{flag}'")),
                }
            }
            return Ok(Command::Monitor {
                samples: samples.unwrap_or(1),
                output,
            });
        }
        Some("diagnostics") => {
            let mut output = None;
            let mut health_volume = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--output" if output.is_none() => output = Some(path(&flag, args.next())?),
                    "--health-volume" if health_volume.is_none() => {
                        health_volume = Some(path(&flag, args.next())?)
                    }
                    _ => return Err(format!("unexpected diagnostics option '{flag}'")),
                }
            }
            return Ok(Command::Diagnostics {
                output,
                health_volume,
            });
        }
        Some("info") if args.next().is_none() => return Ok(Command::Info),
        Some(kind @ ("compare" | "export")) => {
            let first = args
                .next()
                .ok_or_else(|| format!("{kind} requires two paths"))?;
            let second = args
                .next()
                .ok_or_else(|| format!("{kind} requires two paths"))?;
            if args.next().is_some() {
                return Err(format!("{kind} requires exactly two paths"));
            }
            return Ok(if kind == "compare" {
                Command::Compare(first.into(), second.into())
            } else {
                Command::Export(first.into(), second.into())
            });
        }
        Some("cpu" | "ram" | "system" | "storage" | "gpu") => {}
        Some(command) => return Err(format!("unknown command '{command}'")),
    }
    let suite = command.as_deref() != Some("cpu");
    let storage_only = command.as_deref() == Some("storage");
    let gpu = command.as_deref() == Some("gpu");
    let system = command.as_deref() == Some("system");
    let mut integrity = false;
    let mut stream_sweep = false;
    let mut output = None;
    let mut directory = None;
    let mut direct = false;
    let mut list = false;
    let mut probe = false;
    let mut selection = crate::benchmarks::gpu::Selection::default();

    let mut options = CpuOptions {
        full: false,
        duration: Duration::from_secs(1),
        threads: std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(256),
        samples: 3,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--full" if !suite => options.full = true,
            "--integrity" if suite && !storage_only && !gpu => integrity = true,
            "--stream-sweep" if command.as_deref() == Some("ram") => stream_sweep = true,
            "--list" if gpu => list = true,
            "--probe" if gpu => probe = true,
            "--adapter" if gpu => {
                selection.adapter = Some(number(&flag, args.next(), 0, usize::MAX)?)
            }
            "--backend" if gpu => {
                selection.backend = Some(match args.next().as_deref() {
                    Some("vulkan") => wgpu::Backend::Vulkan,
                    Some("dx12") => wgpu::Backend::Dx12,
                    _ => return Err("--backend requires vulkan or dx12".into()),
                })
            }
            "--direct" if storage_only || system => direct = true,
            "--drive" if storage_only => directory = Some(path(&flag, args.next())?),
            "--storage" if system => directory = Some(path(&flag, args.next())?),
            "--output" if suite => {
                output = Some(
                    args.next()
                        .filter(|value| !value.is_empty())
                        .ok_or("--output requires a path")?
                        .into(),
                )
            }
            "-h" | "--help" => return Ok(Command::Help),
            "--duration" => {
                let millis = number(&flag, args.next(), 100, 60_000)?;
                options.duration = Duration::from_millis(millis as u64);
            }
            "--threads" if !storage_only && !gpu => {
                options.threads = number(&flag, args.next(), 1, 256)?
            }
            "--samples" => options.samples = number(&flag, args.next(), 2, 31)?,
            _ => return Err(format!("unknown option '{flag}'")),
        }
    }
    if (options.full || suite) && (options.duration.as_millis() > 5_000 || options.samples > 11) {
        return Err("This suite requires at most 5000 ms per sample and 11 samples".into());
    }
    if storage_only {
        return Ok(Command::Storage {
            directory: directory.ok_or("storage requires --drive DIRECTORY")?,
            direct,
            options,
            output,
        });
    }
    if gpu {
        if (list && probe)
            || (list && (selection.adapter.is_some() || selection.backend.is_some()))
            || ((list || probe) && output.is_some())
        {
            return Err(
                "Use --list alone, or --probe with optional adapter/backend selection".into(),
            );
        }
        return Ok(Command::Gpu {
            selection,
            list,
            probe,
            options,
            output,
        });
    }
    if direct && directory.is_none() {
        return Err("--direct requires --storage DIRECTORY".into());
    }
    if suite {
        return Ok(Command::Suite {
            system,
            integrity,
            stream_sweep,
            options,
            output,
            storage: directory.map(|directory| (directory, direct)),
        });
    }
    Ok(Command::Cpu(options))
}

fn path(flag: &str, value: Option<String>) -> Result<PathBuf, String> {
    value
        .filter(|value| !value.is_empty() && !value.starts_with("--"))
        .map(PathBuf::from)
        .ok_or_else(|| format!("{flag} requires a directory"))
}

fn number(flag: &str, value: Option<String>, min: usize, max: usize) -> Result<usize, String> {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{flag} requires an integer from {min} to {max}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_requires_an_explicit_directory() {
        let parse_args = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        assert!(parse_args(&["storage"]).is_err());
        assert!(parse_args(&["storage", "--drive", "--direct"]).is_err());
        assert!(parse_args(&["system", "--direct"]).is_err());
        assert!(matches!(
            parse_args(&["storage", "--drive", "D:/bench", "--direct"]),
            Ok(Command::Storage { direct: true, .. })
        ));
    }

    #[test]
    fn no_arguments_open_the_menu_and_help_stays_explicit() {
        assert!(matches!(
            parse(std::iter::empty()),
            Ok(Command::Interactive)
        ));
        assert!(matches!(
            parse(["--help".into()].into_iter()),
            Ok(Command::Help)
        ));
    }

    #[test]
    fn parses_cpu_options() {
        let args = [
            "cpu",
            "--threads",
            "4",
            "--samples",
            "5",
            "--duration",
            "250",
        ];
        let Command::Cpu(options) = parse(args.into_iter().map(String::from)).unwrap() else {
            panic!("expected CPU command");
        };
        assert_eq!(options.threads, 4);
        assert_eq!(options.samples, 5);
        assert_eq!(options.duration, Duration::from_millis(250));
    }

    #[test]
    fn rejects_invalid_options() {
        for args in [
            ["cpu", "--threads", "0"],
            ["cpu", "--duration", "60001"],
            ["cpu", "--samples", "1"],
            ["cpu", "--unknown", "5"],
        ] {
            assert!(parse(args.into_iter().map(String::from)).is_err());
        }
    }

    #[test]
    fn full_mode_accepts_bounds_and_rejects_long_runs() {
        let parse_args = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        assert!(matches!(
            parse_args(&["cpu", "--full", "--duration", "5000", "--samples", "11"]),
            Ok(Command::Cpu(CpuOptions { full: true, .. }))
        ));
        assert!(parse_args(&["cpu", "--duration", "5001", "--full"]).is_err());
        assert!(parse_args(&["cpu", "--full", "--samples", "12"]).is_err());
    }
}
