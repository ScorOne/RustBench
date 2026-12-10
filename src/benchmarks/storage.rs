use std::{
    fs::File,
    hint::black_box,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::cpu::WARMUP;
use crate::{cancellation, cli::CpuOptions, report::Metric, stats::Summary};

#[cfg(windows)]
#[path = "storage_queue.rs"]
mod queue;

const MIB: usize = 1024 * 1024;
const FILE_BYTES: usize = 32 * MIB;
const BLOCK: usize = 256 * 1024;
const RANDOM: usize = 4096;
const ALIGNMENT: usize = 64 * 1024;
const MIN_FREE: u64 = 512 * MIB as u64;
const DIRECTORY: &str = "RustBench-Storage";

pub fn default_directory() -> PathBuf {
    std::env::temp_dir().join(DIRECTORY)
}

pub fn drive_directories() -> Vec<PathBuf> {
    platform::drives()
        .into_iter()
        .map(|root| root.join(DIRECTORY))
        .collect()
}

#[cfg(windows)]
fn storage_health_target(path: &Path) -> io::Result<PathBuf> {
    // When the benchmark directory does not yet exist, query its closest existing volume.
    let path = std::path::absolute(path)?;
    for directory in path.ancestors() {
        match directory.canonicalize() {
            Ok(existing) if existing.is_dir() => return Ok(existing),
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

#[cfg(windows)]
pub(crate) fn nvme_health(path: &Path) -> io::Result<Vec<u8>> {
    platform::nvme_health(&storage_health_target(path)?)
}

#[cfg(windows)]
pub(crate) fn smart_prediction(path: &Path) -> io::Result<bool> {
    platform::smart_prediction(&storage_health_target(path)?)
}

#[cfg(windows)]
pub(crate) fn storage_temperature(path: &Path) -> io::Result<Vec<u8>> {
    platform::storage_temperature(&storage_health_target(path)?)
}

fn at(path: &Path, operation: &str, error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Interrupted {
        return error;
    }
    io::Error::new(
        error.kind(),
        format!("{operation} '{}': {error}", path.display()),
    )
}

fn prepare(directory: &Path) -> io::Result<(PathBuf, Volume)> {
    let absolute = std::path::absolute(directory)
        .map_err(|error| at(directory, "resolve storage target", error))?;
    // Validate the backing volume before creating any missing directories.
    for ancestor in absolute.ancestors() {
        match ancestor.canonicalize() {
            Ok(existing) => {
                if !existing.is_dir() {
                    return Err(at(
                        ancestor,
                        "validate storage target",
                        io::Error::new(io::ErrorKind::InvalidInput, "expected a directory"),
                    ));
                }
                let volume = platform::volume(&existing)
                    .map_err(|error| at(ancestor, "inspect storage volume", error))?;
                check_free(ancestor, volume.free)?;
                break;
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && ancestor.parent().is_some() => {}
            Err(error) => return Err(at(ancestor, "resolve storage target", error)),
        }
    }
    std::fs::create_dir_all(&absolute)
        .map_err(|error| at(&absolute, "create benchmark directory", error))?;
    let real_directory = absolute
        .canonicalize()
        .map_err(|error| at(&absolute, "resolve benchmark directory", error))?;
    let volume = platform::volume(&real_directory)
        .map_err(|error| at(&absolute, "inspect benchmark volume", error))?;
    check_free(&absolute, volume.free)?;
    Ok((real_directory, volume))
}

fn check_free(directory: &Path, free: u64) -> io::Result<()> {
    if free < MIN_FREE {
        return Err(at(
            directory,
            "check free space",
            io::Error::other("at least 512 MiB of caller-available space is required"),
        ));
    }
    Ok(())
}

fn temporary_path(directory: &Path) -> PathBuf {
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    directory.join(format!(
        ".rustbench-storage-{}-{tick}.tmp",
        std::process::id()
    ))
}

struct Volume {
    free: u64,
    filesystem: String,
    kind: &'static str,
    sector: u32,
    bus: &'static str,
    seek_penalty: &'static str,
}

#[derive(Clone, Copy)]
enum Workload {
    SequentialRead,
    SequentialWrite,
    RandomRead,
    RandomWrite,
    Mixed,
}

impl Workload {
    const ALL: [Self; 5] = [
        Self::SequentialRead,
        Self::SequentialWrite,
        Self::RandomRead,
        Self::RandomWrite,
        Self::Mixed,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::SequentialRead => "Sequential read 256 KiB",
            Self::SequentialWrite => "Sequential write 256 KiB",
            Self::RandomRead => "Random read 4 KiB",
            Self::RandomWrite => "Random write 4 KiB",
            Self::Mixed => "Mixed random R/W 4 KiB",
        }
    }

    fn block(self) -> usize {
        match self {
            Self::SequentialRead | Self::SequentialWrite => BLOCK,
            _ => RANDOM,
        }
    }

    fn max_bytes(self) -> usize {
        match self {
            Self::SequentialRead => FILE_BYTES,
            Self::SequentialWrite => 8 * MIB,
            Self::RandomRead | Self::RandomWrite | Self::Mixed => 2 * MIB,
        }
    }

    fn write(self, operations: usize) -> bool {
        match self {
            Self::SequentialWrite | Self::RandomWrite => true,
            Self::Mixed => operations % 2 == 1,
            _ => false,
        }
    }
}

pub(crate) fn check_integrity(directory: &Path) -> io::Result<()> {
    use super::full::sha256::digest;

    cancellation::check()?;
    let (directory, _) = prepare(directory)?;
    let mut file = platform::temporary(&temporary_path(&directory), false)?;
    let mut block = [0_u8; RANDOM];
    let mut seed = 0xfe13_a9bd_7426_c71a;
    let mut expected = Vec::with_capacity(256);
    for _ in 0..256 {
        cancellation::check()?;
        for bytes in block.as_chunks_mut::<8>().0 {
            seed = random(seed);
            *bytes = seed.to_le_bytes();
        }
        expected.push(digest(&block));
        file.write_all(&block)?;
    }
    file.sync_all()?;
    file.rewind()?;
    for (index, checksum) in expected.into_iter().enumerate() {
        cancellation::check()?;
        file.read_exact(&mut block)?;
        if digest(&block) != checksum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("SHA-256 mismatch in temporary file at block {index}"),
            ));
        }
    }
    Ok(())
}

pub fn run(
    directory: &Path,
    direct: bool,
    options: &CpuOptions,
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(Metric),
) -> io::Result<()> {
    cancellation::check()?;
    let (directory, volume) = prepare(directory)?;
    if direct && (volume.sector == 0 || !RANDOM.is_multiple_of(volume.sector as usize)) {
        return Err(at(
            &directory,
            "check direct I/O alignment",
            io::Error::new(
                io::ErrorKind::Unsupported,
                "The volume sector size is incompatible with direct 4 KiB I/O",
            ),
        ));
    }
    let path = temporary_path(&directory);
    // Exclusive create is also the write-permission check; no data is written before it succeeds.
    let mut file = platform::temporary(&path, direct)
        .map_err(|error| at(&path, "create temporary benchmark file", error))?;
    let label = if direct {
        "direct+write-through"
    } else {
        "cached"
    };
    writeln!(
        output,
        "Storage: {} volume, {}, {} B logical sectors, {:.2} GiB available",
        volume.kind,
        volume.filesystem,
        volume.sector,
        volume.free as f64 / (1024.0 * 1024.0 * 1024.0)
    )?;
    writeln!(
        output,
        "I/O mode: {label}; QD1 synchronous. Cached results include the Windows file cache. Direct bypasses the file cache; device caches may still contribute."
    )?;
    writeln!(
        output,
        "Storage bus: {}; reported seek penalty: {}",
        volume.bus, volume.seek_penalty
    )?;
    writeln!(output, "32 MiB temporary file; sample duration and byte ceilings apply; seek time included in random operations")?;
    let mut buffer = vec![0_u8; BLOCK + ALIGNMENT];
    let pad = (ALIGNMENT - (buffer.as_ptr() as usize % ALIGNMENT)) % ALIGNMENT;
    let buffer = &mut buffer[pad..pad + BLOCK];
    let mut seed = 0xfe13_a9bd_7426_c71a;
    for data in buffer.as_chunks_mut::<8>().0 {
        seed = random(seed);
        *data = seed.to_le_bytes();
    }
    let verify = buffer.to_vec();
    for index in 0..FILE_BYTES / BLOCK {
        cancellation::check()?;
        // Change each block's first byte so prefill validation detects a misdirected read.
        buffer[0] = verify[0] ^ index as u8;
        file.write_all(buffer)
            .map_err(|error| at(&path, "initialize temporary file", error))?;
    }
    file.sync_all()
        .map_err(|error| at(&path, "flush file initialization", error))?;
    for index in [0, FILE_BYTES / BLOCK - 1] {
        cancellation::check()?;
        file.seek(SeekFrom::Start((index * BLOCK) as u64))
            .map_err(|error| at(&path, "seek to verification block", error))?;
        file.read_exact(buffer)
            .map_err(|error| at(&path, "read verification block", error))?;
        if buffer[0] != verify[0] ^ index as u8 || buffer[1..] != verify[1..] {
            return Err(at(
                &path,
                "verify initialization",
                io::Error::other("unexpected block contents"),
            ));
        }
    }
    let mut write_buffer = vec![0_u8; BLOCK + ALIGNMENT];
    let pad = (ALIGNMENT - (write_buffer.as_ptr() as usize % ALIGNMENT)) % ALIGNMENT;
    let write_buffer = &mut write_buffer[pad..pad + BLOCK];
    write_buffer.copy_from_slice(&verify);
    for workload in Workload::ALL {
        let name = format!("Storage {} [{label}; QD1]", workload.label());
        let read_passes = if direct { 8 } else { 1 };
        measure(
            &name,
            workload.block(),
            options,
            output,
            progress,
            metric,
            |duration, index| {
                sample(
                    &mut file,
                    buffer,
                    write_buffer,
                    workload,
                    duration,
                    index,
                    read_passes,
                )
                .map_err(|error| {
                    at(
                        &path,
                        &format!("{name} sample {index} (0 is warm-up)"),
                        error,
                    )
                })
            },
        )?;
    }
    #[cfg(windows)]
    {
        let mut queue = queue::Queue::open(&file, direct, &verify[..RANDOM])
            .map_err(|error| at(&path, "open overlapped benchmark handle", error))?;
        for (operation, write) in [("read", false), ("write", true)] {
            let name = format!("Storage Random {operation} 4 KiB [{label}; QD8 bursts]");
            measure(
                &name,
                RANDOM,
                options,
                output,
                progress,
                metric,
                |duration, index| {
                    queue.sample(write, duration, index).map_err(|error| {
                        at(
                            &path,
                            &format!("{name} sample {index} (0 is warm-up)"),
                            error,
                        )
                    })
                },
            )?;
        }
    }
    Ok(())
}

fn measure(
    name: &str,
    block: usize,
    options: &CpuOptions,
    output: &mut dyn Write,
    progress: &mut dyn FnMut(&str, usize),
    metric: &mut dyn FnMut(Metric),
    mut sample: impl FnMut(Duration, usize) -> io::Result<Sample>,
) -> io::Result<()> {
    progress(name, 0);
    sample(WARMUP, 0)?;
    let mut rates: [Vec<f64>; 7] = Default::default();
    for index in 1..=options.samples {
        progress(name, index);
        let result = sample(options.duration, index)?;
        let iops = result.latencies.len() as f64 / result.elapsed.as_secs_f64();
        rates[0].push(iops * block as f64 / 1e6);
        rates[1].push(iops);
        rates[6].push(result.elapsed.as_secs_f64() * 1e3);
        for (series, value) in rates[2..6].iter_mut().zip(result.latency_stats()) {
            series.push(value);
        }
    }
    for ((suffix, unit), samples) in [
        ("", "MB/s"),
        ("", "IOPS"),
        (" mean latency", "ns/op"),
        (" p50 latency", "ns/op"),
        (" p95 latency", "ns/op"),
        (" p99 latency", "ns/op"),
        (" measured sample time", "ms"),
    ]
    .into_iter()
    .zip(rates)
    {
        cancellation::check()?;
        let name = format!("{name}{suffix}");
        let stats = Summary::from_samples(&mut samples.clone()).expect("validated samples");
        writeln!(
            output,
            "{name} | {unit} | median {:.3}, min {:.3}, max {:.3}, std dev {:.3}",
            stats.median, stats.min, stats.max, stats.std_dev
        )?;
        metric(Metric {
            name: name.clone(),
            unit: unit.into(),
            samples,
            adapter: None,
        });
    }
    Ok(())
}

fn random(mut state: u64) -> u64 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^ (state << 17)
}

