use std::hint::black_box;
use std::io;

use super::{hardware::Cache, Measurements, Unit};
use crate::cancellation;

const MAX_WORKING_SET: usize = 32 * 1024 * 1024;
const ACCESSES: u64 = 4096;

pub fn run(suite: &mut Measurements<'_>, caches: [Option<Cache>; 3]) -> io::Result<()> {
    for (index, cache) in caches.into_iter().enumerate() {
        cancellation::check()?;
        let level = index + 1;
        let Some(cache) = cache else {
            writeln!(suite.output, "L{level} skipped: cache geometry unavailable")?;
            continue;
        };
        let lower_size = match index {
            0 => 0,
            lower => match caches[lower - 1] {
                Some(lower) => lower.bytes,
                None => {
                    writeln!(
                        suite.output,
                        "L{level} skipped: lower cache geometry unavailable"
                    )?;
                    continue;
                }
            },
        };
        let line = cache.line;
        if line < 8 || !line.is_power_of_two() {
            writeln!(
                suite.output,
                "L{level} skipped: unsupported cache line size"
            )?;
            continue;
        }
        let target = if cache.bytes / 2 > lower_size {
            cache.bytes / 2
        } else {
            cache.bytes - cache.bytes / 4
        };
        let bytes = target.min(MAX_WORKING_SET) / line * line;
        if bytes <= lower_size || bytes / line < 2 {
            writeln!(
                suite.output,
                "L{level} skipped: no working set within limits"
            )?;
            continue;
        }
        let mut data = vec![1_u64; bytes / 8];
        let label = format!("L{level} read ({bytes} B)");
        let mut offset = 0;
        suite.measure(&label, Unit::Gigabytes, || {
            let end = (offset + 4096).min(data.len());
            let chunk = black_box(&data[offset..end]);
            black_box(chunk.iter().copied().fold(0_u64, u64::wrapping_add));
            offset = if end == data.len() { 0 } else { end };
            (chunk.len() * 8) as u64
        })?;

        make_cycle(&mut data, line / 8)?;
        let label = format!("L{level} latency ({bytes} B)");
        let mut cursor = 0;
        suite.measure(&label, Unit::Nanoseconds, || {
            let data = black_box(data.as_slice());
            for _ in 0..ACCESSES {
                // Every next index was constructed within the same allocation.
                cursor = unsafe { *data.get_unchecked(cursor) } as usize;
            }
            black_box(cursor);
            ACCESSES
        })?;
    }
    Ok(())
}

fn make_cycle(data: &mut [u64], stride: usize) -> io::Result<()> {
    let lines = data.len() / stride;
    for i in 0..lines {
        if i % 4096 == 0 {
            cancellation::check()?;
        }
        data[i * stride] = (i * stride) as u64;
    }
    // Sattolo's shuffle turns the identity permutation into one cycle.
    let mut random = 0x9235_97db_19c3_34d1;
    for i in (1..lines).rev() {
        if i % 4096 == 0 {
            cancellation::check()?;
        }
        random = super::next_random(random);
        let j = (random % i as u64) as usize;
        data.swap(i * stride, j * stride);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visits_every_line_before_returning_to_start() {
        let mut data = [0; 31 * 8];
        make_cycle(&mut data, 8).unwrap();
        let mut cursor = 0;
        for _ in 1..31 {
            cursor = data[cursor] as usize;
            assert_ne!(cursor, 0);
            assert_eq!(cursor % 8, 0);
        }
        assert_eq!(data[cursor], 0);
    }
}
