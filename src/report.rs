use std::{
    fmt::Write as _,
    fs::OpenOptions,
    io::{self, Read, Write},
    path::Path,
};

use crate::stats::Summary;

const SCHEMA: u32 = 3;
const BENCHMARK: u32 = 2;
const SCORING: u32 = 1;
const MAX_FILE: u64 = 512 * 1024;
const MAX_METRICS: usize = 256;
pub const MAX_TELEMETRY: usize = 32;

#[derive(Clone, Debug)]
pub struct Metric {
    pub name: String,
    pub unit: String,
    pub samples: Vec<f64>,
    pub adapter: Option<String>,
}

impl Metric {
    fn summary(&self) -> Summary {
        Summary::from_samples(&mut self.samples.clone()).expect("validated samples")
    }
}

#[derive(Clone, Debug)]
pub struct Report {
    pub machine: String,
    pub millis: u64,
    pub samples: usize,
    pub metrics: Vec<Metric>,
    version: String,
    threads: Option<usize>,
    pub telemetry: Vec<String>,
    benchmark: u32,
    scoring: u32,
}

impl Report {
    pub fn new(options: crate::cli::CpuOptions) -> Self {
        Self {
            machine: crate::benchmarks::full::hardware::Hardware::detect().model,
            millis: options.duration.as_millis() as u64,
            samples: options.samples,
            metrics: Vec::new(),
            version: env!("RUSTBENCH_VERSION").into(),
            threads: Some(options.threads),
            telemetry: Vec::new(),
            benchmark: BENCHMARK,
            scoring: SCORING,
        }
    }

    fn row(&self, name: &str, unit: &str, prefix: bool) -> Option<f64> {
        self.metrics
            .iter()
            .find(|row| {
                row.unit == unit
                    && if prefix {
                        row.name.starts_with(name)
                    } else {
                        row.name == name
                    }
            })
            .map(|row| row.summary().median)
    }

    pub fn scores(&self) -> Vec<(&'static str, Option<f64>)> {
        if !(1..=BENCHMARK).contains(&self.benchmark) || self.scoring != SCORING {
            return Vec::new();
        }
        let cpu = geometric([
            self.row("Integer i32 scalar", "Gop/s", false),
            self.row("FP32 scalar", "Gop/s", false),
            self.row("FP64 scalar", "Gop/s", false),
        ]);
        let bandwidth = geometric([
            self.row("RAM read 1T [", "GB/s", true),
            self.row("RAM write 1T [", "GB/s", true),
            self.row("RAM copy 1T [", "GB/s", true),
        ]);
        let latency = self
            .row("RAM pointer chase [", "ns/load", true)
            .map(|ns| 1000.0 / ns);
        let ram = geometric([bandwidth, latency]);
        let system = geometric([cpu, ram]);
        let spread = self
            .metrics
            .iter()
            .map(|row| row.summary().coefficient_of_variation().unwrap_or_default())
            .sum::<f64>();
        let consistency =
            (!self.metrics.is_empty()).then(|| 100.0 / (1.0 + spread / self.metrics.len() as f64));
        vec![
            ("CPU Overall", cpu),
            ("Memory Bandwidth", bandwidth),
            ("Memory Latency", latency),
            ("RAM Overall", ram),
            ("Combined System", system),
            ("Performance Consistency", consistency),
        ]
    }

