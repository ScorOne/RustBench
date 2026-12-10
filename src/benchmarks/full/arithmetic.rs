use std::hint::black_box;

const STEPS: u64 = 4096;
const INTEGER_MULTIPLIER: i32 = 1_664_525;
const INTEGER_MASK: i32 = 1_013_904_223;
const FP32_MULTIPLIER: f32 = 1.000_1;
const FP64_MULTIPLIER: f64 = 1.000_1;
const FP_ADDEND: f32 = 0.000_2;

pub(crate) fn check_vector_float() -> std::io::Result<String> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        let mut paths = Vec::new();
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime detection checked the AVX2 CPU and OS state.
            unsafe {
                x86::validate_avx2_fp32()?;
                x86::validate_avx2_fp64()?;
            }
            paths.push("AVX2");
        }
        if std::is_x86_feature_detected!("avx512f") {
            // SAFETY: Runtime detection checked the AVX-512F CPU and OS state.
            unsafe {
                x86::validate_avx512_fp32()?;
                x86::validate_avx512_fp64()?;
            }
            paths.push("AVX-512F");
        }
        if !paths.is_empty() {
            return Ok(format!(
                "FP32 and FP64 lanes matched the scalar reference on {}",
                paths.join(" and ")
            ));
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "AVX2 and AVX-512F are unavailable",
    ))
}

pub(crate) fn check_avx2() -> std::io::Result<String> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if std::is_x86_feature_detected!("avx2") {
        let seeds: [i32; 8] = std::array::from_fn(|i| (i as i32 - 4) * 123);
        let reference = seeds.map(|mut value| {
            for _ in 0..64 {
                value = value.wrapping_mul(INTEGER_MULTIPLIER) ^ INTEGER_MASK;
            }
            value
        });
        // SAFETY: Runtime detection checked the CPU and OS AVX2 state support.
        let result = unsafe { x86::check_integer(black_box(seeds)) };
        return if result == reference {
            Ok(
                "All eight AVX2 integer lanes matched the scalar wrapping reference after 64 steps"
                    .into(),
            )
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "AVX2 integer results differed from the scalar reference",
            ))
        };
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "AVX2 is unavailable",
    ))
}

#[cfg(test)]
#[test]
fn arithmetic_batches_count_two_operations_per_chain_step_and_lane() {
    for kernel in [integer, fp32, fp64] {
        assert_eq!(kernel(), 32_768);
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") {
            assert_eq!(unsafe { x86::avx2_integer() }, 262_144);
            assert_eq!(unsafe { x86::avx2_fp32() }, 262_144);
            assert_eq!(unsafe { x86::avx2_fp64() }, 131_072);
        }
        if std::is_x86_feature_detected!("avx512f") {
            assert_eq!(unsafe { x86::avx512_integer() }, 524_288);
            assert_eq!(unsafe { x86::avx512_fp32() }, 524_288);
            assert_eq!(unsafe { x86::avx512_fp64() }, 262_144);
        }
    }
}

pub fn integer() -> u64 {
    black_box(integer_chains([123_i32, 247, 369, 491]));
    2 * STEPS * 4
}

pub fn integer_latency() -> u64 {
    black_box(integer_chains([123_i32]));
    STEPS
}

fn integer_chains<const N: usize>(seeds: [i32; N]) -> [i32; N] {
    let mut values = black_box(seeds);
    for _ in 0..STEPS {
        for value in &mut values {
            #[cfg(target_arch = "x86_64")]
            unsafe {
                std::arch::asm!(
                    "imul {value:e}, {value:e}, {mul}",
                    "xor {value:e}, {mask}",
                    value = inout(reg) *value,
                    mul = const INTEGER_MULTIPLIER,
                    mask = const INTEGER_MASK,
                    options(pure, nomem, nostack)
                );
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                *value = value.wrapping_mul(INTEGER_MULTIPLIER) ^ INTEGER_MASK;
            }
        }
    }
    values
}