struct Sample {
    elapsed: Duration,
    latencies: Vec<f64>,
}

impl Sample {
    fn latency_stats(mut self) -> [f64; 4] {
        let count = self.latencies.len();
        let mean = self.latencies.iter().sum::<f64>() / count as f64;
        self.latencies.sort_unstable_by(f64::total_cmp);
        let percentile = |percent: usize| self.latencies[(percent * count).div_ceil(100) - 1];
        [mean, percentile(50), percentile(95), percentile(99)]
    }
}

fn sample(
    file: &mut File,
    read_buffer: &mut [u8],
    write_buffer: &[u8],
    workload: Workload,
    duration: Duration,
    sample: usize,
    read_passes: usize,
) -> io::Result<Sample> {
    cancellation::check()?;
    let block = workload.block();
    let max = workload.max_bytes() / block
        * if matches!(workload, Workload::SequentialRead) {
            read_passes
        } else {
            1
        };
    let mut latencies = Vec::with_capacity(max);
    let mut seed = 0x9bcb_14fc_6429_978d ^ sample as u64;
    let mut offset = if matches!(workload, Workload::SequentialWrite) {
        (sample % 4) * workload.max_bytes()
    } else {
        0
    };
    if block == BLOCK {
        file.seek(SeekFrom::Start(offset as u64))?;
    }
    let mut last_write = None;
    let start = Instant::now();
    for count in 0..max {
        cancellation::check()?;
        let operation = Instant::now();
        if block == RANDOM {
            seed = random(seed);
            offset = seed as usize % (FILE_BYTES / block) * block;
            file.seek(SeekFrom::Start(offset as u64))?;
        } else if count > 0 && count.is_multiple_of(FILE_BYTES / block) {
            offset = 0;
            file.seek(SeekFrom::Start(0))?;
        }
        if workload.write(count) {
            file.write_all(black_box(&write_buffer[..block]))?;
            last_write = Some(offset);
        } else {
            file.read_exact(&mut read_buffer[..block])?;
            black_box(&read_buffer[..block]);
        }
        let finished = Instant::now();
        latencies.push((finished - operation).as_secs_f64() * 1e9);
        let elapsed = finished - start;
        cancellation::check()?;
        if count + 1 == max || elapsed >= duration {
            if let Some(offset) = last_write {
                file.seek(SeekFrom::Start(offset as u64))?;
                file.read_exact(&mut read_buffer[..block])?;
                if read_buffer[..block] != write_buffer[..block] {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "temporary file write verification failed",
                    ));
                }
            }
            return Ok(Sample { elapsed, latencies });
        }
        offset += block;
    }
    unreachable!("every workload has a nonzero request budget")
}