    pub fn notes(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some((single, parallel)) = self
            .row("Integer scaling (1 threads)", "Miter/s", false)
            .zip(self.metrics.iter().rev().find(|row| {
                row.unit == "Miter/s"
                    && row.name.starts_with("Integer scaling (")
                    && row.name != "Integer scaling (1 threads)"
            }))
        {
            let workers = parallel
                .name
                .trim_start_matches("Integer scaling (")
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u32>().ok());
            let speedup = parallel.summary().median / single;
            if let Some(workers) = workers.filter(|&value| value > 1) {
                lines.push(format!("CPU integer scaling at {workers} workers: {speedup:.2}× speedup, {:.1}% of linear scaling.", 100.0 * speedup / f64::from(workers)));
            }
        }
        if let Some((single, parallel)) =
            self.row("RAM read 1T [", "GB/s", true)
                .zip(self.metrics.iter().rev().find(|row| {
                    row.unit == "GB/s"
                        && row.name.starts_with("RAM read ")
                        && row.name.contains("T [")
                        && !row.name.starts_with("RAM read 1T [")
                }))
        {
            let workers = parallel
                .name
                .trim_start_matches("RAM read ")
                .split_once("T [")
                .and_then(|(value, _)| value.parse::<u32>().ok());
            let speedup = parallel.summary().median / single;
            if let Some(workers) = workers.filter(|&value| value > 1) {
                lines.push(format!("RAM read scaling at {workers} workers: {speedup:.2}× speedup, {:.1}% of linear scaling.", 100.0 * speedup / f64::from(workers)));
            }
        }
        if let Some((seq, chase)) = self
            .row("RAM sequential loads [", "ns/load", true)
            .zip(self.row("RAM pointer chase [", "ns/load", true))
        {
            lines.push(format!("Dependent random traversal was {:.2}× the sequential cost per load; pointer-heavy workloads may be latency-sensitive.", chase / seq));
        }
        if let Some((variation, name)) = self
            .metrics
            .iter()
            .map(|row| {
                (
                    row.summary().coefficient_of_variation().unwrap_or_default(),
                    row.name.as_str(),
                )
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
        {
            lines.push(format!(
                "Largest sample variation: {name}, CV {:.2}%.",
                variation * 100.0
            ));
        }
        if self.metrics.iter().any(|row| {
            row.summary()
                .coefficient_of_variation()
                .is_some_and(|cv| cv >= 0.10)
        }) {
            lines.push("Warning: At least one row has CV of 10% or higher. Check raw samples and repeat under similar conditions. Scheduling, background activity and clocks can affect consistency.".into());
        }
        lines
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Legacy measurement indices v{} | benchmark v{}",
            self.scoring, self.benchmark
        )];
        lines.extend(self.scores().into_iter().map(|(name, score)| {
            format!(
                "{name}: {}",
                score.map_or_else(|| "N/A".into(), |score| format!("{score:.3}"))
            )
        }));
        lines.extend(self.notes());
        lines
    }

    pub fn beginner_summary(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Summary: {} workload measurements on {}.",
            self.metrics.len(),
            self.machine
        )];
        if let Some(adapter) = self
            .metrics
            .iter()
            .find_map(|metric| metric.adapter.as_deref())
        {
            lines.push(format!("GPU adapter: {adapter}."));
        }
        for (prefix, unit, text) in [
            (
                "Integer scaling (1 threads)",
                "Miter/s",
                "CPU one-worker integer throughput",
            ),
            (
                "Integer (1 threads)",
                "Miter/s",
                "CPU one-worker integer throughput",
            ),
            (
                "Floating-point (1 threads)",
                "Miter/s",
                "CPU one-worker floating-point throughput",
            ),
            ("Integer i32 scalar", "Gop/s", "CPU scalar arithmetic"),
            ("GPU FP32 compute", "Gop/s", "GPU FP32 compute"),
            ("GPU FP16 compute", "Gop/s", "GPU FP16 compute"),
            ("RAM read 1T [", "GB/s", "RAM single-worker read bandwidth"),
            (
                "RAM pointer chase [",
                "ns/load",
                "RAM dependent random access latency",
            ),
            (
                "Storage Random read",
                "IOPS",
                "Storage random-read operations per second",
            ),
        ] {
            if let Some(row) = self
                .metrics
                .iter()
                .find(|row| row.unit == unit && row.name.starts_with(prefix))
            {
                let summary = row.summary();
                let context = if prefix.starts_with("Storage ") {
                    format!(" ({})", row.name)
                } else {
                    String::new()
                };
                lines.push(format!(
                    "{text}{context}: {:.2} {unit} median, {:.1}% sample CV.",
                    summary.median,
                    100.0 * summary.coefficient_of_variation().unwrap_or_default()
                ));
            }
        }
        for row in self
            .metrics
            .iter()
            .filter(|row| row.unit == "MB/s" && row.name.starts_with("Storage Sequential read"))
        {
            let stats = row.summary();
            lines.push(format!(
                "{}: {:.2} MB/s median, {:.2} MB/s best sample.",
                row.name, stats.median, stats.max
            ));
        }
        lines.extend(
            self.notes()
                .into_iter()
                .take_while(|line| !line.starts_with("Largest sample variation")),
        );
        lines.push(
                    "Gop/s means billions of operations per second. IOPS counts I/O requests per second. CV describes variation between samples."
                .into(),
        );
        lines.push("Rating: Insufficient reference data".into());
        lines.push("Standardized CPU, GPU, RAM, Storage and Overall System Scores: unavailable (reference policy v1).".into());
        lines
    }

    pub fn result_lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "{} ms/sample | {} samples | {}",
                self.millis, self.samples, self.machine
            ),
            format!(
                "{:<35} {:<9} {:>12} {:>12} {:>12} {:>12}",
                "Workload", "Unit", "Median", "Min", "Max", "Std dev"
            ),
        ];
        lines.extend(self.metrics.iter().map(|row| {
            let data = row.summary();
            format!(
                "{:<35} {:<9} {:>12.3} {:>12.3} {:>12.3} {:>12.3}",
                row.name, row.unit, data.median, data.min, data.max, data.std_dev
            )
        }));
        lines.extend(self.lines());
        lines
    }

    pub fn comparison(&self, other: &Self) -> io::Result<Vec<String>> {
        if !(1..=BENCHMARK).contains(&self.benchmark)
            || self.scoring != SCORING
            || (self.benchmark, self.scoring, self.millis, self.samples)
                != (other.benchmark, other.scoring, other.millis, other.samples)
        {
            return Err(io::Error::other(
                "Reports use different benchmark/scoring versions or sampling settings",
            ));
        }
        let mut lines = vec![
            format!(
                "Local comparison (A is the baseline; no population rating): {} | B: {}",
                self.machine, other.machine
            ),
            format!(
                "{:<35} {:<9} {:>12} {:>12} {:>12}",
                "Common workload", "Unit", "A median", "B median", "B vs A"
            ),
        ];
        for a in &self.metrics {
            if a.unit == "ms" {
                continue;
            }
            if let Some(b) = other
                .metrics
                .iter()
                .find(|b| b.name == a.name && b.unit == a.unit)
            {
                let left = a.summary().median;
                let right = b.summary().median;
                let change = if matches!(
                    a.unit.as_str(),
                    "ns/load" | "ns/op" | "ns/step" | "ms/dispatch"
                ) {
                    (left - right) / left
                } else {
                    (right - left) / left
                };
                lines.push(format!(
                    "{:<35} {:<9} {:>12.3} {:>12.3} {:>+11.2}%",
                    a.name,
                    a.unit,
                    left,
                    right,
                    change * 100.0
                ));
            }
        }
        if lines.len() == 2 {
            return Err(io::Error::other("No comparable workload rows"));
        }
        lines.push("Positive percentages indicate better performance on B; latency uses percentage reduction.".into());
        Ok(lines)
    }

    pub fn json(&self) -> String {
        let mut data = format!("{{\"schema\":{SCHEMA},\"benchmark\":{},\"scoring\":{},\"machine\":{},\"milliseconds\":{},\"samples\":{},\"metrics\":[",
            self.benchmark, self.scoring, quoted(&self.machine), self.millis, self.samples);
        for (index, row) in self.metrics.iter().enumerate() {
            if index != 0 {
                data.push(',');
            }
            write!(data, "[{},{},[", quoted(&row.name), quoted(&row.unit)).unwrap();
            for (index, value) in row.samples.iter().enumerate() {
                if index != 0 {
                    data.push(',');
                }
                write!(data, "{value}").unwrap();
            }
            data.push(']');
            if let Some(adapter) = &row.adapter {
                write!(data, ",{}", quoted(adapter)).unwrap();
            }
            data.push(']');
        }
        data.push_str("],\"version\":");
        data.push_str(&quoted(&self.version));
        if let Some(threads) = self.threads {
            write!(data, ",\"threads\":{threads}").unwrap();
        }
        data.push_str(",\"telemetry\":[");
        for (index, line) in self.telemetry.iter().enumerate() {
            if index != 0 {
                data.push(',');
            }
            data.push_str(&quoted(line));
        }
        data.push_str("],\"statistics\":[");
        for (index, row) in self.metrics.iter().enumerate() {
            if index != 0 {
                data.push(',');
            }
            let stats = row.summary();
            write!(
                data,
                "{{\"min\":{},\"max\":{},\"mean\":{},\"median\":{},\"std_dev\":{},\"cv\":{},\"p10\":{},\"p90\":{},\"tukey_outliers\":{}}}",
                stats.min, stats.max, stats.mean, stats.median, stats.std_dev,
                optional_number(stats.coefficient_of_variation(), "null"),
                optional_number(stats.p10, "null"), optional_number(stats.p90, "null"),
                optional_number(stats.outliers, "null"),
            ).unwrap();
        }
        data.push_str("]}");
        data
    }

    pub fn decode(data: &str) -> io::Result<Self> {
        let mut json = Input(data);
        json.take("{")?;
        json.field("schema")?;
        let schema = json.integer::<u32>()?;
        if !(1..=SCHEMA).contains(&schema) {
            return Err(invalid());
        }
        json.take(",")?;
        json.field("benchmark")?;
        let benchmark = json.integer()?;
        json.take(",")?;
        json.field("scoring")?;
        let scoring = json.integer()?;
        json.take(",")?;
        json.field("machine")?;
        let machine = json.string()?;
        json.take(",")?;
        json.field("milliseconds")?;
        let millis = json.integer()?;
        json.take(",")?;
        json.field("samples")?;
        let samples = json.integer()?;
        if !(100..=60_000).contains(&millis) || !(2..=31).contains(&samples) {
            return Err(invalid());
        }
        json.take(",")?;
        json.field("metrics")?;
        json.take("[")?;
        let mut metrics: Vec<Metric> = Vec::new();
        if !json.eat("]") {
            loop {
                if metrics.len() == MAX_METRICS {
                    return Err(invalid());
                }
                json.take("[")?;
                let name = json.string()?;
                json.take(",")?;
                let unit = json.string()?;
                if !matches!(
                    unit.as_str(),
                    "GB/s"
                        | "MB/s"
                        | "Gop/s"
                        | "ns/load"
                        | "ns/op"
                        | "ns/step"
                        | "ms"
                        | "ms/dispatch"
                        | "IOPS"
                        | "Miter/s"
                        | "Mbranch/s"
                        | "Mpixel/s"
                ) || metrics
                    .iter()
                    .any(|metric| metric.name == name && metric.unit == unit)
                {
                    return Err(invalid());
                }
                json.take(",")?;
                json.take("[")?;
                let mut values = Vec::with_capacity(samples);
                for index in 0..samples {
                    if index != 0 {
                        json.take(",")?;
                    }
                    let value = json.number()?;
                    if !(1e-12..=1e12).contains(&value) {
                        return Err(invalid());
                    }
                    values.push(value);
                }
                json.take("]")?;
                let adapter = if json.eat(",") {
                    Some(json.string()?)
                } else {
                    None
                };
                json.take("]")?;
                metrics.push(Metric {
                    name,
                    unit,
                    samples: values,
                    adapter,
                });
                if json.eat("]") {
                    break;
                }
                json.take(",")?;
            }
        }
        let mut version = "unknown".to_owned();
        let mut threads = None;
        let mut telemetry = Vec::new();
        if schema >= 2 {
            json.take(",")?;
            json.field("version")?;
            version = json.string()?;
            json.take(",")?;
            if json.0.trim_start().starts_with("\"threads\"") {
                json.field("threads")?;
                let count = json.integer()?;
                if !(1..=256).contains(&count) {
                    return Err(invalid());
                }
                threads = Some(count);
                json.take(",")?;
            }
            json.field("telemetry")?;
            json.take("[")?;
            if !json.eat("]") {
                loop {
                    if telemetry.len() == MAX_TELEMETRY {
                        return Err(invalid());
                    }
                    telemetry.push(json.string()?);
                    if json.eat("]") {
                        break;
                    }
                    json.take(",")?;
                }
            }
        }
        if schema >= 3 {
            json.take(",")?;
            json.field("statistics")?;
            json.take("[")?;
            for index in 0..metrics.len() {
                if index != 0 {
                    json.take(",")?;
                }
                json.take("{")?;
                for (field, name) in [
                    "min",
                    "max",
                    "mean",
                    "median",
                    "std_dev",
                    "cv",
                    "p10",
                    "p90",
                    "tukey_outliers",
                ]
                .into_iter()
                .enumerate()
                {
                    if field != 0 {
                        json.take(",")?;
                    }
                    json.field(name)?;
                    // Summary fields are derived and recomputed from raw samples.
                    if !json.eat("null") {
                        json.number()?;
                    }
                }
                json.take("}")?;
            }
            json.take("]")?;
        }
        json.take("}")?;
        if !json.0.trim().is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            machine,
            millis,
            samples,
            metrics,
            version,
            threads,
            telemetry,
            benchmark,
            scoring,
        })
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let mut data = String::new();
        std::fs::File::open(path)?
            .take(MAX_FILE + 1)
            .read_to_string(&mut data)?;
        if data.len() as u64 > MAX_FILE {
            return Err(invalid());
        }
        Self::decode(&data)
    }

    pub fn export(&self, path: &Path) -> io::Result<()> {
        let content = match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("json") => self.json(),
            Some("csv") => self.csv(),
            Some("html" | "htm") => self.html(),
            Some("txt") => self.plain_text(),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Select a .json, .csv, .txt or .html output file",
                ))
            }
        };
        let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
        file.write_all(content.as_bytes())
    }

    fn plain_text(&self) -> String {
        let mut lines = vec![format!(
            "RustBench {} | worker limit {}",
            self.version,
            self.threads
                .map_or_else(|| "N/A".into(), |count| count.to_string())
        )];
        lines.extend(self.telemetry.iter().cloned());
        lines.extend(self.result_lines());
        for row in &self.metrics {
            let stats = row.summary();
            lines.push(format!(
                "{} ({}) | mean {:.6} | CV {:.2}% | p10 {} | p90 {} | Tukey outliers {} | samples {:?}",
                row.name,
                row.unit,
                stats.mean,
                stats.coefficient_of_variation().unwrap_or_default() * 100.0,
                optional_number(stats.p10, "N/A"),
                optional_number(stats.p90, "N/A"),
                optional_number(stats.outliers, "N/A"),
                row.samples
            ));
        }
        lines.join("\n") + "\n"
    }

    fn csv(&self) -> String {
        let telemetry = csv_text(&self.telemetry.join(" | "));
        let mut out = "benchmark_version,scoring_version,machine,milliseconds,sample_count,workload,unit,sample,value,median,min,max,std_dev,adapter,rustbench_version,worker_limit,mean,cv,telemetry,p10,p90,tukey_outliers\r\n".to_owned();
        for row in &self.metrics {
            let summary = row.summary();
            for (index, value) in row.samples.iter().enumerate() {
                write!(
                    out,
                    "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
                    self.benchmark,
                    self.scoring,
                    csv_text(&self.machine),
                    self.millis,
                    self.samples,
                    csv_text(&row.name),
                    csv_text(&row.unit),
                    index + 1,
                    value,
                    summary.median,
                    summary.min,
                    summary.max,
                    summary.std_dev,
                    csv_text(row.adapter.as_deref().unwrap_or_default()),
                    csv_text(&self.version),
                    self.threads
                        .map_or_else(String::new, |count| count.to_string()),
                    summary.mean,
                    summary.coefficient_of_variation().unwrap_or_default(),
                    telemetry,
                    optional_number(summary.p10, ""),
                    optional_number(summary.p90, ""),
                    optional_number(summary.outliers, ""),
                )
                .unwrap();
            }
        }
        out
    }

    fn html(&self) -> String {
        let mut out = format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>RustBench report</title><style>body{{background:#111b23;color:#d9eef4;font:16px system-ui;margin:2rem}}h1,h2{{color:#56d7e3}}table{{border-collapse:collapse}}td,th{{border:1px solid #47717a;padding:.4rem}}th{{text-align:left}}</style><h1>RustBench report</h1><p>{} · {} ms/sample · {} samples</p><h2>Scores and observations</h2><ul>",
            html_text(&self.machine), self.millis, self.samples);
        for line in self.lines() {
            write!(out, "<li>{}</li>", html_text(&line)).unwrap();
        }
        out.push_str("</ul><h2>Measurements</h2><table><thead><tr><th>Workload<th>Unit<th>Median<th>Min<th>Max<th>Std dev<th>Samples<th>Adapter</tr></thead><tbody>");
        for row in &self.metrics {
            let summary = row.summary();
            write!(
                out,
                "<tr><td>{}<td>{}<td>{:.6}<td>{:.6}<td>{:.6}<td>{:.6}<td>{:?}<td>{}</tr>",
                html_text(&row.name),
                html_text(&row.unit),
                summary.median,
                summary.min,
                summary.max,
                summary.std_dev,
                row.samples,
                html_text(row.adapter.as_deref().unwrap_or_default())
            )
            .unwrap();
        }
        out.push_str("</tbody></table></html>");
        out
    }
}