macro_rules! scalar_fp {
    ($name:ident, $ty:ty, $multiplier:ident, $mul:literal, $add:literal) => {
        pub fn $name() -> u64 {
            let mut values: [$ty; 4] = black_box([0.25, 0.375, 0.5, 0.625]);
            for _ in 0..STEPS {
                for value in &mut values {
                    // Scalar SSE instructions prevent SLP auto-vectorization of the baseline.
                    #[cfg(target_arch = "x86_64")]
                    unsafe {
                        std::arch::asm!(
                            concat!($mul, " {value}, {mul}"),
                            concat!($add, " {value}, {add}"),
                            value = inout(xmm_reg) *value,
                            mul = in(xmm_reg) $multiplier,
                            add = in(xmm_reg) FP_ADDEND as $ty,
                            options(pure, nomem, nostack, preserves_flags)
                        );
                    }
                    #[cfg(not(target_arch = "x86_64"))]
                    {
                        *value = *value * $multiplier + FP_ADDEND as $ty;
                    }
                }
            }
            black_box(values);
            2 * STEPS * values.len() as u64
        }
    };
}

scalar_fp!(fp32, f32, FP32_MULTIPLIER, "mulss", "addss");
scalar_fp!(fp64, f64, FP64_MULTIPLIER, "mulsd", "addsd");

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod x86 {
    use super::*;
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn check_integer(seeds: [i32; 8]) -> [i32; 8] {
        let mut result = [0; 8];
        // SAFETY: Both arrays contain exactly 32 accessible bytes. The unaligned
        // intrinsics permit the arrays' native alignment.
        let mut value = unsafe { _mm256_loadu_si256(seeds.as_ptr().cast()) };
        let multiplier = _mm256_set1_epi32(INTEGER_MULTIPLIER);
        let mask = _mm256_set1_epi32(INTEGER_MASK);
        for _ in 0..64 {
            value = _mm256_xor_si256(_mm256_mullo_epi32(value, multiplier), mask);
        }
        unsafe { _mm256_storeu_si256(result.as_mut_ptr().cast(), value) };
        result
    }

    macro_rules! vector_kernel {
        ($name:ident, $feature:literal, $lanes:literal, $splat:ident, $mul:ident, $add:ident,
         $seeds:expr, $multiplier:expr, $addend:expr) => {
            #[target_feature(enable = $feature)]
            pub unsafe fn $name() -> u64 {
                let [a, b, c, d] = black_box($seeds);
                let (mut a, mut b, mut c, mut d) = ($splat(a), $splat(b), $splat(c), $splat(d));
                let multiplier = $splat($multiplier);
                let addend = $splat($addend);
                for _ in 0..STEPS {
                    a = $add($mul(a, multiplier), addend);
                    b = $add($mul(b, multiplier), addend);
                    c = $add($mul(c, multiplier), addend);
                    d = $add($mul(d, multiplier), addend);
                }
                black_box((a, b, c, d));
                2 * STEPS * 4 * $lanes
            }
        };
    }

    vector_kernel!(
        avx2_integer,
        "avx2",
        8,
        _mm256_set1_epi32,
        _mm256_mullo_epi32,
        _mm256_xor_si256,
        [123, 247, 369, 491],
        INTEGER_MULTIPLIER,
        INTEGER_MASK
    );

    macro_rules! float_validator {
        ($name:ident, $feature:literal, $element:ty, $vector:ty, $lanes:expr,
         $splat:ident, $mul:ident, $add:ident, $multiplier:expr) => {
            #[target_feature(enable = $feature)]
            pub(super) unsafe fn $name() -> std::io::Result<()> {
                let seeds: [$element; $lanes] =
                    black_box(std::array::from_fn(|i| (i + 1) as $element / 32.0));
                // SAFETY: The paired vector and array have equal size. All
                // floating-point bit patterns are valid in both representations.
                let mut value =
                    unsafe { std::mem::transmute::<[$element; $lanes], $vector>(seeds) };
                let multiplier = $splat($multiplier);
                let addend = $splat(FP_ADDEND as $element);
                for _ in 0..STEPS {
                    value = $add($mul(value, multiplier), addend);
                }
                let actual = unsafe { std::mem::transmute::<$vector, [$element; $lanes]>(value) };
                let expected = seeds.map(|seed| {
                    (0..STEPS).fold(seed, |v, _| {
                        black_box(v * $multiplier) + FP_ADDEND as $element
                    })
                });
                if let Some(lane) = actual
                    .iter()
                    .zip(expected)
                    .position(|(&a, b)| a.to_bits() != b.to_bits())
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "{} {} differs from scalar reference at lane {lane}",
                            $feature,
                            stringify!($element)
                        ),
                    ));
                }
                Ok(())
            }
        };
    }

    float_validator!(
        validate_avx2_fp32,
        "avx2",
        f32,
        __m256,
        8,
        _mm256_set1_ps,
        _mm256_mul_ps,
        _mm256_add_ps,
        FP32_MULTIPLIER
    );
    float_validator!(
        validate_avx2_fp64,
        "avx2",
        f64,
        __m256d,
        4,
        _mm256_set1_pd,
        _mm256_mul_pd,
        _mm256_add_pd,
        FP64_MULTIPLIER
    );
    float_validator!(
        validate_avx512_fp32,
        "avx512f",
        f32,
        __m512,
        16,
        _mm512_set1_ps,
        _mm512_mul_ps,
        _mm512_add_ps,
        FP32_MULTIPLIER
    );
    float_validator!(
        validate_avx512_fp64,
        "avx512f",
        f64,
        __m512d,
        8,
        _mm512_set1_pd,
        _mm512_mul_pd,
        _mm512_add_pd,
        FP64_MULTIPLIER
    );
    vector_kernel!(
        avx2_fp32,
        "avx2",
        8,
        _mm256_set1_ps,
        _mm256_mul_ps,
        _mm256_add_ps,
        [0.25, 0.375, 0.5, 0.625],
        FP32_MULTIPLIER,
        FP_ADDEND
    );
    vector_kernel!(
        avx2_fp64,
        "avx2",
        4,
        _mm256_set1_pd,
        _mm256_mul_pd,
        _mm256_add_pd,
        [0.25, 0.375, 0.5, 0.625],
        FP64_MULTIPLIER,
        f64::from(FP_ADDEND)
    );
    vector_kernel!(
        avx512_integer,
        "avx512f",
        16,
        _mm512_set1_epi32,
        _mm512_mullo_epi32,
        _mm512_xor_si512,
        [123, 247, 369, 491],
        INTEGER_MULTIPLIER,
        INTEGER_MASK
    );
    vector_kernel!(
        avx512_fp32,
        "avx512f",
        16,
        _mm512_set1_ps,
        _mm512_mul_ps,
        _mm512_add_ps,
        [0.25, 0.375, 0.5, 0.625],
        FP32_MULTIPLIER,
        FP_ADDEND
    );
    vector_kernel!(
        avx512_fp64,
        "avx512f",
        8,
        _mm512_set1_pd,
        _mm512_mul_pd,
        _mm512_add_pd,
        [0.25, 0.375, 0.5, 0.625],
        FP64_MULTIPLIER,
        f64::from(FP_ADDEND)
    );
}

#[cfg(test)]
#[test]
fn avx2_diagnostic_agrees_with_scalar_when_supported() {
    match check_avx2() {
        Ok(evidence) => assert!(evidence.contains("eight")),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::Unsupported),
    }
}

#[cfg(test)]
#[test]
fn float_diagnostics_agree_with_scalar_when_supported() {
    if let Err(error) = check_vector_float() {
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    }
}

#[cfg(test)]
#[test]
fn scalar_integer_chain_matches_wrapping_reference() {
    let expected = (0..STEPS).fold(123_i32, |value, _| {
        value.wrapping_mul(INTEGER_MULTIPLIER) ^ INTEGER_MASK
    });
    assert_eq!(integer_chains([123]), [expected]);
    assert_eq!(integer_latency(), STEPS);
}