#[cfg(windows)]
mod platform {
    use super::{File, PathBuf, Volume};
    use std::{
        fs::OpenOptions,
        io,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::AsRawHandle,
        },
        path::Path,
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumePathNameW(path: *const u16, root: *mut u16, capacity: u32) -> i32;
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn GetLogicalDrives() -> u32;
        fn GetVolumeNameForVolumeMountPointW(
            root: *const u16,
            volume: *mut u16,
            capacity: u32,
        ) -> i32;
        fn DeviceIoControl(
            handle: *mut std::ffi::c_void,
            code: u32,
            input: *const u32,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
            received: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
        fn GetDiskFreeSpaceExW(
            root: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
        fn GetDiskFreeSpaceW(
            root: *const u16,
            spc: *mut u32,
            sector: *mut u32,
            free: *mut u32,
            total: *mut u32,
        ) -> i32;
        fn GetVolumeInformationW(
            root: *const u16,
            name: *mut u16,
            name_len: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            fs: *mut u16,
            fs_len: u32,
        ) -> i32;
    }

    pub fn drives() -> Vec<PathBuf> {
        let bits = unsafe { GetLogicalDrives() };
        (0..26)
            .filter(|index| bits & (1 << index) != 0)
            .filter_map(|index| {
                let letter = b'A' + index as u8;
                let root = [u16::from(letter), 58, 92, 0];
                matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3)
                    .then(|| PathBuf::from(format!("{}:/", char::from(letter))))
            })
            .collect()
    }

