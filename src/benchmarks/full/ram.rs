use std::{hint::black_box, io, time::Instant};

use super::{cpu, next_random, Measurements, Unit, WARMUP};
use crate::{cancellation, system};

const MIB: usize = 1024 * 1024;
const MAX_BUFFER: usize = 512 * MIB;
const MEMORY_RESERVE: u64 = 512 * MIB as u64;
const CACHE_LINE_WORDS: usize = 8;
const LATENCY_BATCH: u64 = 4096;
const STREAM_WORDS: usize = (2 * MIB) / 8;

fn buffer_size(memory: system::Memory, total_cache: u64) -> Option<usize> {
    let budget = (memory.available / 2)
        .min(memory.available.saturating_sub(MEMORY_RESERVE))
        .min(memory.total / 16);
    [MAX_BUFFER, 256 * MIB, 128 * MIB]
        .into_iter()
        .find(|&bytes| {
            total_cache > 0
                && bytes as u64 >= total_cache.saturating_mul(2)
                && (bytes as u64) * 2 <= budget
        })
}

fn allocate(bytes: usize) -> io::Result<Vec<u64>> {
    cancellation::check()?;
    let mut buffer = Vec::new();
    let count = bytes / 8;
    buffer
        .try_reserve_exact(count)
        .map_err(|error| io::Error::other(format!("RAM allocation failed: {error}")))?;
    for offset in (0..count).step_by(STREAM_WORDS) {
        cancellation::check()?;
        // Commit pages outside timed intervals.
        buffer.resize((offset + STREAM_WORDS).min(count), 0x9e37_79b9_7f4a_7c15);
        black_box(&mut buffer[offset..]);
    }
    Ok(buffer)
}

fn next_chunk(offset: &mut usize, length: usize, block: usize) -> std::ops::Range<usize> {
    let start = *offset;
    let end = (start + block).min(length);
    *offset = if end == length { 0 } else { end };
    start..end
}

fn read(words: &[u64]) -> u64 {
    let words = black_box(words);
    black_box(words.iter().copied().fold(0_u64, u64::wrapping_add));
    (words.len() * 8) as u64
}

fn check_reserve() -> io::Result<()> {
    if system::memory().is_none_or(|memory| memory.available < MEMORY_RESERVE) {
        return Err(io::Error::other(
            "RAM benchmark stopped: available physical memory fell below 512 MiB",
        ));
    }
    Ok(())
}

