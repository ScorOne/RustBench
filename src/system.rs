use crate::benchmarks::full::hardware::Hardware;

#[derive(Clone, Copy)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

impl Memory {
    pub fn used_percent(self) -> f64 {
        100.0 * self.total.saturating_sub(self.available) as f64 / self.total as f64
    }
}

#[derive(Default)]
pub struct Topology {
    pub cores: usize,
    pub packages: usize,
    pub cache_bytes: [u64; 8],
    pub smt_cores: usize,
    pub efficiency_classes: std::collections::BTreeMap<u8, usize>,
    pub processor_groups: usize,
    pub numa_nodes: usize,
    #[cfg(all(windows, target_pointer_width = "64"))]
    group_zero_cores: Vec<u64>,
}

pub fn information() -> Vec<String> {
    let cpu = Hardware::detect();
    let hardware = topology();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let mut lines = vec![
        format!("OS: {}", os()),
        format!("CPU: {}", cpu.model),
        format!("Logical processors available to this process: {threads}"),
        format!(
            "Physical cores / packages: {}",
            hardware.as_ref().map_or_else(
                || "N/A".into(),
                |value| format!("{} / {}", value.cores, value.packages)
            )
        ),
        format!("Instruction features: {}", cpu.features.join(", ")),
    ];
    if let Some(topology) = &hardware {
        lines.push(format!(
            "SMT-enabled cores / active processor groups / NUMA nodes: {} / {} / {}",
            topology.smt_cores, topology.processor_groups, topology.numa_nodes,
        ));
        let classes = topology
            .efficiency_classes
            .iter()
            .map(|(class, count)| format!("class {class}: {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Windows core efficiency classes: {classes}"));
    }
    for (index, cache) in cpu.caches.into_iter().enumerate() {
        let level = index + 1;
        if let Some(cache) = cache {
            lines.push(format!(
                "L{level} data/unified cache: {} KiB per reported instance, {} B line",
                cache.bytes / 1024,
                cache.line
            ));
        }
    }
    if let Some(memory) = memory() {
        lines.push(format!(
            "Physical RAM: {:.2} GiB total, {:.2} GiB available ({:.1}% used)",
            memory.total as f64 / (1_u64 << 30) as f64,
            memory.available as f64 / (1_u64 << 30) as f64,
            memory.used_percent()
        ));
    } else {
        lines.push("Total / available RAM: N/A".into());
    }
    let modules = modules();
    if modules.is_empty() {
        lines
            .push("Installed memory modules, memory type and configured transfer rate: N/A".into());
    } else {
        lines.extend(modules);
    }
    lines.push(
        "Memory channels: N/A (firmware slot labels do not establish active channels)".into(),
    );
    lines
}

