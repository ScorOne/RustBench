use crate::report::{csv_text, quoted};
use std::{
    io::{self, Write},
    path::Path,
};

pub(super) struct Reading {
    pub name: &'static str,
    pub unit: &'static str,
    pub source: &'static str,
    pub value: Option<f64>,
}

pub(super) struct Sample {
    pub elapsed_ms: u64,
    pub gpu_source: String,
    pub gpu_timestamp_ms: Option<i64>,
    pub readings: Vec<Reading>,
}

#[derive(Clone, Copy)]
pub(super) enum Format {
    Json,
    Csv,
    Text,
}

impl Format {
    pub fn from_path(path: &Path) -> io::Result<Self> {
        match path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("json") => Ok(Self::Json),
            Some("csv") => Ok(Self::Csv),
            Some("txt") => Ok(Self::Text),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Monitor output requires .json, .csv or .txt",
            )),
        }
    }

    pub fn write(
        self,
        mut out: impl Write,
        samples: &[Sample],
        summary: &[String],
    ) -> io::Result<()> {
        match self {
            Self::Json => {
                write!(out, "{{\"schema\":1,\"summary\":[")?;
                for (i, line) in summary.iter().enumerate() {
                    if i != 0 {
                        write!(out, ",")?;
                    }
                    write!(out, "{}", quoted(line))?;
                }
                write!(out, "],\"readings\":[")?;
            }
            Self::Csv => writeln!(
                out,
                "elapsed_ms,name,unit,source,value,availability,driver_timestamp_ms"
            )?,
            Self::Text => {
                for line in summary {
                    writeln!(out, "{line}")?;
                }
                writeln!(out, "\nSensor history")?;
            }
        }
        let mut first = true;
        for sample in samples {
            for reading in &sample.readings {
                let gpu = reading.source == "GPU";
                let source = if gpu {
                    &sample.gpu_source
                } else {
                    reading.source
                };
                let timestamp = gpu
                    .then_some(sample.gpu_timestamp_ms)
                    .flatten()
                    .map(|value| value.to_string());
                let value = reading
                    .value
                    .filter(|value| value.is_finite())
                    .map(|value| value.to_string());
                let availability = if value.is_some() {
                    "available"
                } else {
                    "unavailable"
                };
                match self {
                    Self::Json => {
                        if !first {
                            write!(out, ",")?;
                        }
                        first = false;
                        write!(out, "{{\"elapsed_ms\":{},\"name\":{},\"unit\":{},\"source\":{},\"value\":{},\"availability\":\"{availability}\",\"driver_timestamp_ms\":{}}}",
                            sample.elapsed_ms, quoted(reading.name), quoted(reading.unit.trim()), quoted(source),
                            value.as_deref().unwrap_or("null"), timestamp.as_deref().unwrap_or("null"))?;
                    }
                    Self::Csv => writeln!(
                        out,
                        "{},{},{},{},{},{availability},{}",
                        sample.elapsed_ms,
                        csv_text(reading.name),
                        csv_text(reading.unit.trim()),
                        csv_text(source),
                        value.as_deref().unwrap_or(""),
                        timestamp.as_deref().unwrap_or("")
                    )?,
                    Self::Text => writeln!(
                        out,
                        "{} ms | {} [{}] | {} {}",
                        sample.elapsed_ms,
                        reading.name,
                        source,
                        value.as_deref().unwrap_or("N/A"),
                        reading.unit.trim()
                    )?,
                }
            }
        }
        if matches!(self, Self::Json) {
            writeln!(out, "]}}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_missing_measurement_and_real_zero_separately() {
        let samples = [Sample {
            elapsed_ms: 10,
            gpu_source: "adapter \"A\"".into(),
            gpu_timestamp_ms: Some(12),
            readings: vec![
                Reading {
                    name: "Temperature",
                    unit: "°C",
                    source: "GPU",
                    value: Some(f64::NAN),
                },
                Reading {
                    name: "Load",
                    unit: "%",
                    source: "Windows",
                    value: Some(0.0),
                },
            ],
        }];
        let mut data = Vec::new();
        Format::Json.write(&mut data, &samples, &[]).unwrap();
        let data = String::from_utf8(data).unwrap();
        assert!(
            data.contains(r#""value":null,"availability":"unavailable","driver_timestamp_ms":12"#)
        );
        assert!(data.contains(r#""value":0,"availability":"available","driver_timestamp_ms":null"#));
    }
}