pub(super) fn run(suite: &mut Measurements<'_>, limit: usize) -> io::Result<()> {
    let capacity = system::memory()
        .zip(system::topology())
        .and_then(|(memory, topology)| buffer_size(memory, topology.cache_bytes.iter().sum()));
    let Some(bytes) = capacity else {
        return writeln!(
            suite.output,
            "DRAM skipped: cache geometry or safe physical-memory budget is insufficient"
        );
    };
    let suffix = format!("{} MiB", bytes / MIB);
    writeln!(
        suite.output,
        "DRAM working set: {suffix} per stream (two streams for copy)"
    )?;
    let mut source = allocate(bytes)?;
    if system::memory().is_none_or(|memory| memory.available < MEMORY_RESERVE + bytes as u64) {
        return Err(io::Error::other(
            "RAM benchmark stopped: allocating the copy buffer would leave less than 512 MiB available",
        ));
    }
    let mut target = allocate(bytes)?;
    check_reserve()?;
    let length = source.len();
    measure_stream_read(suite, &source, 1, format!("RAM read 1T [{suffix}]"))?;
    let mut offset = 0;
    suite.measure(&format!("RAM write 1T [{suffix}]"), Unit::Gigabytes, || {
        let chunk = &mut target[next_chunk(&mut offset, length, STREAM_WORDS)];
        chunk.fill(black_box(0x7823_6329_5cd9_413a));
        black_box(&mut *chunk);
        (chunk.len() * 8) as u64
    })?;
    let mut offset = 0;
    suite.measure(&format!("RAM copy 1T [{suffix}]"), Unit::Gigabytes, || {
        let range = next_chunk(&mut offset, length, STREAM_WORDS);
        let chunk = &mut target[range.clone()];
        chunk.copy_from_slice(black_box(&source[range]));
        black_box(&mut *chunk);
        (chunk.len() * 8) as u64
    })?;
    drop(target);

    for block in [4, 64, 256] {
        check_reserve()?;
        let name = format!("RAM read block {block} KiB [{suffix}]");
        let mut offset = 0;
        suite.measure(&name, Unit::Gigabytes, || {
            read(&source[next_chunk(&mut offset, length, block * 1024 / 8)])
        })?;
    }

    let lines = length / CACHE_LINE_WORDS;
    let mut cursor = 0;
    suite.measure(
        &format!("RAM sequential loads [{suffix}]"),
        Unit::Nanoseconds,
        || {
            let source = black_box(source.as_slice());
            let mut sum = 0_u64;
            for _ in 0..LATENCY_BATCH {
                sum = sum.wrapping_add(source[cursor * CACHE_LINE_WORDS]);
                cursor = (cursor + 1) & (lines - 1);
            }
            black_box(sum);
            LATENCY_BATCH
        },
    )?;

    let mut random = 0xae12_3498_75dd_ba21;
    suite.measure(
        &format!("RAM random loads [{suffix}]"),
        Unit::Nanoseconds,
        || {
            let source = black_box(source.as_slice());
            let mut sum = 0_u64;
            for _ in 0..LATENCY_BATCH {
                random = next_random(random);
                sum = sum.wrapping_add(source[(random as usize & (lines - 1)) * CACHE_LINE_WORDS]);
            }
            black_box(sum);
            LATENCY_BATCH
        },
    )?;

    let mut threads = 1;
    while threads < limit {
        check_reserve()?;
        threads = (threads * 2).min(limit);
        measure_stream_read(
            suite,
            &source,
            threads,
            format!("RAM read {threads}T [{suffix}]"),
        )?;
    }

    check_reserve()?;
    make_cycle(&mut source)?;
    cursor = 0;
    suite.measure(
        &format!("RAM pointer chase [{suffix}]"),
        Unit::Nanoseconds,
        || {
            let source = black_box(source.as_slice());
            for _ in 0..LATENCY_BATCH {
                // The seeded permutation contains only valid word indices.
                cursor = unsafe { *source.get_unchecked(cursor) } as usize;
            }
            black_box(cursor);
            LATENCY_BATCH
        },
    )
}

fn measure_stream_read(
    suite: &mut Measurements<'_>,
    source: &[u64],
    threads: usize,
    name: String,
) -> io::Result<()> {
    let mut sample = |index, duration| {
        (suite.progress)(&name, index);
        cpu::timed_workers(threads, duration, |worker, deadline| {
            let per_thread = source.len() / threads / CACHE_LINE_WORDS * CACHE_LINE_WORDS;
            let start = worker * per_thread;
            let end = if worker + 1 == threads {
                source.len()
            } else {
                start + per_thread
            };
            let words = &source[start..end];
            let mut offset = 0;
            let mut iterations = 0;
            loop {
                let end = Instant::now();
                if end >= deadline || cancellation::requested() {
                    return cpu::Measurement { iterations, end };
                }
                iterations += read(&words[next_chunk(&mut offset, words.len(), STREAM_WORDS)]);
            }
        })
        .map(|bytes_per_second| bytes_per_second / 1e9)
    };
    sample(0, WARMUP)?;
    let mut samples = (1..=suite.options.samples)
        .map(|index| sample(index, suite.options.duration))
        .collect::<io::Result<Vec<_>>>()?;
    suite.report(&name, Unit::Gigabytes, &mut samples)
}

pub(super) fn stream_sweep(suite: &mut Measurements<'_>, limit: usize) -> io::Result<()> {
    writeln!(suite.output, "Memory stream sweep includes cache-resident working sets. Each size is shared across workers in disjoint partitions.")?;
    for mib in [1, 8, 64, 256] {
        let bytes = mib * MIB;
        if system::memory().is_none_or(|memory| {
            bytes as u64 > (memory.total / 16).min(memory.available.saturating_sub(MEMORY_RESERVE))
        }) {
            writeln!(
                suite.output,
                "Memory stream sweep skipped {mib} MiB: insufficient safe memory budget."
            )?;
            continue;
        }
        let source = allocate(bytes)?;
        check_reserve()?;
        let mut threads = 1;
        loop {
            measure_stream_read(
                suite,
                &source,
                threads,
                format!("Memory sweep read {threads}T [{mib} MiB]"),
            )?;
            if threads == limit {
                break;
            }
            threads = (threads * 2).min(limit);
        }
    }
    Ok(())
}