    pub fn volume(path: &Path) -> io::Result<Volume> {
        let input: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = vec![0_u16; 32_768];
        if unsafe { GetVolumePathNameW(input.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let kind = match unsafe { GetDriveTypeW(root.as_ptr()) } {
            2 => "removable",
            3 => "fixed",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Select a local fixed or removable writable volume",
                ))
            }
        };
        let (mut free, mut sector) = (0, 0);

        if unsafe {
            GetDiskFreeSpaceExW(
                input.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (mut spc, mut clusters_free, mut clusters_total) = (0, 0, 0);
        if unsafe {
            GetDiskFreeSpaceW(
                root.as_ptr(),
                &mut spc,
                &mut sector,
                &mut clusters_free,
                &mut clusters_total,
            )
        } == 0
        {
            sector = 0;
        }
        let mut fs = [0_u16; 32];
        let filesystem = if unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        } != 0
        {
            String::from_utf16_lossy(
                &fs[..fs.iter().position(|&word| word == 0).unwrap_or(fs.len())],
            )
        } else {
            "N/A".into()
        };
        let (bus, seek_penalty) = describe(&root).unwrap_or(("N/A", "N/A"));
        Ok(Volume {
            free,
            kind,
            filesystem,
            sector,
            bus,
            seek_penalty,
        })
    }