#[cfg(windows)]
mod windows {
    use super::{Memory, Topology};
    use std::{ffi::c_void, mem::size_of};

    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        total: u64,
        available: u64,
        other: [u64; 5],
    }

    #[repr(C)]
    struct Version {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        size: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged_pool: usize,
        quota_paged_pool: usize,
        quota_peak_nonpaged_pool: usize,
        quota_nonpaged_pool: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
        fn GetLogicalProcessorInformationEx(
            kind: u32,
            buffer: *mut c_void,
            length: *mut u32,
        ) -> i32;
        fn GetSystemFirmwareTable(provider: u32, table: u32, buffer: *mut c_void, size: u32)
            -> u32;
        fn GetSystemTimes(idle: *mut [u32; 2], kernel: *mut [u32; 2], user: *mut [u32; 2]) -> i32;
        fn GetActiveProcessorCount(group: u16) -> u32;
        fn GetCurrentProcess() -> *mut c_void;
        fn GetCurrentThread() -> *mut c_void;
        fn GetThreadTimes(
            thread: *mut c_void,
            created: *mut [u32; 2],
            exited: *mut [u32; 2],
            kernel: *mut [u32; 2],
            user: *mut [u32; 2],
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(version: *mut Version) -> i32;
    }

    #[link(name = "powrprof", kind = "raw-dylib")]
    extern "system" {
        fn CallNtPowerInformation(
            level: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
        ) -> i32;
    }

    #[repr(C)]
    struct PdhValue {
        status: u32,
        value: f64,
    }

    #[link(name = "pdh", kind = "raw-dylib")]
    extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut isize) -> u32;
        fn PdhAddEnglishCounterW(
            query: isize,
            path: *const u16,
            user: usize,
            counter: *mut isize,
        ) -> u32;
        fn PdhCollectQueryData(query: isize) -> u32;
        fn PdhGetFormattedCounterValue(
            counter: isize,
            format: u32,
            kind: *mut u32,
            value: *mut PdhValue,
        ) -> u32;
        fn PdhCloseQuery(query: isize) -> u32;
    }

    pub struct PerCpu {
        query: isize,
        counters: Vec<(u32, isize)>,
        #[cfg(target_pointer_width = "64")]
        cores: Vec<u64>,
    }

    impl PerCpu {
        pub fn open() -> Option<Self> {
            let count = unsafe { GetActiveProcessorCount(0) };
            if count == 0 || count != unsafe { GetActiveProcessorCount(u16::MAX) } {
                return None;
            }
            let mut query = 0;
            if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
                return None;
            }
            let mut result = Self {
                query,
                counters: Vec::new(),
                #[cfg(target_pointer_width = "64")]
                cores: topology()
                    .map(|value| value.group_zero_cores)
                    .unwrap_or_default(),
            };
            for core in 0..count.min(64) {
                let path: Vec<u16> = format!(r"\Processor Information(0,{core})\% Processor Time")
                    .encode_utf16()
                    .chain([0])
                    .collect();
                let mut counter = 0;
                if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } == 0 {
                    result.counters.push((core, counter));
                }
            }
            (!result.counters.is_empty()).then_some(result)
        }

        pub fn sample(&self) -> Vec<String> {
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return Vec::new();
            }
            let samples: Vec<_> = self
                .counters
                .iter()
                .map(|(name, counter)| {
                    let mut value = PdhValue {
                        status: 0,
                        value: 0.0,
                    };
                    let status = unsafe {
                        PdhGetFormattedCounterValue(
                            *counter,
                            0x200,
                            std::ptr::null_mut(),
                            &mut value,
                        )
                    };
                    (
                        *name,
                        (status == 0 && value.status <= 1 && value.value.is_finite())
                            .then_some(value.value),
                    )
                })
                .collect();
            let display = |name, value: Option<f64>| {
                value.map_or_else(
                    || format!("{name}: N/A"),
                    |value| format!("{name}: {value:.0}%"),
                )
            };
            let mut lines = vec!["Logical processors".into()];
            let logical: Vec<_> = samples
                .iter()
                .map(|&(name, value)| display(name, value))
                .collect();
            lines.extend(logical.chunks(4).map(|values| values.join("  ")));
            #[cfg(target_pointer_width = "64")]
            if !self.cores.is_empty() {
                let physical: Vec<_> = self
                    .cores
                    .iter()
                    .enumerate()
                    .map(|(index, &mask)| {
                        let mut sum = 0.0;
                        let mut count = 0;
                        for &(logical, value) in &samples {
                            if let Some(value) = value.filter(|_| mask & (1_u64 << logical) != 0) {
                                sum += value;
                                count += 1;
                            }
                        }
                        let value = (count == mask.count_ones() && count != 0)
                            .then(|| sum / f64::from(count));
                        display(index as u32, value)
                    })
                    .collect();
                lines.push("Physical cores (mean of logical processors)".into());
                lines.extend(physical.chunks(4).map(|values| values.join("  ")));
            }
            lines
        }
    }

    impl Drop for PerCpu {
        fn drop(&mut self) {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }

    pub fn memory() -> Option<Memory> {
        let mut status = MemoryStatus {
            length: size_of::<MemoryStatus>() as u32,
            load: 0,
            total: 0,
            available: 0,
            other: [0; 5],
        };
        (unsafe { GlobalMemoryStatusEx(&mut status) } != 0 && status.total > 0).then_some(Memory {
            total: status.total,
            available: status.available,
        })
    }

    pub fn process_working_set() -> Option<usize> {
        let size = size_of::<ProcessMemoryCounters>() as u32;
        let mut counters = ProcessMemoryCounters {
            size,
            ..Default::default()
        };
        // SAFETY: The writable buffer matches PROCESS_MEMORY_COUNTERS. The
        // current-process pseudo-handle is borrowed and requires no close.
        let status = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        (status != 0).then_some(counters.working_set)
    }

    pub fn thread_cpu_ms() -> Option<f64> {
        let (mut created, mut exited, mut kernel, mut user) = ([0; 2], [0; 2], [0; 2], [0; 2]);
        // SAFETY: Each output matches FILETIME and is valid for the duration
        // of the call. The current thread pseudo-handle is borrowed.
        let status = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        let ticks = |[low, high]: [u32; 2]| u64::from(low) | (u64::from(high) << 32);
        (status != 0).then(|| (ticks(kernel) as f64 + ticks(user) as f64) / 10_000.0)
    }

    pub fn os() -> String {
        let mut info = Version {
            size: size_of::<Version>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            service_pack: [0; 128],
        };
        if unsafe { RtlGetVersion(&mut info) } != 0 {
            return "Windows (build N/A)".into();
        }
        format!(
            "Windows NT {}.{} build {} ({})",
            info.major,
            info.minor,
            info.build,
            std::env::consts::ARCH
        )
    }

    pub fn topology() -> Option<Topology> {
        const ALL: u32 = 0xffff;
        let mut length = 0;
        unsafe { GetLogicalProcessorInformationEx(ALL, std::ptr::null_mut(), &mut length) };
        if !(8..=1_048_576).contains(&length) {
            return None;
        }
        let mut buffer = vec![0_u64; (length as usize).div_ceil(8)];
        if unsafe { GetLogicalProcessorInformationEx(ALL, buffer.as_mut_ptr().cast(), &mut length) }
            == 0
            || length as usize > buffer.len() * 8
        {
            return None;
        }
        // The aligned allocation above covers the length reported by Win32.
        let records =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), length as usize) };
        decode_topology(records)
    }

    fn decode_topology(mut records: &[u8]) -> Option<Topology> {
        let mut result = Topology::default();
        let mut numa_nodes = std::collections::BTreeSet::new();
        while !records.is_empty() {
            let kind = dword(records, 0)?;
            let length = dword(records, 4)? as usize;
            if length < 8 {
                return None;
            }
            let (record, rest) = records.split_at_checked(length)?;
            match kind {
                0 => {
                    result.cores += 1;
                    result.smt_cores += usize::from(record.get(8)? & 1 != 0);
                    *result
                        .efficiency_classes
                        .entry(*record.get(9)?)
                        .or_default() += 1;
                    // A 64-bit PROCESSOR_RELATIONSHIP starts its GROUP_AFFINITY array at
                    // byte 32 including the header. The monitor only samples group zero.
                    #[cfg(target_pointer_width = "64")]
                    if let Some(affinity) = record.get(32..48) {
                        let groups = u16::from_le_bytes(record[30..32].try_into().unwrap());
                        let group = u16::from_le_bytes(affinity[8..10].try_into().unwrap());
                        if groups == 1 && group == 0 {
                            result
                                .group_zero_cores
                                .push(u64::from_le_bytes(affinity[..8].try_into().unwrap()));
                        }
                    }
                }
                3 => result.packages += 1,
                1 | 6 => {
                    numa_nodes.insert(dword(record, 8)?);
                }
                4 => {
                    result.processor_groups =
                        usize::from(u16::from_le_bytes(record.get(10..12)?.try_into().ok()?));
                }
                2 => {
                    // CACHE_RELATIONSHIP follows the 8-byte record header.
                    let level = usize::from(*record.get(8)?);
                    let size = dword(record, 12)?;
                    let kind = dword(record, 16)?;
                    if matches!(kind, 0 | 2) && (1..=8).contains(&level) {
                        result.cache_bytes[level - 1] += u64::from(size);
                    }
                }
                _ => {}
            }
            records = rest;
        }
        result.numa_nodes = numa_nodes.len();
        (result.cores > 0 && result.packages > 0).then_some(result)
    }

    #[cfg(test)]
    #[test]
    fn topology_keeps_os_classes_and_deduplicates_numa_records() {
        let record = |kind: u32, payload: [u8; 4]| {
            [kind.to_le_bytes(), 12_u32.to_le_bytes(), payload].concat()
        };
        let data = [
            record(0, [1, 0, 0, 0]),
            record(0, [0, 2, 0, 0]),
            record(3, [0; 4]),
            record(1, [5, 0, 0, 0]),
            record(6, [5, 0, 0, 0]),
            record(4, [2, 0, 1, 0]),
        ]
        .concat();
        let topology = decode_topology(&data).unwrap();
        assert_eq!((topology.cores, topology.smt_cores), (2, 1));
        assert_eq!(
            topology
                .efficiency_classes
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!((topology.processor_groups, topology.numa_nodes), (1, 1));
        assert!(decode_topology(&data[..data.len() - 1]).is_none());
    }

    fn dword(data: &[u8], offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            data.get(offset..offset + 4)?.try_into().ok()?,
        ))
    }

    pub fn cpu_times() -> Option<(u64, u64)> {
        // GetSystemTimes only covers the calling group's CPUs above 64 logical processors.
        if unsafe { GetActiveProcessorCount(u16::MAX) } > 64 {
            return None;
        }
        let (mut idle, mut kernel, mut user) = ([0; 2], [0; 2], [0; 2]);
        let raw = |[lo, hi]: [u32; 2]| u64::from(lo) | (u64::from(hi) << 32);
        (unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0)
            .then(|| (raw(idle), raw(kernel) + raw(user)))
    }

    pub fn frequency() -> Option<u32> {
        let count = unsafe { GetActiveProcessorCount(u16::MAX) };
        if !(1..=64).contains(&count) {
            return None;
        }
        let mut output = vec![[0_u32; 6]; count as usize];
        let length = count * 24;
        if unsafe {
            CallNtPowerInformation(11, std::ptr::null(), 0, output.as_mut_ptr().cast(), length)
        } != 0
        {
            return None;
        }
        let mut values = output
            .iter()
            .map(|record| record[2])
            .filter(|&value| value != 0)
            .peekable();
        values.peek()?;
        Some(values.sum::<u32>() / output.iter().filter(|record| record[2] != 0).count() as u32)
    }

    pub fn modules() -> Vec<String> {
        const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
        if !(8..=1_048_576).contains(&size) {
            return Vec::new();
        }
        let mut buffer = vec![0_u8; size as usize];
        if unsafe { GetSystemFirmwareTable(RSMB, 0, buffer.as_mut_ptr().cast(), size) } != size {
            return Vec::new();
        }
        let Some(length) = dword(&buffer, 4) else {
            return Vec::new();
        };
        let length = length as usize;
        super::decode_modules(
            buffer.get(8..8 + length).unwrap_or_default(),
            (buffer[1], buffer[2]) >= (3, 1),
        )
    }
}

