use std::{
    io::{self, Write},
    path::Path,
};

use crate::{
    benchmarks::{full, gpu, storage},
    cancellation,
    report::{csv_text, quoted},
};

#[cfg(windows)]
mod events;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finding {
    Passed,
    Warning,
    Failed,
    Unsupported,
    Inconclusive,
}

#[derive(Clone, Copy)]
struct Context {
    component: &'static str,
    source: &'static str,
    next_step: &'static str,
}

const CPU: Context = Context {
    component: "CPU",
    source: "RustBench arithmetic and runtime instruction detection",
    next_step:
        "Repeat at normal workload settings and check current WHEA records if the result recurs.",
};
const GPU: Context = Context {
    component: "GPU",
    source: "wgpu compute and readback",
    next_step: "Run the GPU probe for each available backend and compare the reported adapter and driver errors.",
};
const RAM: Context = Context {
    component: "RAM",
    source: "RustBench application-buffer patterns",
    next_step: "Repeat the check and use a bootable memory diagnostic if a mismatch recurs.",
};
const FILE: Context = Context {
    component: "Storage",
    source: "RustBench temporary file SHA-256 readback",
    next_step: "Check free space and permissions, then rerun the temporary file check.",
};
const HEALTH: Context = Context {
    component: "Storage",
    source: "Windows read-only storage properties and controller health data",
    next_step: "Review read-only health data with the drive vendor's utility and confirm that backups are current.",
};
const EVENT_LOG: Context = Context {
    component: "Windows",
    source: "Windows Event Log / System",
    next_step: "Check the event timestamps and provider details in Event Viewer.",
};

impl Finding {
    fn interpretation(self) -> &'static str {
        match self {
            Self::Passed => "The available evidence met this check's acceptance criteria.",
            Self::Warning => "The source reported an observation that merits correlation with other evidence.",
            Self::Failed => "The checked data or operation differed from its expected result. Hardware, software and I/O paths can contribute.",
            Self::Unsupported => "The platform or driver did not expose a required capability.",
            Self::Inconclusive => "Access, resources or provider errors may have prevented a determination.",
        }
    }
}

fn classify(kind: io::ErrorKind) -> Finding {
    match kind {
        io::ErrorKind::Unsupported => Finding::Unsupported,
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::WriteZero => {
            Finding::Failed
        }
        _ => Finding::Inconclusive,
    }
}

struct Row {
    context: Context,
    scope: &'static str,
    status: Finding,
    name: String,
    evidence: String,
    limit: &'static str,
}

struct Diagnostics<'a> {
    output: &'a mut dyn Write,
    rows: Vec<Row>,
}

impl Diagnostics<'_> {
    fn add(
        &mut self,
        context: Context,
        scope: &'static str,
        status: Finding,
        name: &str,
        evidence: String,
        limit: &'static str,
    ) -> io::Result<()> {
        cancellation::check()?;
        writeln!(self.output, "{status:?} | {name} | {evidence}. {limit}")?;
        self.rows.push(Row {
            context,
            scope,
            status,
            name: name.into(),
            evidence,
            limit,
        });
        Ok(())
    }

    fn result(
        &mut self,
        context: Context,
        name: &str,
        result: io::Result<String>,
        limit: &'static str,
    ) -> io::Result<()> {
        match result {
            Ok(evidence) => self.add(
                context,
                "diagnostic",
                Finding::Passed,
                name,
                evidence,
                limit,
            ),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
            Err(error) => self.add(
                context,
                "diagnostic",
                classify(error.kind()),
                name,
                error.to_string(),
                limit,
            ),
        }
    }
}

pub fn run(output: &mut dyn Write) -> io::Result<()> {
    run_with_export(output, None, None)
}