    fn open_volume(root: &[u16]) -> io::Result<File> {
        let mut volume = [0_u16; 64];
        // SAFETY: NUL-terminated root and writable capacity of 64 UTF-16 units.
        if unsafe {
            GetVolumeNameForVolumeMountPointW(
                root.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let end = volume
            .iter()
            .position(|&word| word == 0)
            .ok_or(io::ErrorKind::InvalidData)?;
        let name = std::ffi::OsString::from_wide(
            volume[..end]
                .strip_suffix(&[92])
                .ok_or(io::ErrorKind::InvalidData)?,
        );
        OpenOptions::new().access_mode(0).share_mode(7).open(name)
    }

    fn physical_disk(path: &Path) -> io::Result<File> {
        let input: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = vec![0_u16; 32_768];
        // SAFETY: Inputs and output buffers are valid for the duration of the call.
        if unsafe { GetVolumePathNameW(input.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let volume = open_volume(&root)?;
        // VOLUME_DISK_EXTENTS with one x64 DISK_EXTENT. Refuse ambiguous volumes.
        let mut extents = [0_u64; 4];
        let mut received = 0;
        // SAFETY: This synchronous request has no input and can write 32 bytes.
        if unsafe {
            DeviceIoControl(
                volume.as_raw_handle(),
                0x0056_0000,
                std::ptr::null(),
                0,
                extents.as_mut_ptr().cast(),
                32,
                &mut received,
                std::ptr::null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(234) {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "volume spans multiple extents",
                ))
            } else {
                Err(error)
            };
        }
        if received != 32 || extents[0] as u32 != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "volume mapping is not a single extent",
            ));
        }
        let disk = extents[1] as u32;
        // Zero access and property query only; no raw reads, writes or protocol passthrough.
        OpenOptions::new()
            .access_mode(0)
            .share_mode(7)
            .open(format!(r"\\.\PhysicalDrive{disk}"))
    }