fn optional_number(value: Option<impl ToString>, missing: &str) -> String {
    value.map_or_else(|| missing.to_owned(), |value| value.to_string())
}

fn geometric<const N: usize>(values: [Option<f64>; N]) -> Option<f64> {
    let mut total = 0.0;
    for value in values {
        total += value?.ln();
    }
    Some((total / N as f64).exp())
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or unsupported RustBench JSON report",
    )
}

pub(crate) fn quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                write!(out, "\\u{:04x}", c as u32).unwrap();
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn csv_text(value: &str) -> String {
    let prefix = if value.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

fn html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

struct Input<'a>(&'a str);

impl Input<'_> {
    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.0.trim_start().strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn take(&mut self, token: &str) -> io::Result<()> {
        self.eat(token).then_some(()).ok_or_else(invalid)
    }

    fn field(&mut self, field: &str) -> io::Result<()> {
        if self.string()? != field {
            return Err(invalid());
        }
        self.take(":")
    }

    fn integer<T: std::str::FromStr>(&mut self) -> io::Result<T> {
        let data = self.0.trim_start();
        let end = data.bytes().take_while(u8::is_ascii_digit).count();
        let (token, rest) = data.split_at(end);
        self.0 = rest;
        token.parse().map_err(|_| invalid())
    }

    fn number(&mut self) -> io::Result<f64> {
        let data = self.0.trim_start();
        let end = data
            .bytes()
            .take_while(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
            .count();
        let (token, rest) = data.split_at(end);
        self.0 = rest;
        token.parse().map_err(|_| invalid())
    }

    fn string(&mut self) -> io::Result<String> {
        self.take("\"")?;
        let mut result = String::new();
        let mut chars = self.0.char_indices();
        while let Some((index, c)) = chars.next() {
            match c {
                '"' => {
                    self.0 = &self.0[index + 1..];
                    return Ok(result);
                }
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some(c @ ('"' | '\\' | '/')) => result.push(c),
                    Some('u') => {
                        let mut code = 0;
                        for _ in 0..4 {
                            code = code * 16
                                + chars
                                    .next()
                                    .and_then(|(_, c)| c.to_digit(16))
                                    .ok_or_else(invalid)?;
                        }
                        let decoded = char::from_u32(code)
                            .filter(|c| !c.is_control())
                            .ok_or_else(invalid)?;
                        result.push(decoded);
                    }
                    _ => return Err(invalid()),
                },
                c if c.is_control() => return Err(invalid()),
                c => result.push(c),
            }
            if result.len() > 1024 {
                return Err(invalid());
            }
        }
        Err(invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(value: f64) -> Report {
        Report {
            machine: "<host & \"name\">".into(),
            version: env!("RUSTBENCH_VERSION").into(),
            threads: Some(12),
            telemetry: vec!["CPU frequency: N/A".into()],
            millis: 100,
            samples: 2,
            metrics: vec![Metric {
                name: "Latency".into(),
                unit: "ns/load".into(),
                samples: vec![value, value],
                adapter: None,
            }],
            benchmark: BENCHMARK,
            scoring: SCORING,
        }
    }

    #[test]
    fn legacy_report_loads_without_session_metadata() {
        let report = Report::decode(r#"{"schema":1,"benchmark":1,"scoring":1,"machine":"fixture","milliseconds":100,"samples":2,"metrics":[]}"#).unwrap();
        assert_eq!(report.version, "unknown");
        assert_eq!(report.threads, None);
        assert!(report.telemetry.is_empty());
        assert_eq!(
            Report::decode(&report.json()).unwrap().json(),
            report.json()
        );
    }

    #[test]
    fn round_trip_and_offline_html_escape() {
        let report = example(20.0);
        let decoded = Report::decode(&report.json()).unwrap();
        assert_eq!(decoded.json(), report.json());
        assert!(decoded
            .html()
            .contains("&lt;host &amp; &quot;name&quot;&gt;"));
        assert!(decoded.csv().contains("benchmark_version"));
        assert!(Report::decode(&report.json().replace("20", "0")).is_err());
    }

    #[test]
    fn comparison_treats_lower_latency_as_better_and_rejects_mismatches() {
        let left = example(20.0);
        let mut right = example(10.0);
        let comparison = left.comparison(&right).unwrap();
        assert!(comparison[2].contains("+50.00%"));
        right.benchmark += 1;
        assert!(left.comparison(&right).is_err());
    }

    #[test]
    fn storage_mode_and_units_are_part_of_the_comparison_identity() {
        let mut cached = example(20.0);
        cached.metrics[0].name = "Storage Random read 4 KiB [cached]".into();
        cached.metrics[0].unit = "ns/op".into();
        let imported = Report::decode(&cached.json()).unwrap();
        let mut direct = imported.clone();
        direct.metrics[0].name = "Storage Random read 4 KiB [direct+write-through]".into();
        assert!(imported.comparison(&direct).is_err());
        direct.metrics[0].name = imported.metrics[0].name.clone();
        direct.metrics[0].samples = vec![10.0, 10.0];
        assert!(imported.comparison(&direct).unwrap()[2].contains("+50.00%"));
        assert!(imported
            .beginner_summary()
            .iter()
            .any(|line| line.contains("Insufficient reference data")));
    }
}