pub fn run_with_export(
    output: &mut dyn Write,
    destination: Option<&Path>,
    health_volume: Option<&Path>,
) -> io::Result<()> {
    let format = destination.map(Format::from_path).transpose()?;
    if let Some(path) = health_volume {
        if !path.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Health volume must be an existing directory",
            ));
        }
    }
    #[cfg(windows)]
    let started = events::utc_now();
    writeln!(output, "Hardware Diagnostics | bounded functional checks")?;
    let mut report = Diagnostics {
        output,
        rows: Vec::new(),
    };
    report.result(CPU, "CPU arithmetic", crate::benchmarks::cpu::check_arithmetic(),
        "Checks two deterministic scalar cases. Other instruction paths and sustained stability remain outside this check.")?;
    report.result(
        CPU,
        "CPU AVX2 cross-check",
        full::arithmetic::check_avx2(),
        "Checks one short integer workload on AVX2-capable processors.",
    )?;
    report.result(
        CPU,
        "CPU vector floating-point cross-check",
        full::arithmetic::check_vector_float(),
        "Checks bounded multiply/add sequences and lane results on available AVX2 and AVX-512F paths.",
    )?;
    let hardware = full::hardware::Hardware::detect();
    writeln!(
        report.output,
        "Runtime CPU instruction features: {}",
        hardware.features.join(", ")
    )?;
    let mut gpu_log = Vec::new();
    let result = gpu::diagnostic(&mut gpu_log);
    for line in String::from_utf8_lossy(&gpu_log).lines() {
        report.add(
            GPU,
            "diagnostic",
            Finding::Warning,
            "GPU adapter attempt",
            line.to_owned(),
            "Another adapter or backend may succeed.",
        )?;
    }
    report.result(
        GPU,
        "GPU compute and buffer integrity",
        result,
        "Checks one selected adapter and application-owned buffers, which may use shared memory.",
    )?;
    report.result(RAM, "RAM patterns", full::ram::check_integrity().map(|bytes| format!("Two patterns matched across {bytes} bytes")),
        "Covers application-owned memory only. A complete bootable memory diagnostic covers more physical addresses.")?;
    let directory = storage::default_directory();
    report.result(
        FILE,
        "Storage integrity",
        storage::check_integrity(&directory)
            .map_err(|error| {
                // The default temporary directory can contain a user name.
                // Preserve the error kind for classification and omit the path.
                io::Error::new(
                    error.kind(),
                    format!("Temporary file check: {:?}", error.kind()),
                )
            })
            .map(|()| "SHA-256 matched all 256 blocks of a 1 MiB temporary file".into()),
        "Cached readback on the default benchmark volume exercises the file I/O path.",
    )?;
    let health_target = health_volume.unwrap_or(&directory);
    match crate::storage_health::query(health_target) {
        Ok(health) => {
            let status = if health.critical_warning != 0 || health.media_errors != 0 {
                Finding::Warning
            } else {
                Finding::Passed
            };
            report.add(HEALTH, "device snapshot", status, "Selected-volume NVMe SMART/Health",
                health.lines().join("; "), "Controller-reported counters may include lifetime events and vendor endurance estimates.")?;
        }
        Err(error) if error.kind() == io::ErrorKind::InvalidData => report.add(
            HEALTH,
            "device snapshot",
            Finding::Inconclusive,
            "Selected-volume NVMe SMART/Health",
            error.to_string(),
            "The response could not be decoded.",
        )?,
        Err(error) => report.result(
            HEALTH,
            "Selected-volume NVMe SMART/Health",
            Err(error),
            "Health metrics unavailable for this volume or driver.",
        )?,
    }

    match crate::storage_health::temperature(health_target) {
        Ok(value) => report.add(
            HEALTH,
            "device snapshot",
            Finding::Passed,
            "Selected-volume Windows drive temperature",
            format!("Sensor index 0 reports {value} °C"),
            "The driver can expose multiple sensors with different locations.",
        )?,
        Err(error) => report.add(
            HEALTH,
            "device snapshot",
            if error.kind() == io::ErrorKind::Unsupported {
                Finding::Unsupported
            } else {
                Finding::Inconclusive
            },
            "Selected-volume Windows drive temperature",
            format!("N/A ({error})"),
            "Temperature property snapshot unavailable.",
        )?,
    }
    let prediction_limit =
        "Windows SMART prediction is a limited device warning, separate from host I/O validation.";
    match crate::storage_health::smart_prediction(health_target) {
        Ok(predicted) => report.add(
            HEALTH,
            "device snapshot",
            if predicted {
                Finding::Warning
            } else {
                Finding::Passed
            },
            "Selected-volume SMART prediction",
            crate::storage_health::prediction_label(predicted).into(),
            prediction_limit,
        )?,
        Err(error) => report.add(
            HEALTH,
            "device snapshot",
            if error.kind() == io::ErrorKind::Unsupported {
                Finding::Unsupported
            } else {
                Finding::Inconclusive
            },
            "Selected-volume SMART prediction",
            format!("N/A ({error})"),
            prediction_limit,
        )?,
    }
    #[cfg(windows)]
    {
        let ended = events::utc_now();
        for (name, filter) in events::FILTERS {
            for (history, scope) in [
                (true, "historical system log"),
                (false, "diagnostic window system log"),
            ] {
                cancellation::check()?;
                let label = format!("{scope}: {name}");
                let limit = "Filtered System log observations cannot establish a cause or link to RustBench.";
                match events::count(filter, &started, &ended, history) {
                    Ok(count) => {
                        let status = if count == 0 {
                            Finding::Passed
                        } else {
                            Finding::Warning
                        };
                        let interval = if history {
                            "seven days before diagnostic start"
                        } else {
                            "diagnostic start through end (exclusive)"
                        };
                        let count = if count == events::LIMIT {
                            format!("{count} or more")
                        } else {
                            count.to_string()
                        };
                        report.add(
                            EVENT_LOG,
                            scope,
                            status,
                            &label,
                            format!("{count} matching records, {interval}"),
                            limit,
                        )?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                    Err(error) => report.add(
                        EVENT_LOG,
                        scope,
                        Finding::Inconclusive,
                        &label,
                        error.to_string(),
                        limit,
                    )?,
                }
            }
        }
    }
    #[cfg(not(windows))]
    report.result(
        EVENT_LOG,
        "Windows System log",
        Err(io::ErrorKind::Unsupported.into()),
        "This provider requires Windows.",
    )?;

    if let Some((path, format)) = destination.zip(format) {
        let content = format.serialize(&report.rows);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(content.as_bytes())?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Format {
    Json,
    Csv,
    Text,
}

impl Format {
    fn from_path(path: &Path) -> io::Result<Self> {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("json") => Ok(Self::Json),
            Some("csv") => Ok(Self::Csv),
            Some("txt") => Ok(Self::Text),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "diagnostic output must use .json, .csv or .txt",
            )),
        }
    }

    fn serialize(self, rows: &[Row]) -> String {
        use std::fmt::Write as _;
        let version = env!("RUSTBENCH_VERSION");
        match self {
            Self::Text => {
                let mut out = format!("RustBench {version} hardware diagnostics\n");
                for row in rows {
                    writeln!(out, "\n{:?} | {} | {}\nScope: {}\nSource: {}\nEvidence: {}\nInterpretation: {}\nLimits: {}\nNext step: {}",
                        row.status, row.context.component, row.name, row.scope, row.context.source, row.evidence,
                        row.status.interpretation(), row.limit, row.context.next_step).unwrap();
                }
                out
            }
            Self::Json => {
                let mut out = format!(
                    "{{\"schema\":2,\"version\":{},\"findings\":[",
                    quoted(version)
                );
                for (i, row) in rows.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    write!(out, "{{\"scope\":{},\"status\":\"{:?}\",\"check\":{},\"evidence\":{},\"limitation\":{},\"component\":{},\"source\":{},\"interpretation\":{},\"next_step\":{}}}",
                        quoted(row.scope), row.status, quoted(&row.name), quoted(&row.evidence), quoted(row.limit),
                        quoted(row.context.component), quoted(row.context.source), quoted(row.status.interpretation()),
                        quoted(row.context.next_step)).unwrap();
                }
                out.push_str("]}\n");
                out
            }
            Self::Csv => {
                let mut out =
                    "schema,version,scope,status,check,evidence,limitation,component,source,interpretation,next_step\r\n".to_owned();
                for row in rows {
                    write!(
                        out,
                        "2,{},{},{:?},{},{},{},{},{},{},{}\r\n",
                        csv_text(version),
                        csv_text(row.scope),
                        row.status,
                        csv_text(&row.name),
                        csv_text(&row.evidence),
                        csv_text(row.limit),
                        csv_text(row.context.component),
                        csv_text(row.context.source),
                        csv_text(row.status.interpretation()),
                        csv_text(row.context.next_step),
                    )
                    .unwrap();
                }
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_mismatch_from_unavailable_evidence() {
        assert_eq!(classify(io::ErrorKind::InvalidData), Finding::Failed);
        assert_eq!(classify(io::ErrorKind::Unsupported), Finding::Unsupported);
        assert_eq!(
            classify(io::ErrorKind::PermissionDenied),
            Finding::Inconclusive
        );
        assert_eq!(classify(io::ErrorKind::OutOfMemory), Finding::Inconclusive);
    }

    #[test]
    fn diagnostic_exports_escape_evidence_and_keep_scope() {
        let rows = [Row {
            context: EVENT_LOG,
            scope: "historical system log",
            status: Finding::Warning,
            name: "test".into(),
            evidence: "event \"example\"".into(),
            limit: "limited",
        }];
        let json = Format::Json.serialize(&rows);
        assert!(json.contains(r#""status":"Warning""#));
        assert!(json.contains(r#"event \"example\""#));
        assert!(json.contains(r#""source":"Windows Event Log / System""#));
        let csv = Format::Csv.serialize(&rows);
        assert!(csv.contains(r#""event ""example""""#));
    }
}