    pub(super) fn storage_temperature(path: &Path) -> io::Result<Vec<u8>> {
        let disk = physical_disk(path)?;
        let query = [52_u32, 0, 0]; // StorageDeviceTemperatureProperty, standard query.
        let mut output = [0_u8; 280];
        let mut received = 0;
        // SAFETY: Three initialized words are supplied as the property query.
        // The synchronous output request is bounded by the local byte array.
        if unsafe {
            DeviceIoControl(
                disk.as_raw_handle(),
                0x002d_1400,
                query.as_ptr(),
                12,
                output.as_mut_ptr(),
                output.len() as u32,
                &mut received,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(health_error(io::Error::last_os_error()));
        }
        Ok(output
            .get(..received as usize)
            .ok_or(io::ErrorKind::InvalidData)?
            .to_vec())
    }

    pub(super) fn smart_prediction(path: &Path) -> io::Result<bool> {
        let disk = physical_disk(path)?;
        let mut response = [0_u32; 129];
        let mut actual = 0;
        // SAFETY: Synchronous SMART prediction query with a writable 516-byte
        // STORAGE_PREDICT_FAILURE output buffer and no input data.
        if unsafe {
            DeviceIoControl(
                disk.as_raw_handle(),
                0x002d_1100,
                std::ptr::null(),
                0,
                response.as_mut_ptr().cast(),
                516,
                &mut actual,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(health_error(io::Error::last_os_error()));
        }
        if actual != 516 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(response[0] != 0)
    }

    fn health_error(error: io::Error) -> io::Error {
        if matches!(error.raw_os_error(), Some(1 | 50 | 87)) {
            io::Error::new(io::ErrorKind::Unsupported, error)
        } else {
            error
        }
    }

    pub(super) fn nvme_health(path: &Path) -> io::Result<Vec<u8>> {
        let disk = physical_disk(path)?;
        let mut buffer = [0_u32; 140];
        buffer[..8].copy_from_slice(&[50, 0, 3, 2, 2, 0, 40, 512]);
        let length = std::mem::size_of_val(&buffer) as u32;
        let pointer = buffer.as_mut_ptr();
        let mut received = 0;
        // SAFETY: METHOD_BUFFERED supports the same input/output buffer. Both lengths
        // describe this aligned allocation. No pointer is retained after completion.
        if unsafe {
            DeviceIoControl(
                disk.as_raw_handle(),
                0x002d_1400,
                pointer,
                length,
                pointer.cast(),
                length,
                &mut received,
                std::ptr::null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return if matches!(error.raw_os_error(), Some(1 | 50 | 87)) {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("NVMe health property unavailable ({error})"),
                ))
            } else {
                Err(error)
            };
        }
        if received > length {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes: Vec<u8> = buffer.into_iter().flat_map(u32::to_le_bytes).collect();
        bytes.truncate(received as usize);
        Ok(bytes)
    }

    fn describe(root: &[u16]) -> Option<(&'static str, &'static str)> {
        let handle = open_volume(root).ok()?;
        let query = |property| {
            let input = [property, 0, 0];
            let mut output = [0_u8; 1024];
            let mut received = 0;
            let result = unsafe {
                DeviceIoControl(
                    handle.as_raw_handle(),
                    0x002d_1400,
                    input.as_ptr(),
                    12,
                    output.as_mut_ptr(),
                    output.len() as u32,
                    &mut received,
                    std::ptr::null_mut(),
                )
            };
            (result != 0 && received as usize <= output.len()).then_some((output, received))
        };
        let bus = query(0)
            .filter(|(_, size)| *size >= 32)
            .map_or("N/A", |(data, _)| {
                match u32::from_le_bytes(data[28..32].try_into().unwrap()) {
                    1 => "SCSI",
                    3 => "ATA",
                    7 => "USB",
                    8 => "RAID",
                    10 => "SAS",
                    11 => "SATA",
                    14 => "Virtual",
                    16 => "Storage Spaces",
                    17 => "NVMe",
                    _ => "N/A",
                }
            });
        let seek_penalty = query(7)
            .filter(|(_, size)| *size >= 9)
            .map_or("N/A", |(data, _)| if data[8] != 0 { "yes" } else { "no" });
        Some((bus, seek_penalty))
    }

    pub fn temporary(path: &Path, direct: bool) -> io::Result<File> {
        // DELETE access plus FILE_FLAG_DELETE_ON_CLOSE makes the kernel own cleanup
        // after normal exit, cancellation, errors and process termination.
        let flags = 0x0400_0000 | if direct { 0xa000_0000 } else { 0 };
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(7)
            .access_mode(0xc001_0000)
            .custom_flags(flags)
            .open(path)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{File, PathBuf, Volume};
    use std::{io, path::Path};
    pub fn volume(_: &Path) -> io::Result<Volume> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Storage benchmarks require Windows",
        ))
    }
    pub fn temporary(_: &Path, _: bool) -> io::Result<File> {
        unreachable!()
    }
    pub fn drives() -> Vec<PathBuf> {
        Vec::new()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn storage_latency_percentiles_use_nearest_rank_per_sample() {
        let sample = Sample {
            elapsed: Duration::from_secs(1),
            latencies: (1..=100).rev().map(f64::from).collect(),
        };
        assert_eq!(sample.latency_stats(), [50.5, 50.0, 95.0, 99.0]);
    }

    #[test]
    fn temporary_storage_leaves_existing_files_untouched_and_deletes_on_close() {
        let tag = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rustbench-storage-test-{tag}"));
        std::fs::create_dir(&dir).unwrap();
        let sentinel = dir.join("existing.txt");
        std::fs::write(&sentinel, b"preserve").unwrap();
        let mut file = platform::temporary(&temporary_path(&dir), false).unwrap();
        file.write_all(b"benchmark data").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserve");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_file(sentinel).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn missing_benchmark_directory_is_created_with_validated_volume() {
        let tag = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = std::env::temp_dir().join(format!("rustbench-prepare-{tag}"));
        let directory = parent.join("volume-target");
        let (actual, volume) = prepare(&directory).unwrap();
        assert!(actual.is_dir());
        assert!(volume.free >= MIN_FREE);
        std::fs::remove_dir(actual).unwrap();
        std::fs::remove_dir(parent).unwrap();
    }
}
