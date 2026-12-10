use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LIMIT: usize = 30;
const MAX_RECORD_BYTES: u64 = 512 * 1024;
const EXTENSION: &str = "rustbench";

#[derive(Clone)]
pub struct Record {
    pub title: String,
    pub lines: Vec<String>,
    pub measured: Option<crate::report::Report>,
}

pub fn directory(portable: bool) -> Option<PathBuf> {
    if std::env::var_os("RUSTBENCH_NO_HISTORY").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return None;
    }
    if portable {
        return std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("rustbench-data")));
    }
    if let Some(path) = std::env::var_os("RUSTBENCH_HOME").filter(|path| !path.is_empty()) {
        return Some(path.into());
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(base.join("RustBench").join("history"))
}

pub fn load(directory: &Path) -> io::Result<Vec<Record>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut latest = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some(EXTENSION)
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        latest.push(path);
        latest.sort_unstable_by(|a, b| b.cmp(a));
        latest.truncate(LIMIT);
    }
    let mut records = Vec::new();
    for path in latest {
        let mut contents = String::new();
        File::open(path)?
            .take(MAX_RECORD_BYTES + 1)
            .read_to_string(&mut contents)?;
        if contents.len() as u64 > MAX_RECORD_BYTES {
            continue;
        }
        let mut raw = contents.lines();
        let title = raw.next().unwrap_or_default();
        let mut raw = raw.peekable();
        let measured = raw
            .peek()
            .and_then(|line| line.strip_prefix("!rustbench-json:"))
            .and_then(|json| crate::report::Report::decode(json).ok());
        if raw
            .peek()
            .is_some_and(|line| line.starts_with("!rustbench-json:"))
        {
            raw.next();
        }
        let clean = |line: &str| {
            line.chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>()
        };
        let title = clean(title);
        if !title.is_empty() {
            records.push(Record {
                title,
                lines: raw.map(clean).collect(),
                measured,
            });
        }
    }
    Ok(records)
}

pub fn save(directory: &Path, record: &Record) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let base = format!("{:030}-{}", time.as_nanos(), std::process::id());
    let temporary = directory.join(format!("{base}.tmp"));
    let destination = directory.join(format!("{base}.{EXTENSION}"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = (|| {
        writeln!(file, "{}", record.title)?;
        if let Some(report) = &record.measured {
            writeln!(file, "!rustbench-json:{}", report.json())?;
        }
        for line in &record.lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, destination));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_results_round_trip_and_partial_files_are_ignored() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("rustbench-test-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let result = Record {
            title: "Quick Benchmark".into(),
            lines: vec!["100 ms/sample".into(), "Integer".into()],
            measured: None,
        };
        fs::write(directory.join("incomplete.tmp"), "uncommitted").unwrap();
        save(&directory, &result).unwrap();
        let loaded = load(&directory).unwrap();
        for entry in fs::read_dir(&directory).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        fs::remove_dir(&directory).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].title, result.title);
        assert_eq!(loaded[0].lines, result.lines);
    }
}