#[cfg(windows)]
pub use windows::{
    cpu_times, frequency, memory, modules, os, process_working_set, thread_cpu_ms, topology, PerCpu,
};

#[cfg(not(windows))]
pub fn thread_cpu_ms() -> Option<f64> {
    None
}

#[cfg(not(windows))]
pub struct PerCpu;
#[cfg(not(windows))]
impl PerCpu {
    pub fn open() -> Option<Self> {
        None
    }
    pub fn sample(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(not(windows))]
pub fn process_working_set() -> Option<usize> {
    None
}

#[cfg(not(windows))]
pub fn memory() -> Option<Memory> {
    None
}
#[cfg(not(windows))]
pub fn topology() -> Option<Topology> {
    None
}
#[cfg(not(windows))]
pub fn cpu_times() -> Option<(u64, u64)> {
    None
}
#[cfg(not(windows))]
pub fn frequency() -> Option<u32> {
    None
}
#[cfg(not(windows))]
fn modules() -> Vec<String> {
    Vec::new()
}
#[cfg(not(windows))]
fn os() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(windows)]
fn decode_modules(mut table: &[u8], mt_per_second: bool) -> Vec<String> {
    let mut modules = Vec::new();
    while table.len() >= 4 && modules.len() < 128 {
        let length = usize::from(table[1]);
        if length < 4 || length >= table.len() || table[0] == 127 {
            break;
        }
        let (record, tail) = table.split_at(length);
        let Some(end) = tail.windows(2).position(|pair| pair == [0, 0]) else {
            break;
        };
        table = &tail[end + 2..];
        if record[0] != 17 || length < 0x15 {
            continue;
        }
        let size = u16::from_le_bytes([record[12], record[13]]);
        if size == 0 {
            continue;
        }
        let locator = usize::from(record[0x10]);
        let name = locator
            .checked_sub(1)
            .and_then(|index| tail[..end].split(|&byte| byte == 0).nth(index))
            .map(|name| {
                String::from_utf8_lossy(name)
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "N/A".into());
        let kind = match record[0x12] {
            0x12 => "DDR",
            0x13 => "DDR2",
            0x18 => "DDR3",
            0x1a => "DDR4",
            0x1d => "LPDDR3",
            0x1e => "LPDDR4",
            0x22 => "DDR5",
            0x23 => "LPDDR5",
            _ => "N/A",
        };
        let capacity = match size {
            0xffff => None,
            0x7fff => record
                .get(0x1c..0x20)
                .map(|field| u32::from_le_bytes(field.try_into().unwrap()) & 0x7fff_ffff)
                .map(|mb| u64::from(mb) * 1024),
            value if value & 0x8000 != 0 => Some(u64::from(value & 0x7fff)),
            value => Some(u64::from(value) * 1024),
        }
        .filter(|&value| value > 0)
        .map_or_else(|| "N/A".into(), |value| format!("{} MiB", value / 1024));
        let rate = record
            .get(0x20..0x22)
            .map(|field| u16::from_le_bytes(field.try_into().unwrap()));
        let rate = match rate {
            Some(0xffff) => record
                .get(0x58..0x5c)
                .map(|field| u32::from_le_bytes(field.try_into().unwrap()) & 0x7fff_ffff),
            value => value.map(u32::from),
        }
        .filter(|&value| value != 0 && mt_per_second)
        .map_or_else(|| "N/A".into(), |value| format!("{value} MT/s"));
        modules.push(format!(
            "SMBIOS module {name}: {capacity}, {kind}, configured rate {rate}"
        ));
    }
    modules
}
