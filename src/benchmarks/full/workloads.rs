use std::hint::black_box;

pub const MATRIX_SIZE: usize = 96;

pub fn matrix(left: &[f32], right: &[f32], result: &mut [f32], size: usize) {
    result.fill(0.0);
    for (left_row, output_row) in left.chunks_exact(size).zip(result.chunks_exact_mut(size)) {
        for (&scale, right_row) in left_row.iter().zip(right.chunks_exact(size)) {
            for (output, &value) in output_row.iter_mut().zip(right_row) {
                *output += scale * value;
            }
        }
    }
}

pub fn compress(input: &[u8], output: &mut Vec<u8>) {
    output.clear();
    let mut offset = 0;
    while let Some(&value) = input.get(offset) {
        let end = (offset + 255).min(input.len());
        let mut next = offset + 1;
        while next < end && input[next] == value {
            next += 1;
        }
        output.extend_from_slice(&[(next - offset) as u8, value]);
        offset = next;
    }
}

pub fn decompress(input: &[u8], output: &mut [u8]) -> bool {
    let (pairs, remainder) = input.as_chunks::<2>();
    let mut offset = 0;
    for pair in pairs {
        let end = offset + usize::from(pair[0]);
        let Some(run) = output.get_mut(offset..end) else {
            return false;
        };
        if run.is_empty() {
            return false;
        }
        run.fill(pair[1]);
        offset = end;
    }
    remainder.is_empty() && offset == output.len()
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn branches(pattern: &[u8]) {
    for &flag in black_box(pattern) {
        // Keep a real conditional branch with a distinct target through code generation.
        // The fall-through path executes one extra nop.
        unsafe {
            std::arch::asm!(
                "test {flag}, {flag}",
                "jz 2f",
                "nop",
                "2:",
                flag = in(reg_byte) flag,
                options(nomem, nostack)
            );
        }
    }
}

pub fn corpus(length: usize) -> Vec<u8> {
    let mut state = 0xb884_75ad_1c3e_4d89;
    let mut input = Vec::with_capacity(length);
    while input.len() < length {
        state = super::next_random(state);
        let run = 1 + ((state >> 8) & 31) as usize;
        input.resize((input.len() + run).min(length), state as u8);
    }
    input
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplies_non_commuting_matrices() {
        let mut output = [0.0; 4];
        matrix(&[1., 2., 3., 4.], &[2., 0., 1., 2.], &mut output, 2);
        assert_eq!(output, [4., 4., 10., 8.]);
    }

    #[test]
    fn rle_splits_long_runs_and_enforces_output_size() {
        let mut input = vec![3; 256];
        input.extend([4, 5, 5]);
        let mut encoded = Vec::new();
        compress(&input, &mut encoded);
        assert_eq!(encoded, [255, 3, 1, 3, 1, 4, 2, 5]);
        let mut decoded = vec![0; input.len()];
        assert!(decompress(&encoded, &mut decoded));
        assert_eq!(decoded, input);
        assert!(!decompress(&encoded, &mut decoded[..2]));
        assert!(!decompress(&encoded[..encoded.len() - 1], &mut decoded));
    }
}