fn make_cycle(source: &mut [u64]) -> io::Result<()> {
    let lines = source.len() / CACHE_LINE_WORDS;
    for (index, line) in source
        .as_chunks_mut::<CACHE_LINE_WORDS>()
        .0
        .iter_mut()
        .enumerate()
    {
        if index.is_multiple_of(8192) {
            cancellation::check()?;
        }
        line[0] = (index * CACHE_LINE_WORDS) as u64;
    }
    let mut seed = 0x84f6_efaa_87c3_2cc1;
    for index in (1..lines).rev() {
        if index.is_multiple_of(8192) {
            cancellation::check()?;
        }
        seed = next_random(seed);
        let other = (seed % index as u64) as usize;
        source.swap(index * CACHE_LINE_WORDS, other * CACHE_LINE_WORDS);
    }
    Ok(())
}

pub(super) fn integrity(output: &mut dyn io::Write) -> io::Result<()> {
    match check_integrity() {
        Ok(bytes) => writeln!(output, "Integrity: no mismatch in {} MiB, two patterns. This cannot detect every hardware fault.", bytes / MIB),
        Err(error) if matches!(error.kind(), io::ErrorKind::Unsupported | io::ErrorKind::OutOfMemory) => writeln!(output, "Integrity skipped: {error}"),
        Err(error) => Err(error),
    }
}

pub(crate) fn check_integrity() -> io::Result<usize> {
    let info = system::memory().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "physical memory counters unavailable",
        )
    })?;
    let bytes = (64 * MIB as u64)
        .min(info.available / 32)
        .min(info.total / 64) as usize;
    if bytes < MIB {
        return Err(io::Error::new(
            io::ErrorKind::OutOfMemory,
            "insufficient safe memory budget",
        ));
    }
    let mut memory = allocate(bytes)?;
    for invert in [false, true] {
        for (block, words) in memory.chunks_mut(STREAM_WORDS).enumerate() {
            cancellation::check()?;
            for (index, word) in words.iter_mut().enumerate() {
                *word = integrity_word(block * STREAM_WORDS + index, invert);
            }
            black_box(words);
        }
        for (block, words) in memory.chunks(STREAM_WORDS).enumerate() {
            cancellation::check()?;
            for (index, &word) in black_box(words).iter().enumerate() {
                let index = block * STREAM_WORDS + index;
                if word != integrity_word(index, invert) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Memory integrity mismatch at buffer byte {}", index * 8),
                    ));
                }
            }
        }
    }
    Ok(bytes)
}

fn integrity_word(index: usize, invert: bool) -> u64 {
    (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ if invert { u64::MAX } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_sizes_that_could_fit_aggregate_cache_or_exceed_the_budget() {
        let gib = 1024 * MIB as u64;
        let memory = system::Memory {
            total: 32 * gib,
            available: 20 * gib,
        };
        assert_eq!(buffer_size(memory, 96 * MIB as u64), Some(512 * MIB));
        assert_eq!(buffer_size(memory, 300 * MIB as u64), None);
        assert_eq!(
            buffer_size(
                system::Memory {
                    available: gib + 512 * MIB as u64,
                    ..memory
                },
                105 * MIB as u64
            ),
            Some(256 * MIB)
        );
        assert_eq!(
            buffer_size(
                system::Memory {
                    available: 700 * MIB as u64,
                    ..memory
                },
                24 * MIB as u64
            ),
            None
        );
    }

    #[test]
    fn follows_every_cache_line_once() {
        let mut memory = [0; 31 * CACHE_LINE_WORDS];
        make_cycle(&mut memory).unwrap();
        let mut index = 0;
        for _ in 1..31 {
            index = memory[index] as usize;
            assert_ne!(index, 0);
            assert_eq!(index % CACHE_LINE_WORDS, 0);
        }
        assert_eq!(memory[index], 0);
    }
}
